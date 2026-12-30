//! Controlled Rust microbenchmark suite matching `benchmarks/bench_suite_python.py`.
//!
//! Usage: `bench_suite <workload> <warmup> <iterations> <samples>`
//! Workloads: `loop_basic`, `loop_tools`, `loop_telemetry`.
//!
//! Note: `ToolRegistry` initialization (`add`/`echo` enablement for `loop_tools`
//! and empty registry creation for `loop_telemetry`) happens once outside the
//! timed loop in both Rust and Python suites.

use quanta_core::telemetry::{execute_with_telemetry, TelemetryCollector};
use quanta_core::tools::{ToolCall, ToolRegistry, Value};
use quanta_core::{execute, execute_with_tools, Decision, Event, EventKind, MockModel};
use std::collections::BTreeMap;
use std::env;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

fn usage_err(msg: &str) -> ExitCode {
    eprintln!("error: {msg}");
    eprintln!("usage: bench_suite <loop_basic|loop_tools|loop_telemetry> <warmup> <iterations> <samples>");
    ExitCode::from(2)
}

fn parse_usize_arg(raw: &str, name: &str, allow_zero: bool) -> Result<usize, String> {
    let value = raw
        .parse::<usize>()
        .map_err(|_| format!("invalid integer for {name}: {raw}"))?;
    if !allow_zero && value == 0 {
        return Err(format!("{name} must be >= 1"));
    }
    Ok(value)
}

fn run_loop_basic() -> Vec<Event> {
    let mut model = MockModel::new(vec![
        Ok(Decision::Continue("thinking".into())),
        Ok(Decision::Finish("answer".into())),
    ]);
    execute(&mut model, "task", 3)
}

fn run_loop_tools(registry: &ToolRegistry) -> Vec<Event> {
    let mut add_args = BTreeMap::new();
    add_args.insert("a".into(), Value::Integer(19));
    add_args.insert("b".into(), Value::Integer(23));

    let mut echo_args = BTreeMap::new();
    echo_args.insert("text".into(), Value::Text("hello".into()));

    let mut model = MockModel::new(vec![
        Ok(Decision::Call(ToolCall {
            name: "add".into(),
            arguments: add_args,
        })),
        Ok(Decision::Call(ToolCall {
            name: "echo".into(),
            arguments: echo_args,
        })),
        Ok(Decision::Finish("done".into())),
    ]);
    execute_with_tools(&mut model, "task", 4, registry)
}

fn run_loop_telemetry(registry: &ToolRegistry) -> (Vec<Event>, TelemetryCollector) {
    let mut model = MockModel::new(vec![
        Ok(Decision::Continue("thinking".into())),
        Ok(Decision::Finish("answer".into())),
    ]);
    let mut collector = TelemetryCollector::new("bench", 16).expect("valid telemetry collector");
    let events = execute_with_telemetry(&mut model, "task", 3, registry, &mut collector)
        .expect("telemetry execution succeeds");
    (events, collector)
}

fn bench_samples<F>(warmup: usize, iterations: usize, samples: usize, mut op: F) -> Vec<u128>
where
    F: FnMut(),
{
    for _ in 0..warmup {
        op();
    }
    let mut out = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        for _ in 0..iterations {
            op();
        }
        out.push(start.elapsed().as_nanos());
    }
    out
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        return usage_err("expected exactly 4 arguments");
    }
    let workload = args[1].as_str();
    let warmup = match parse_usize_arg(&args[2], "warmup", true) {
        Ok(v) => v,
        Err(e) => return usage_err(&e),
    };
    let iterations = match parse_usize_arg(&args[3], "iterations", false) {
        Ok(v) => v,
        Err(e) => return usage_err(&e),
    };
    let samples = match parse_usize_arg(&args[4], "samples", false) {
        Ok(v) => v,
        Err(e) => return usage_err(&e),
    };

    let samples_ns = match workload {
        "loop_basic" => {
            let events = run_loop_basic();
            assert_eq!(events.len(), 3);
            assert_eq!(events[1].kind, EventKind::Continued);
            assert_eq!(events[2].kind, EventKind::Completed);
            assert_eq!(events[2].value, "answer");
            bench_samples(warmup, iterations, samples, || {
                black_box(run_loop_basic());
            })
        }
        "loop_tools" => {
            // Registry setup is intentionally outside the timed loop.
            let mut registry = ToolRegistry::default();
            registry.enable("add").expect("enable add");
            registry.enable("echo").expect("enable echo");

            let events = run_loop_tools(&registry);
            assert_eq!(events.len(), 4);
            assert_eq!(
                events[1].tool.as_ref().expect("add record").outcome,
                Ok(Value::Integer(42))
            );
            assert_eq!(
                events[2].tool.as_ref().expect("echo record").outcome,
                Ok(Value::Text("hello".into()))
            );
            assert_eq!(events[3].kind, EventKind::Completed);
            assert_eq!(events[3].value, "done");
            bench_samples(warmup, iterations, samples, || {
                black_box(run_loop_tools(&registry));
            })
        }
        "loop_telemetry" => {
            // Empty registry setup is intentionally outside the timed loop.
            let registry = ToolRegistry::default();

            let (events, collector) = run_loop_telemetry(&registry);
            assert_eq!(events.len(), 3);
            assert_eq!(events[2].kind, EventKind::Completed);
            assert_eq!(events[2].value, "answer");
            assert_eq!(collector.summary().model_calls, 2);
            bench_samples(warmup, iterations, samples, || {
                black_box(run_loop_telemetry(&registry));
            })
        }
        _ => return usage_err(&format!("unknown workload: {workload}")),
    };

    let joined = samples_ns
        .iter()
        .map(u128::to_string)
        .collect::<Vec<_>>()
        .join(",");
    println!(
        "{{\"language\":\"rust\",\"workload\":\"{workload}\",\"warmup\":{warmup},\"iterations\":{iterations},\"samples_ns\":[{joined}]}}"
    );
    ExitCode::SUCCESS
}
