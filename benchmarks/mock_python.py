"""Two-step in-process mock workload; see README for protocol and limits."""
from time import perf_counter_ns
from quanta_reference import Continue, Finish, Event, MockModel, execute
WARMUP = 1_000
ITERATIONS = 10_000
SAMPLES = 5
def run_once():
    model = MockModel([Continue("thinking"), Finish("answer")])
    return execute(model, "task", 3)
def main():
    expected = [Event("Started", 0, "task"), Event("Continued", 1, "thinking"), Event("Completed", 2, "answer")]
    if run_once() != expected:
        raise AssertionError("mock workload failed preflight")
    for _ in range(WARMUP):
        run_once()
    print(f"workload=mock-two-step warmup={WARMUP} iterations={ITERATIONS} samples={SAMPLES}")
    for sample in range(1, SAMPLES + 1):
        start = perf_counter_ns()
        for _ in range(ITERATIONS):
            run_once()
        print(f"sample={sample} elapsed_ns={perf_counter_ns() - start}")
if __name__ == "__main__":
    main()
