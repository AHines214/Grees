use quanta_core::telemetry::{
    execute_with_telemetry, summary_stats, DurationSummary, SpanKind, TelemetryCollector,
    TelemetryError, MAX_SPANS, TELEMETRY_VERSION,
};
use quanta_core::tools::{ToolCall, ToolRegistry, Value};
use quanta_core::{execute_with_tools, Decision, Event, MockModel, Model};
use std::collections::BTreeMap;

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
fn execute_with_telemetry_matches_in_memory_and_emits_valid_jsonl() {
    let mut reg = ToolRegistry::default();
    reg.enable("echo").unwrap();
    reg.enable("add").unwrap();

    let script = vec![
        Ok(Decision::Continue("thinking".into())),
        Ok(Decision::Call(call(
            "echo",
            vec![("text", Value::Text("hi".into()))],
        ))),
        Ok(Decision::Call(call("add", vec![("a", Value::Integer(1))]))),
        Ok(Decision::Finish("done".into())),
    ];

    let mut expected_model = MockModel::new(script.clone());
    let expected = execute_with_tools(&mut expected_model, "task", 5, &reg);

    let mut model = MockModel::new(script);
    let mut collector = TelemetryCollector::new("run-obs-1", 100).expect("collector");
    let actual = execute_with_telemetry(&mut model, "task", 5, &reg, &mut collector)
        .expect("telemetry run");
    assert_eq!(actual, expected);

    let metrics = collector.summary();
    assert_eq!(metrics.run_id, "run-obs-1");
    assert_eq!(metrics.model_calls, 4);
    assert_eq!(metrics.tool_calls, 2);
    assert_eq!(metrics.tool_errors, 1);
    assert_eq!(metrics.events_recorded, 5);
    assert_eq!(metrics.terminal_kind, "Completed");
    assert_eq!(metrics.spans_dropped, 0);

    let spans = collector.spans();
    assert_eq!(spans.len(), 7); // 4 model + 2 tool + 1 run
    assert_eq!(spans[0].kind, SpanKind::ModelCall);
    assert_eq!(spans[0].label, "continue");
    assert_eq!(spans[2].kind, SpanKind::ToolDispatch);
    assert_eq!(spans[2].label, "echo");
    assert!(spans[2].ok);
    assert_eq!(spans[4].kind, SpanKind::ToolDispatch);
    assert_eq!(spans[4].label, "add");
    assert!(!spans[4].ok);
    assert_eq!(spans[6].kind, SpanKind::Run);
    assert!(spans[6].ok);
    assert_eq!(spans[6].label, "completed");

    let jsonl = collector.to_jsonl().expect("jsonl");
    let lines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(lines.len(), 7);
    for line in lines {
        let obj: serde_json::Value = serde_json::from_str(line).expect("valid json line");
        assert_eq!(obj["version"], TELEMETRY_VERSION);
        assert_eq!(obj["run_id"], "run-obs-1");
        assert!(obj["duration_ns"].is_u64());
        assert!(obj["step"].is_u64());
        assert!(obj["ok"].is_boolean());
        assert!(obj["kind"].is_string());
        assert!(obj["label"].is_string());
    }
}

#[test]
fn zero_step_limit_reached_and_model_error_metrics() {
    let reg = ToolRegistry::default();

    // Zero-step budget.
    let mut m0 = MockModel::new(vec![Ok(Decision::Finish("unused".into()))]);
    let mut c0 = TelemetryCollector::new("run-zero", 10).unwrap();
    let e0 = execute_with_telemetry(&mut m0, "t", 0, &reg, &mut c0).unwrap();
    assert_eq!(e0.len(), 2);
    let s0 = c0.summary();
    assert_eq!(s0.model_calls, 0);
    assert_eq!(s0.tool_calls, 0);
    assert_eq!(s0.events_recorded, 2);
    assert_eq!(s0.terminal_kind, "LimitReached");
    assert_eq!(c0.spans().len(), 1);
    assert!(!c0.spans()[0].ok);
    assert_eq!(c0.spans()[0].label, "limit_reached");

    // Exhausted budget.
    let mut ml = MockModel::new(vec![
        Ok(Decision::Continue("a".into())),
        Ok(Decision::Finish("b".into())),
    ]);
    let mut cl = TelemetryCollector::new("run-limit", 10).unwrap();
    let el = execute_with_telemetry(&mut ml, "t", 1, &reg, &mut cl).unwrap();
    assert_eq!(el.len(), 3);
    assert_eq!(cl.summary().model_calls, 1);
    assert_eq!(cl.summary().terminal_kind, "LimitReached");

    // Model error.
    let mut me = MockModel::new(vec![Err("boom".into())]);
    let mut ce = TelemetryCollector::new("run-err", 10).unwrap();
    let ee = execute_with_telemetry(&mut me, "t", 2, &reg, &mut ce).unwrap();
    assert_eq!(ee.len(), 2);
    let se = ce.summary();
    assert_eq!(se.model_calls, 1);
    assert_eq!(se.terminal_kind, "Failed");
    assert!(!ce.spans()[0].ok);
    assert_eq!(ce.spans()[0].label, "error");
    assert!(!ce.spans()[1].ok);
    assert_eq!(ce.spans()[1].label, "failed");
}

#[test]
fn bounded_span_cap_drops_excess_while_keeping_accurate_totals() {
    let reg = ToolRegistry::default();
    let mut model = MockModel::new(vec![
        Ok(Decision::Continue("1".into())),
        Ok(Decision::Continue("2".into())),
        Ok(Decision::Call(call("BAD NAME!", vec![]))),
        Ok(Decision::Finish("done".into())),
    ]);
    let mut collector = TelemetryCollector::new("run-cap", 2).unwrap();
    execute_with_telemetry(&mut model, "t", 5, &reg, &mut collector).unwrap();

    // Total spans emitted: 4 model + 1 tool + 1 run = 6; kept 2, dropped 4.
    assert_eq!(collector.spans().len(), 2);
    let m = collector.summary();
    assert_eq!(m.spans_dropped, 4);
    assert_eq!(m.model_calls, 4);
    assert_eq!(m.tool_calls, 1);
    assert_eq!(m.tool_errors, 1);
    assert_eq!(m.terminal_kind, "Completed");

    // max_spans > MAX_SPANS is capped cleanly.
    let mut big = TelemetryCollector::new("run-big-cap", MAX_SPANS + 50).unwrap();
    for i in 0..=MAX_SPANS {
        let _ = big.record(SpanKind::ModelCall, i as u32, 1, true, "continue").unwrap();
    }
    assert_eq!(big.spans().len(), MAX_SPANS);
    assert_eq!(big.summary().spans_dropped, 1);
}

#[test]
fn telemetry_never_leaks_secrets_from_input_outputs_args_or_errors() {
    const SECRET_IN: &str = "SECRET_INPUT_111";
    const SECRET_CONT: &str = "SECRET_CONT_222";
    const SECRET_ARG: &str = "SECRET_ARG_333";
    const SECRET_ERR: &str = "SECRET_ERR_444";

    let mut reg = ToolRegistry::default();
    reg.enable("echo").unwrap();

    let mut model = MockModel::new(vec![
        Ok(Decision::Continue(SECRET_CONT.into())),
        Ok(Decision::Call(call(
            "echo",
            vec![("text", Value::Text(SECRET_ARG.into()))],
        ))),
        Ok(Decision::Call(call(SECRET_ERR, vec![]))),
        Err(SECRET_ERR.into()),
    ]);
    let mut collector = TelemetryCollector::new("run-priv", 100).unwrap();
    execute_with_telemetry(&mut model, SECRET_IN, 5, &reg, &mut collector).unwrap();

    let jsonl = collector.to_jsonl().unwrap();
    for secret in [SECRET_IN, SECRET_CONT, SECRET_ARG, SECRET_ERR] {
        assert!(!jsonl.contains(secret), "secret leaked into jsonl: {secret}");
        for span in collector.spans() {
            assert!(!span.label.contains(secret), "secret leaked into label");
            assert!(!span.run_id.contains(secret), "secret leaked into run_id");
        }
    }
    // Non-matching tool name becomes safe fixed placeholder label.
    let invalid_tool_span = collector
        .spans()
        .iter()
        .find(|s| s.kind == SpanKind::ToolDispatch && s.step == 3)
        .expect("invalid tool span");
    assert_eq!(invalid_tool_span.label, "invalid_tool_name");
    assert!(!invalid_tool_span.ok);
}

#[test]
fn validation_rejects_bad_run_id_label_and_max_steps() {
    for bad_id in ["", "has space", "bad/slash", &"a".repeat(65)] {
        assert_eq!(
            TelemetryCollector::new(bad_id, 10).err(),
            Some(TelemetryError::InvalidRunId),
            "run_id: {bad_id}"
        );
    }
    let mut collector = TelemetryCollector::new("ok_run-1", 10).unwrap();
    for bad_label in ["", "has space", "bad/label", "a\nb", &"x".repeat(65)] {
        assert_eq!(
            collector.record(SpanKind::ModelCall, 1, 10, true, bad_label),
            Err(TelemetryError::InvalidLabel),
            "label: {bad_label}"
        );
    }

    #[cfg(target_pointer_width = "64")]
    {
        struct PanicModel;
        impl Model for PanicModel {
            fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
                panic!("must not run");
            }
        }
        let too_many = (u32::MAX as usize) + 1;
        assert_eq!(
            execute_with_telemetry(
                &mut PanicModel,
                "t",
                too_many,
                &ToolRegistry::default(),
                &mut collector
            ),
            Err(TelemetryError::InvalidMaxSteps)
        );
    }
}

#[test]
fn summary_stats_computes_exact_percentiles_and_avoids_overflow() {
    assert_eq!(summary_stats(&[]), None);
    assert_eq!(
        summary_stats(&[42]),
        Some(DurationSummary {
            count: 1,
            min_ns: 42,
            max_ns: 42,
            mean_ns: 42,
            p50_ns: 42,
            p95_ns: 42,
            p99_ns: 42,
        })
    );

    // Unsorted 1..=100 -> exact nearest-rank percentiles.
    let mut samples: Vec<u64> = (1..=100).rev().collect();
    let stats = summary_stats(&samples).unwrap();
    assert_eq!(stats.count, 100);
    assert_eq!(stats.min_ns, 1);
    assert_eq!(stats.max_ns, 100);
    assert_eq!(stats.mean_ns, 50); // 5050 / 100 = 50
    assert_eq!(stats.p50_ns, 50);
    assert_eq!(stats.p95_ns, 95);
    assert_eq!(stats.p99_ns, 99);

    // Large u64 values do not overflow u128 sum.
    samples = vec![u64::MAX, u64::MAX, u64::MAX - 3];
    let big = summary_stats(&samples).unwrap();
    assert_eq!(big.mean_ns, u64::MAX - 1);
    assert_eq!(big.min_ns, u64::MAX - 3);
    assert_eq!(big.max_ns, u64::MAX);
}
