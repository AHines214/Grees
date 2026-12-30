use quanta_core::journal::recover_journal;
use quanta_core::orchestrator::{
    run_batch, run_batch_journaled, OrchestratorConfig, OrchestratorError, RunStatus, TaskSpec,
    MAX_CONCURRENCY, MAX_TASKS,
};
use quanta_core::recovery::{Record, Status};
use quanta_core::tools::{ToolCall, ToolDispatcher, ToolError, ToolRegistry, Value};
use quanta_core::{Decision, Event, EventKind, MockModel, Model};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "quanta-orch-journal-{}-{n}-{label}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp journal dir");
    dir
}

struct DirCleanup(PathBuf);
impl Drop for DirCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn default_dispatcher() -> Arc<dyn ToolDispatcher + Send + Sync> {
    Arc::new(ToolRegistry::default())
}

fn config(max_concurrency: usize) -> OrchestratorConfig {
    OrchestratorConfig {
        max_concurrency,
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

fn finish_task(run_id: &str, answer: &str) -> TaskSpec {
    TaskSpec {
        run_id: run_id.into(),
        input: format!("input-{run_id}"),
        max_steps: 2,
        model: Box::new(MockModel::new(vec![Ok(Decision::Finish(answer.into()))])),
    }
}

#[test]
fn empty_batch_returns_empty_vec() {
    let outcomes = run_batch(vec![], default_dispatcher(), &config(4)).expect("empty batch");
    assert!(outcomes.is_empty());
}

#[test]
fn invalid_config_and_run_ids_fail_closed() {
    // max_concurrency == 0 (both empty and non-empty batches)
    assert_eq!(
        run_batch(vec![], default_dispatcher(), &config(0)),
        Err(OrchestratorError::InvalidConfig(
            "max_concurrency must be in 1..=MAX_CONCURRENCY"
        ))
    );
    assert!(matches!(
        run_batch(vec![finish_task("ok-1", "a")], default_dispatcher(), &config(0)),
        Err(OrchestratorError::InvalidConfig(_))
    ));

    // max_concurrency > MAX_CONCURRENCY
    assert!(matches!(
        run_batch(
            vec![finish_task("ok-1", "a")],
            default_dispatcher(),
            &config(MAX_CONCURRENCY + 1),
        ),
        Err(OrchestratorError::InvalidConfig(_))
    ));

    // Too many tasks
    let too_many: Vec<TaskSpec> = (0..=MAX_TASKS)
        .map(|i| finish_task(&format!("r-{i}"), "x"))
        .collect();
    assert!(matches!(
        run_batch(too_many, default_dispatcher(), &config(4)),
        Err(OrchestratorError::InvalidConfig(_))
    ));

    // Invalid run_ids
    let long_id = "a".repeat(65);
    for bad_id in ["", long_id.as_str(), "has space", "bad/slash", "dot.id", "rún"] {
        assert!(
            matches!(
                run_batch(vec![finish_task(bad_id, "x")], default_dispatcher(), &config(2)),
                Err(OrchestratorError::InvalidConfig(_))
            ),
            "expected invalid run_id rejection for {bad_id:?}"
        );
    }

    // Duplicate run_id
    assert_eq!(
        run_batch(
            vec![finish_task("dup_1", "a"), finish_task("dup_1", "b")],
            default_dispatcher(),
            &config(2),
        ),
        Err(OrchestratorError::DuplicateRunId)
    );
}

#[test]
fn valid_boundary_run_ids_succeed() {
    let max_id = "Z".repeat(64);
    let outcomes = run_batch(
        vec![
            finish_task("a", "one"),
            finish_task("Run_09-AZ", "two"),
            finish_task(&max_id, "three"),
        ],
        default_dispatcher(),
        &config(2),
    )
    .expect("boundary ids");
    assert_eq!(outcomes.len(), 3);
    assert!(outcomes.iter().all(|o| o.status == RunStatus::Completed));
}

struct ParallelModel {
    barrier: Arc<Barrier>,
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
}

struct ActiveGuard(Arc<AtomicUsize>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Model for ParallelModel {
    fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        let _guard = ActiveGuard(Arc::clone(&self.active));
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.barrier.wait();
        Ok(Decision::Finish("parallel-ok".into()))
    }
}

#[test]
fn bounded_concurrency_runs_in_parallel_without_exceeding_limit() {
    let barrier = Arc::new(Barrier::new(2));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let tasks: Vec<TaskSpec> = (0..4)
        .map(|i| TaskSpec {
            run_id: format!("par-{i}"),
            input: "go".into(),
            max_steps: 2,
            model: Box::new(ParallelModel {
                barrier: Arc::clone(&barrier),
                active: Arc::clone(&active),
                peak: Arc::clone(&peak),
            }),
        })
        .collect();

    let outcomes = run_batch(tasks, default_dispatcher(), &config(2)).expect("parallel batch");
    assert_eq!(outcomes.len(), 4);
    assert!(outcomes.iter().all(|o| o.status == RunStatus::Completed));
    assert_eq!(peak.load(Ordering::SeqCst), 2);
    assert_eq!(active.load(Ordering::SeqCst), 0);
}

struct OrderedReleaseModel {
    wait_for: Option<usize>,
    done_id: usize,
    state: Arc<(Mutex<Vec<usize>>, Condvar)>,
}

impl Model for OrderedReleaseModel {
    fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
        let (lock, cv) = &*self.state;
        if let Some(target) = self.wait_for {
            let mut order = lock.lock().unwrap();
            while !order.contains(&target) {
                order = cv.wait(order).unwrap();
            }
        }
        {
            let mut order = lock.lock().unwrap();
            order.push(self.done_id);
            cv.notify_all();
        }
        Ok(Decision::Finish(format!("done-{}", self.done_id)))
    }
}

#[test]
fn outcomes_are_sorted_by_submission_index_regardless_of_completion_order() {
    let state = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
    let tasks = vec![
        TaskSpec {
            run_id: "t0".into(),
            input: "i0".into(),
            max_steps: 1,
            model: Box::new(OrderedReleaseModel {
                wait_for: Some(1),
                done_id: 0,
                state: Arc::clone(&state),
            }),
        },
        TaskSpec {
            run_id: "t1".into(),
            input: "i1".into(),
            max_steps: 1,
            model: Box::new(OrderedReleaseModel {
                wait_for: Some(2),
                done_id: 1,
                state: Arc::clone(&state),
            }),
        },
        TaskSpec {
            run_id: "t2".into(),
            input: "i2".into(),
            max_steps: 1,
            model: Box::new(OrderedReleaseModel {
                wait_for: None,
                done_id: 2,
                state: Arc::clone(&state),
            }),
        },
    ];

    let outcomes = run_batch(tasks, default_dispatcher(), &config(3)).expect("ordered batch");
    let completion_order = state.0.lock().unwrap().clone();
    assert_eq!(completion_order, vec![2, 1, 0]);
    assert_eq!(
        outcomes
            .iter()
            .map(|o| (o.index, o.run_id.as_str(), o.status.clone()))
            .collect::<Vec<_>>(),
        vec![
            (0, "t0", RunStatus::Completed),
            (1, "t1", RunStatus::Completed),
            (2, "t2", RunStatus::Completed),
        ]
    );
    assert_eq!(outcomes[0].events.last().unwrap().value, "done-0");
    assert_eq!(outcomes[1].events.last().unwrap().value, "done-1");
    assert_eq!(outcomes[2].events.last().unwrap().value, "done-2");
}

struct CountingModel {
    calls: Arc<AtomicUsize>,
    cancel_on_first_call: Option<Arc<AtomicBool>>,
}

impl Model for CountingModel {
    fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(flag) = &self.cancel_on_first_call {
            flag.store(true, Ordering::SeqCst);
            return Ok(Decision::Continue("trigger-cancel".into()));
        }
        Ok(Decision::Finish("unexpected".into()))
    }
}

#[test]
fn pre_cancelled_batch_skips_all_models() {
    let cancel = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let tasks = (0..3)
        .map(|i| TaskSpec {
            run_id: format!("c-{i}"),
            input: format!("in-{i}"),
            max_steps: 3,
            model: Box::new(CountingModel {
                calls: Arc::clone(&calls),
                cancel_on_first_call: None,
            }),
        })
        .collect();

    let outcomes = run_batch(
        tasks,
        default_dispatcher(),
        &OrchestratorConfig {
            max_concurrency: 2,
            cancel,
        },
    )
    .expect("pre-cancelled batch");

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    for (idx, outcome) in outcomes.iter().enumerate() {
        assert_eq!(outcome.index, idx);
        assert_eq!(outcome.status, RunStatus::Cancelled);
        assert_eq!(outcome.events.first().unwrap().kind, EventKind::Started);
        let last = outcome.events.last().unwrap();
        assert_eq!(last.kind, EventKind::Failed);
        assert_eq!(last.value, "cancelled");
    }
}

#[test]
fn mid_batch_cancellation_stops_current_and_queued_tasks() {
    let cancel = Arc::new(AtomicBool::new(false));
    let first_calls = Arc::new(AtomicUsize::new(0));
    let second_calls = Arc::new(AtomicUsize::new(0));

    let tasks = vec![
        TaskSpec {
            run_id: "cancel-trigger".into(),
            input: "first".into(),
            max_steps: 4,
            model: Box::new(CountingModel {
                calls: Arc::clone(&first_calls),
                cancel_on_first_call: Some(Arc::clone(&cancel)),
            }),
        },
        TaskSpec {
            run_id: "queued-task".into(),
            input: "second".into(),
            max_steps: 4,
            model: Box::new(CountingModel {
                calls: Arc::clone(&second_calls),
                cancel_on_first_call: None,
            }),
        },
    ];

    let outcomes = run_batch(
        tasks,
        default_dispatcher(),
        &OrchestratorConfig {
            max_concurrency: 1,
            cancel,
        },
    )
    .expect("mid-run cancel");

    assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    assert_eq!(second_calls.load(Ordering::SeqCst), 0);

    assert_eq!(outcomes[0].status, RunStatus::Cancelled);
    assert_eq!(outcomes[0].events.last().unwrap().kind, EventKind::Failed);
    assert_eq!(outcomes[0].events.last().unwrap().step, 2);
    assert_eq!(outcomes[0].events.last().unwrap().value, "cancelled");

    assert_eq!(outcomes[1].status, RunStatus::Cancelled);
    assert_eq!(outcomes[1].events.last().unwrap().kind, EventKind::Failed);
    assert_eq!(outcomes[1].events.last().unwrap().step, 0);
    assert_eq!(outcomes[1].events.last().unwrap().value, "cancelled");
}

struct PanickingModel;
impl Model for PanickingModel {
    fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
        panic!("boom in model");
    }
}

#[test]
fn panicking_task_is_isolated_and_siblings_complete() {
    let tasks = vec![
        finish_task("before", "ok-before"),
        TaskSpec {
            run_id: "panicker".into(),
            input: "boom".into(),
            max_steps: 2,
            model: Box::new(PanickingModel),
        },
        finish_task("after", "ok-after"),
    ];

    // max_concurrency = 1 guarantees the same worker thread continues after the panic.
    let outcomes = run_batch(tasks, default_dispatcher(), &config(1)).expect("panic isolation");
    assert_eq!(outcomes[0].status, RunStatus::Completed);
    assert_eq!(outcomes[1].status, RunStatus::Panicked);
    assert_eq!(outcomes[1].events.first().unwrap().kind, EventKind::Started);
    assert_eq!(outcomes[1].events.last().unwrap().kind, EventKind::Failed);
    assert_eq!(outcomes[1].events.last().unwrap().value, "task panicked");
    assert_eq!(outcomes[2].status, RunStatus::Completed);
    assert_eq!(outcomes[2].events.last().unwrap().value, "ok-after");
}

struct PanickingDispatcher;
impl ToolDispatcher for PanickingDispatcher {
    fn dispatch(&self, _call: &ToolCall) -> Result<Value, ToolError> {
        panic!("boom in dispatcher");
    }
}

#[test]
fn panicking_dispatcher_is_isolated_as_panicked() {
    let mut args = BTreeMap::new();
    args.insert("text".into(), Value::Text("hi".into()));
    let tasks = vec![TaskSpec {
        run_id: "bad-tool".into(),
        input: "call".into(),
        max_steps: 2,
        model: Box::new(MockModel::new(vec![Ok(Decision::Call(ToolCall {
            name: "echo".into(),
            arguments: args,
        }))])),
    }];
    let outcomes = run_batch(tasks, Arc::new(PanickingDispatcher), &config(1)).expect("dispatcher panic");
    assert_eq!(outcomes[0].status, RunStatus::Panicked);
}

#[test]
fn failed_and_limit_reached_statuses_are_distinguished_from_cancelled() {
    let tasks = vec![
        TaskSpec {
            run_id: "model-says-cancelled".into(),
            input: "x".into(),
            max_steps: 2,
            model: Box::new(MockModel::new(vec![Err("cancelled".into())])),
        },
        TaskSpec {
            run_id: "hits-limit".into(),
            input: "x".into(),
            max_steps: 1,
            model: Box::new(MockModel::new(vec![
                Ok(Decision::Continue("still going".into())),
                Ok(Decision::Finish("never reached".into())),
            ])),
        },
    ];
    let outcomes = run_batch(tasks, default_dispatcher(), &config(2)).expect("statuses");
    assert_eq!(outcomes[0].status, RunStatus::Failed);
    assert_eq!(outcomes[0].events.last().unwrap().value, "cancelled");
    assert_eq!(outcomes[1].status, RunStatus::LimitReached);
    assert_eq!(outcomes[1].events.last().unwrap().kind, EventKind::LimitReached);
}

#[test]
fn shared_tool_registry_dispatcher_works_concurrently() {
    let mut registry = ToolRegistry::default();
    registry.enable("echo").unwrap();
    registry.enable("add").unwrap();
    let dispatcher: Arc<dyn ToolDispatcher + Send + Sync> = Arc::new(registry);

    let mut echo_args = BTreeMap::new();
    echo_args.insert("text".into(), Value::Text("hello".into()));
    let mut add_args = BTreeMap::new();
    add_args.insert("a".into(), Value::Integer(20));
    add_args.insert("b".into(), Value::Integer(22));

    let tasks = vec![
        TaskSpec {
            run_id: "echo-task".into(),
            input: "echo".into(),
            max_steps: 3,
            model: Box::new(MockModel::new(vec![
                Ok(Decision::Call(ToolCall {
                    name: "echo".into(),
                    arguments: echo_args,
                })),
                Ok(Decision::Finish("echo-done".into())),
            ])),
        },
        TaskSpec {
            run_id: "add-task".into(),
            input: "add".into(),
            max_steps: 3,
            model: Box::new(MockModel::new(vec![
                Ok(Decision::Call(ToolCall {
                    name: "add".into(),
                    arguments: add_args,
                })),
                Ok(Decision::Finish("add-done".into())),
            ])),
        },
    ];

    let outcomes = run_batch(tasks, dispatcher, &config(2)).expect("tool batch");
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[0].status, RunStatus::Completed);
    assert_eq!(
        outcomes[0].events[1].tool.as_ref().unwrap().outcome,
        Ok(Value::Text("hello".into()))
    );
    assert_eq!(outcomes[1].status, RunStatus::Completed);
    assert_eq!(
        outcomes[1].events[1].tool.as_ref().unwrap().outcome,
        Ok(Value::Integer(42))
    );
}

struct CheckIntentOnDiskDispatcher {
    journal_dir: PathBuf,
    run_id: String,
    seen_indeterminate: Arc<AtomicBool>,
}

impl ToolDispatcher for CheckIntentOnDiskDispatcher {
    fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
        let path = self.journal_dir.join(format!("{}.aegj", self.run_id));
        if let Ok(report) = recover_journal(&path) {
            if matches!(report.status, Status::IndeterminateTool { step: 1 })
                && report
                    .entries
                    .iter()
                    .any(|e| matches!(e.payload.record, Record::ToolIntent { step: 1 }))
            {
                self.seen_indeterminate.store(true, Ordering::SeqCst);
            }
        }
        assert_eq!(call.name, "echo");
        Ok(Value::Text("verified".into()))
    }
}

#[test]
fn run_batch_journaled_rejects_invalid_journal_dir() {
    let missing = Path::new("/nonexistent/quanta/orchestrator/journal_dir");
    assert!(matches!(
        run_batch_journaled(vec![], default_dispatcher(), &config(2), missing),
        Err(OrchestratorError::InvalidConfig(_))
    ));

    let dir = temp_dir("not-a-dir");
    let _cleanup = DirCleanup(dir.clone());
    let file_path = dir.join("regular-file");
    fs::write(&file_path, b"x").expect("write file");
    assert!(matches!(
        run_batch_journaled(
            vec![finish_task("r-1", "ok")],
            default_dispatcher(),
            &config(2),
            &file_path,
        ),
        Err(OrchestratorError::InvalidConfig(_))
    ));
}

#[test]
fn run_batch_journaled_writes_recoverable_journals_and_preserves_order() {
    let dir = temp_dir("recoverable");
    let _cleanup = DirCleanup(dir.clone());
    let state = Arc::new((Mutex::new(Vec::new()), Condvar::new()));

    let tasks = vec![
        TaskSpec {
            run_id: "j0".into(),
            input: "i0".into(),
            max_steps: 2,
            model: Box::new(OrderedReleaseModel {
                wait_for: Some(1),
                done_id: 0,
                state: Arc::clone(&state),
            }),
        },
        TaskSpec {
            run_id: "j1".into(),
            input: "i1".into(),
            max_steps: 2,
            model: Box::new(OrderedReleaseModel {
                wait_for: None,
                done_id: 1,
                state: Arc::clone(&state),
            }),
        },
    ];

    let outcomes =
        run_batch_journaled(tasks, default_dispatcher(), &config(2), &dir).expect("journaled batch");
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[0].index, 0);
    assert_eq!(outcomes[0].run_id, "j0");
    assert_eq!(outcomes[0].status, RunStatus::Completed);
    assert_eq!(outcomes[1].index, 1);
    assert_eq!(outcomes[1].run_id, "j1");
    assert_eq!(outcomes[1].status, RunStatus::Completed);

    for run_id in ["j0", "j1"] {
        let path = dir.join(format!("{run_id}.aegj"));
        let report = recover_journal(&path).expect("recover journal");
        assert_eq!(report.run_id, run_id);
        assert_eq!(report.status, Status::Terminal);
        assert!(matches!(
            report.entries.last().unwrap().payload.record,
            Record::Completed { step: 1 }
        ));
        assert!(!dir.join(format!("{run_id}.aegj.lock")).exists());
    }
}

#[test]
fn run_batch_journaled_persists_tool_intent_before_dispatch() {
    let dir = temp_dir("tool-intent");
    let _cleanup = DirCleanup(dir.clone());
    let seen = Arc::new(AtomicBool::new(false));
    let dispatcher: Arc<dyn ToolDispatcher + Send + Sync> = Arc::new(CheckIntentOnDiskDispatcher {
        journal_dir: dir.clone(),
        run_id: "intent-1".into(),
        seen_indeterminate: Arc::clone(&seen),
    });

    let mut args = BTreeMap::new();
    args.insert("text".into(), Value::Text("secret-arg".into()));
    let tasks = vec![TaskSpec {
        run_id: "intent-1".into(),
        input: "call".into(),
        max_steps: 3,
        model: Box::new(MockModel::new(vec![
            Ok(Decision::Call(ToolCall {
                name: "echo".into(),
                arguments: args,
            })),
            Ok(Decision::Finish("done".into())),
        ])),
    }];

    let outcomes = run_batch_journaled(tasks, dispatcher, &config(1), &dir).expect("intent batch");
    assert_eq!(outcomes[0].status, RunStatus::Completed);
    assert!(seen.load(Ordering::SeqCst), "ToolIntent must be durable before dispatch");
    let report = recover_journal(&dir.join("intent-1.aegj")).expect("recover intent journal");
    assert_eq!(report.status, Status::Terminal);
}

#[test]
fn run_batch_journaled_handles_cancellation_and_never_overwrites() {
    let dir = temp_dir("cancel-no-overwrite");
    let _cleanup = DirCleanup(dir.clone());

    // Pre-existing journal must never be overwritten.
    let existing_path = dir.join("existing.aegj");
    let sentinel = b"DO_NOT_OVERWRITE";
    fs::write(&existing_path, sentinel).expect("write sentinel");

    let cancel = Arc::new(AtomicBool::new(false));
    let second_calls = Arc::new(AtomicUsize::new(0));
    let tasks = vec![
        finish_task("existing", "nope"),
        TaskSpec {
            run_id: "trigger".into(),
            input: "go".into(),
            max_steps: 4,
            model: Box::new(CountingModel {
                calls: Arc::new(AtomicUsize::new(0)),
                cancel_on_first_call: Some(Arc::clone(&cancel)),
            }),
        },
        TaskSpec {
            run_id: "never-started".into(),
            input: "skip".into(),
            max_steps: 4,
            model: Box::new(CountingModel {
                calls: Arc::clone(&second_calls),
                cancel_on_first_call: None,
            }),
        },
    ];

    let outcomes = run_batch_journaled(
        tasks,
        default_dispatcher(),
        &OrchestratorConfig {
            max_concurrency: 1,
            cancel,
        },
        &dir,
    )
    .expect("cancel and no overwrite");

    assert_eq!(outcomes[0].status, RunStatus::Failed);
    assert_eq!(fs::read(&existing_path).expect("read sentinel"), sentinel);

    assert_eq!(outcomes[1].status, RunStatus::Cancelled);
    let trigger_report = recover_journal(&dir.join("trigger.aegj")).expect("recover trigger");
    assert_eq!(trigger_report.status, Status::Terminal);
    assert!(matches!(
        trigger_report.entries.last().unwrap().payload.record,
        Record::Failed { step: 2 }
    ));

    assert_eq!(outcomes[2].status, RunStatus::Cancelled);
    assert_eq!(second_calls.load(Ordering::SeqCst), 0);
    assert!(!dir.join("never-started.aegj").exists());
}

#[test]
fn run_batch_journaled_isolates_panic_and_releases_lock() {
    let dir = temp_dir("panic");
    let _cleanup = DirCleanup(dir.clone());

    let tasks = vec![
        TaskSpec {
            run_id: "panicker".into(),
            input: "boom".into(),
            max_steps: 2,
            model: Box::new(PanickingModel),
        },
        finish_task("sibling", "alive"),
    ];

    let outcomes =
        run_batch_journaled(tasks, default_dispatcher(), &config(1), &dir).expect("panic batch");
    assert_eq!(outcomes[0].status, RunStatus::Panicked);
    assert!(!dir.join("panicker.aegj.lock").exists());
    let report = recover_journal(&dir.join("panicker.aegj")).expect("recover panicker");
    assert_eq!(report.status, Status::AwaitingDecision { next_step: 1 });

    assert_eq!(outcomes[1].status, RunStatus::Completed);
    let sibling = recover_journal(&dir.join("sibling.aegj")).expect("recover sibling");
    assert_eq!(sibling.status, Status::Terminal);
}
