use quanta_core::journal::{recover_journal, JournalError, OutcomeStatus};
use quanta_core::journaled::{execute_journaled, execute_with_tools_journaled};
use quanta_core::recovery::{Record, Status};
use quanta_core::tools::{ToolCall, ToolDispatcher, ToolError, ToolRegistry, Value};
use quanta_core::{execute_with_tools, Decision, Event, EventKind, MockModel, Model};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "quanta-journaled-exec-{}-{}-{}",
            label,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn call(name: &str, args: Vec<(&str, Value)>) -> ToolCall {
    let mut arguments = BTreeMap::new();
    for (k, v) in args {
        arguments.insert(k.into(), v);
    }
    ToolCall {
        name: name.into(),
        arguments,
    }
}

#[test]
fn normal_run_matches_execute_with_tools_and_recovers_terminal() {
    let tmp = TempDir::new("normal");
    let journal_path = tmp.path("run.aegj");

    let mut registry = ToolRegistry::default();
    registry.enable("echo").unwrap();
    registry.enable("add").unwrap();

    let script = vec![
        Ok(Decision::Continue("thinking".into())),
        Ok(Decision::Call(call(
            "echo",
            vec![("text", Value::Text("hello".into()))],
        ))),
        Ok(Decision::Call(call("add", vec![("a", Value::Integer(1))]))),
        Ok(Decision::Finish("done".into())),
    ];

    let mut in_mem_model = MockModel::new(script.clone());
    let expected = execute_with_tools(&mut in_mem_model, "task", 5, &registry);

    let mut journaled_model = MockModel::new(script);
    let actual = execute_with_tools_journaled(
        &mut journaled_model,
        "task",
        5,
        &registry,
        &journal_path,
        "run-normal",
    )
    .expect("journaled run succeeds");

    assert_eq!(actual, expected);

    let report = recover_journal(&journal_path).expect("recover journal");
    assert_eq!(report.run_id, "run-normal");
    assert_eq!(report.status, Status::Terminal);
    assert_eq!(report.pending_intent_id, None);

    let records: Vec<Record> = report.entries.iter().map(|e| e.payload.record).collect();
    assert_eq!(
        records,
        vec![
            Record::Started { max_steps: 5 },
            Record::Continued { step: 1 },
            Record::ToolIntent { step: 2 },
            Record::ToolOutcome { step: 2 },
            Record::ToolIntent { step: 3 },
            Record::ToolOutcome { step: 3 },
            Record::Completed { step: 4 },
        ]
    );
    assert_eq!(report.entries[2].payload.tool.as_deref(), Some("echo"));
    assert_eq!(
        report.entries[2].payload.intent_id.as_deref(),
        Some("run-normal-step-2")
    );
    assert_eq!(
        report.entries[3].payload.intent_id.as_deref(),
        Some("run-normal-step-2")
    );
    assert_eq!(
        report.entries[3].payload.outcome_status,
        Some(OutcomeStatus::Ok)
    );
    assert_eq!(report.entries[4].payload.tool.as_deref(), Some("add"));
    assert_eq!(
        report.entries[4].payload.intent_id.as_deref(),
        Some("run-normal-step-3")
    );
    assert_eq!(
        report.entries[5].payload.outcome_status,
        Some(OutcomeStatus::Error("invalid_arguments".into()))
    );
    assert!(!tmp.path("run.aegj.lock").exists());
}

#[test]
fn maps_all_tool_errors_cleanly() {
    struct ErrorDispatcher;
    impl ToolDispatcher for ErrorDispatcher {
        fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
            match call.name.as_str() {
                "t_unknown" => Err(ToolError::UnknownTool),
                "t_args" => Err(ToolError::InvalidArguments),
                "t_overflow" => Err(ToolError::Overflow),
                "t_result" => Err(ToolError::InvalidResult),
                _ => Ok(Value::Boolean(true)),
            }
        }
    }

    let tmp = TempDir::new("errors");
    let journal_path = tmp.path("errors.aegj");
    let mut model = MockModel::new(vec![
        Ok(Decision::Call(call("t_unknown", vec![]))),
        Ok(Decision::Call(call("t_args", vec![]))),
        Ok(Decision::Call(call("t_overflow", vec![]))),
        Ok(Decision::Call(call("t_result", vec![]))),
        Ok(Decision::Finish("ok".into())),
    ]);

    let events = execute_with_tools_journaled(
        &mut model,
        "input",
        5,
        &ErrorDispatcher,
        &journal_path,
        "run-err-map",
    )
    .expect("run succeeds");
    assert_eq!(events.len(), 6);

    let report = recover_journal(&journal_path).expect("recover");
    assert_eq!(report.status, Status::Terminal);
    assert_eq!(
        report.entries[2].payload.outcome_status,
        Some(OutcomeStatus::Error("unknown_tool".into()))
    );
    assert_eq!(
        report.entries[4].payload.outcome_status,
        Some(OutcomeStatus::Error("invalid_arguments".into()))
    );
    assert_eq!(
        report.entries[6].payload.outcome_status,
        Some(OutcomeStatus::Error("overflow".into()))
    );
    assert_eq!(
        report.entries[8].payload.outcome_status,
        Some(OutcomeStatus::Error("invalid_result".into()))
    );
}

#[test]
fn zero_step_budget_never_calls_model_and_writes_started_limit_reached() {
    struct CountingModel {
        calls: usize,
    }
    impl Model for CountingModel {
        fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
            self.calls += 1;
            Ok(Decision::Finish("should not run".into()))
        }
    }

    let tmp = TempDir::new("zero");
    let journal_path = tmp.path("zero.aegj");
    let mut model = CountingModel { calls: 0 };

    let events = execute_journaled(&mut model, "task", 0, &journal_path, "run-zero")
        .expect("zero-step run succeeds");
    assert_eq!(model.calls, 0);
    assert_eq!(
        events,
        vec![
            Event {
                kind: EventKind::Started,
                step: 0,
                value: "task".into(),
                tool: None,
            },
            Event {
                kind: EventKind::LimitReached,
                step: 0,
                value: String::new(),
                tool: None,
            },
        ]
    );

    let report = recover_journal(&journal_path).expect("recover");
    assert_eq!(report.status, Status::Terminal);
    let records: Vec<Record> = report.entries.iter().map(|e| e.payload.record).collect();
    assert_eq!(
        records,
        vec![
            Record::Started { max_steps: 0 },
            Record::LimitReached { step: 0 },
        ]
    );
}

#[test]
fn model_error_writes_failed_and_recovers_terminal() {
    let tmp = TempDir::new("model-err");
    let journal_path = tmp.path("failed.aegj");
    let script = vec![
        Ok(Decision::Continue("step-one".into())),
        Err("offline".into()),
    ];

    let mut expected_model = MockModel::new(script.clone());
    let expected = execute_with_tools(&mut expected_model, "task", 4, &ToolRegistry::default());

    let mut model = MockModel::new(script);
    let actual =
        execute_journaled(&mut model, "task", 4, &journal_path, "run-fail").expect("returns Ok");
    assert_eq!(actual, expected);

    let report = recover_journal(&journal_path).expect("recover");
    assert_eq!(report.status, Status::Terminal);
    let records: Vec<Record> = report.entries.iter().map(|e| e.payload.record).collect();
    assert_eq!(
        records,
        vec![
            Record::Started { max_steps: 4 },
            Record::Continued { step: 1 },
            Record::Failed { step: 2 },
        ]
    );
}

#[test]
fn exhausted_budget_writes_limit_reached_and_recovers_terminal() {
    let tmp = TempDir::new("limit");
    let journal_path = tmp.path("limit.aegj");
    let script = vec![
        Ok(Decision::Continue("one".into())),
        Ok(Decision::Continue("two".into())),
        Ok(Decision::Finish("three".into())),
    ];

    let mut expected_model = MockModel::new(script.clone());
    let expected = execute_with_tools(&mut expected_model, "task", 2, &ToolRegistry::default());

    let mut model = MockModel::new(script);
    let actual =
        execute_journaled(&mut model, "task", 2, &journal_path, "run-limit").expect("returns Ok");
    assert_eq!(actual, expected);
    assert_eq!(
        model.decide("next", &[]),
        Ok(Decision::Finish("three".into())),
        "decision past budget must not be consumed"
    );

    let report = recover_journal(&journal_path).expect("recover");
    assert_eq!(report.status, Status::Terminal);
    let records: Vec<Record> = report.entries.iter().map(|e| e.payload.record).collect();
    assert_eq!(
        records,
        vec![
            Record::Started { max_steps: 2 },
            Record::Continued { step: 1 },
            Record::Continued { step: 2 },
            Record::LimitReached { step: 2 },
        ]
    );
}

#[test]
fn invalid_tool_name_fails_closed_before_dispatch() {
    struct CountingDispatcher {
        calls: AtomicUsize,
    }
    impl ToolDispatcher for CountingDispatcher {
        fn dispatch(&self, _call: &ToolCall) -> Result<Value, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Value::Boolean(true))
        }
    }

    let tmp = TempDir::new("invalid-tool");
    for (idx, bad_name) in ["BadTool", "", "1tool", "has-dash"].iter().enumerate() {
        let journal_path = tmp.path(&format!("bad-{idx}.aegj"));
        let dispatcher = CountingDispatcher {
            calls: AtomicUsize::new(0),
        };
        let mut model = MockModel::new(vec![Ok(Decision::Call(call(bad_name, vec![])))]);

        let err = execute_with_tools_journaled(
            &mut model,
            "task",
            2,
            &dispatcher,
            &journal_path,
            "run-bad-tool",
        )
        .expect_err("invalid tool name must fail closed");

        assert!(
            matches!(err, JournalError::InvalidInput(_)),
            "expected InvalidInput for {bad_name:?}, got {err:?}"
        );
        assert_eq!(
            dispatcher.calls.load(Ordering::SeqCst),
            0,
            "dispatcher must not be called for invalid tool name {bad_name:?}"
        );

        let report = recover_journal(&journal_path).expect("journal remains readable");
        assert_eq!(report.status, Status::AwaitingDecision { next_step: 1 });
        assert_eq!(report.entries.len(), 1);
        assert!(!tmp.path(&format!("bad-{idx}.aegj.lock")).exists());
    }
}

#[test]
fn intent_id_over_max_length_fails_closed_before_dispatch() {
    struct CountingDispatcher {
        calls: AtomicUsize,
    }
    impl ToolDispatcher for CountingDispatcher {
        fn dispatch(&self, _call: &ToolCall) -> Result<Value, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Value::Boolean(true))
        }
    }

    let tmp = TempDir::new("long-intent");
    let journal_path = tmp.path("long.aegj");
    let long_run_id = "r".repeat(60); // "r"*60 + "-step-1" = 67 > 64 bytes
    let dispatcher = CountingDispatcher {
        calls: AtomicUsize::new(0),
    };
    let mut model = MockModel::new(vec![Ok(Decision::Call(call("echo", vec![])))]);

    let err = execute_with_tools_journaled(
        &mut model,
        "task",
        2,
        &dispatcher,
        &journal_path,
        &long_run_id,
    )
    .expect_err("overlong intent_id must fail closed");

    assert!(matches!(err, JournalError::InvalidInput(_)));
    assert_eq!(dispatcher.calls.load(Ordering::SeqCst), 0);
    let report = recover_journal(&journal_path).expect("recover");
    assert_eq!(report.status, Status::AwaitingDecision { next_step: 1 });
}

#[test]
fn tool_intent_is_durable_on_disk_before_dispatch_runs() {
    struct InspectingDispatcher {
        journal_path: PathBuf,
        observed: RefCell<Option<(Status, Option<String>, Option<String>)>>,
    }
    impl ToolDispatcher for InspectingDispatcher {
        fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
            let report = recover_journal(&self.journal_path)
                .expect("journal must be readable and valid during dispatch");
            let last_tool = report.entries.last().and_then(|e| e.payload.tool.clone());
            *self.observed.borrow_mut() =
                Some((report.status, report.pending_intent_id, last_tool));
            Ok(Value::Text(format!("dispatched:{}", call.name)))
        }
    }

    let tmp = TempDir::new("durable-intent");
    let journal_path = tmp.path("durable.aegj");
    let dispatcher = InspectingDispatcher {
        journal_path: journal_path.clone(),
        observed: RefCell::new(None),
    };
    let mut model = MockModel::new(vec![
        Ok(Decision::Call(call(
            "echo",
            vec![("text", Value::Text("hi".into()))],
        ))),
        Ok(Decision::Finish("done".into())),
    ]);

    let events = execute_with_tools_journaled(
        &mut model,
        "task",
        2,
        &dispatcher,
        &journal_path,
        "run-durable",
    )
    .expect("run succeeds");
    assert_eq!(events.len(), 3);

    assert_eq!(
        *dispatcher.observed.borrow(),
        Some((
            Status::IndeterminateTool { step: 1 },
            Some("run-durable-step-1".into()),
            Some("echo".into()),
        ))
    );

    let report = recover_journal(&journal_path).expect("recover after finish");
    assert_eq!(report.status, Status::Terminal);
    assert_eq!(report.pending_intent_id, None);
}

#[test]
fn reusing_existing_journal_path_fails_closed_without_overwrite() {
    let tmp = TempDir::new("existing");
    let journal_path = tmp.path("existing.aegj");

    let mut first_model = MockModel::new(vec![Ok(Decision::Finish("first".into()))]);
    execute_journaled(&mut first_model, "task", 1, &journal_path, "run-1")
        .expect("initial run succeeds");
    let original_bytes = fs::read(&journal_path).expect("read original journal");

    let mut second_model = MockModel::new(vec![Ok(Decision::Finish("second".into()))]);
    let err = execute_journaled(&mut second_model, "task", 1, &journal_path, "run-2")
        .expect_err("reusing existing journal path must fail closed");
    assert!(matches!(err, JournalError::Io(_)));
    assert_eq!(
        fs::read(&journal_path).expect("read after failed reuse"),
        original_bytes,
        "existing journal must never be overwritten"
    );
    assert!(!tmp.path("existing.aegj.lock").exists());

    // Pre-existing lockfile also fails closed with Locked.
    let locked_path = tmp.path("locked.aegj");
    fs::write(tmp.path("locked.aegj.lock"), "99999\n").expect("create lockfile");
    let mut third_model = MockModel::new(vec![Ok(Decision::Finish("third".into()))]);
    let err = execute_journaled(&mut third_model, "task", 1, &locked_path, "run-3")
        .expect_err("locked path must fail closed");
    assert_eq!(err, JournalError::Locked);
    assert!(!locked_path.exists());
}

#[cfg(target_pointer_width = "64")]
#[test]
fn max_steps_above_u32_max_fails_closed() {
    struct PanicModel;
    impl Model for PanicModel {
        fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
            panic!("model must not be called when max_steps exceeds u32::MAX");
        }
    }

    let tmp = TempDir::new("max-steps");
    let journal_path = tmp.path("overflow.aegj");
    let too_many = (u32::MAX as usize) + 1;

    let err = execute_journaled(&mut PanicModel, "task", too_many, &journal_path, "run-big")
        .expect_err("max_steps > u32::MAX must fail closed");
    assert!(matches!(err, JournalError::InvalidInput(_)));
    assert!(!journal_path.exists());
    assert!(!tmp.path("overflow.aegj.lock").exists());
}
