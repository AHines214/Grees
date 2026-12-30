use quanta_core::{execute, Decision, EventKind, MockModel};
use std::{hint::black_box, time::Instant};
const WARMUP: usize = 1_000;
const ITERATIONS: usize = 10_000;
const SAMPLES: usize = 5;
fn run_once() -> Vec<quanta_core::Event> {
    let mut model = MockModel::new(vec![Ok(Decision::Continue("thinking".into())), Ok(Decision::Finish("answer".into()))]);
    execute(&mut model, "task", 3)
}
fn main() {
    let events = run_once();
    assert_eq!(events.len(), 3);
    assert_eq!(events[1].kind, EventKind::Continued);
    assert_eq!(events[2].kind, EventKind::Completed);
    assert_eq!(events[2].value, "answer");
    for _ in 0..WARMUP { black_box(run_once()); }
    println!("workload=mock-two-step warmup={WARMUP} iterations={ITERATIONS} samples={SAMPLES}");
    for sample in 1..=SAMPLES {
        let start = Instant::now();
        for _ in 0..ITERATIONS { black_box(run_once()); }
        println!("sample={sample} elapsed_ns={}", start.elapsed().as_nanos());
    }
}
