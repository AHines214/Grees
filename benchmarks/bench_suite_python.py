"""Controlled in-process Python benchmark suite for Quanta Phase 9.

Usage:
    python3 benchmarks/bench_suite_python.py <workload> <warmup> <iterations> <samples>

Workloads (matching crates/quanta-core/examples/bench_suite.rs):
- loop_basic: fresh MockModel([Continue("thinking"), Finish("answer")]), execute(model, "task", 3)
- loop_tools: ToolRegistry with "add" and "echo" enabled once outside the timed loop;
  each op constructs a fresh MockModel([add(19, 23), echo("hello"), Finish("done")])
  and calls execute_with_tools(model, "task", 4, registry)
- loop_telemetry: empty ToolRegistry created once outside the timed loop;
  each op constructs a fresh MockModel([Continue("thinking"), Finish("answer")]) and
  fresh TelemetryCollector("bench", 16), then calls execute_with_telemetry(...)

Measures in-process mock orchestration overhead only (no network LLM or sandbox).
"""
from __future__ import annotations

import json
import sys
from time import perf_counter_ns

from quanta_reference import (
    Continue,
    Event,
    Finish,
    MockModel,
    ToolCall,
    ToolRegistry,
    execute,
    execute_with_tools,
)
from quanta_reference.telemetry import TelemetryCollector, execute_with_telemetry

WORKLOADS = ("loop_basic", "loop_tools", "loop_telemetry")


def _parse_non_negative_int(raw: str, name: str) -> int:
    try:
        value = int(raw, 10)
    except ValueError as exc:
        raise ValueError(f"{name} must be an integer") from exc
    if value < 0:
        raise ValueError(f"{name} must be >= 0")
    return value


def _make_runner(workload: str):
    if workload == "loop_basic":
        def run_once():
            model = MockModel([Continue("thinking"), Finish("answer")])
            return execute(model, "task", 3)

        def preflight() -> None:
            events = run_once()
            if len(events) != 3:
                raise AssertionError(f"expected 3 events, got {len(events)}")
            if events[1] != Event("Continued", 1, "thinking"):
                raise AssertionError("unexpected Continued event")
            if events[2] != Event("Completed", 2, "answer"):
                raise AssertionError("unexpected Completed event")

        return run_once, preflight

    if workload == "loop_tools":
        # Registry setup happens once outside the timed loop (mirrors Rust).
        registry = ToolRegistry()
        registry.enable("add")
        registry.enable("echo")

        def run_once():
            model = MockModel([
                ToolCall("add", {"a": 19, "b": 23}),
                ToolCall("echo", {"text": "hello"}),
                Finish("done"),
            ])
            return execute_with_tools(model, "task", 4, registry)

        def preflight() -> None:
            events = run_once()
            if len(events) != 4:
                raise AssertionError(f"expected 4 events, got {len(events)}")
            if events[1].tool is None or events[1].tool.outcome.error is not None or events[1].tool.outcome.value != 42:
                raise AssertionError("unexpected add tool outcome")
            if events[2].tool is None or events[2].tool.outcome.error is not None or events[2].tool.outcome.value != "hello":
                raise AssertionError("unexpected echo tool outcome")
            if events[3] != Event("Completed", 3, "done"):
                raise AssertionError("unexpected Completed event")

        return run_once, preflight

    if workload == "loop_telemetry":
        # Empty registry created once outside the timed loop (mirrors Rust).
        empty_registry = ToolRegistry()

        def run_once():
            model = MockModel([Continue("thinking"), Finish("answer")])
            collector = TelemetryCollector("bench", 16)
            events = execute_with_telemetry(model, "task", 3, empty_registry, collector)
            return events, collector

        def preflight() -> None:
            events, collector = run_once()
            if len(events) != 3:
                raise AssertionError(f"expected 3 events, got {len(events)}")
            if events[2] != Event("Completed", 2, "answer"):
                raise AssertionError("unexpected Completed event")
            if collector.summary().model_calls != 2:
                raise AssertionError("expected 2 model_calls in telemetry summary")

        return run_once, preflight

    raise ValueError(f"unknown workload: {workload}")


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if len(args) != 4:
        print(
            "usage: bench_suite_python.py <workload> <warmup> <iterations> <samples>",
            file=sys.stderr,
        )
        return 2

    workload = args[0]
    if workload not in WORKLOADS:
        print(
            f"error: unknown workload {workload!r}; expected one of {', '.join(WORKLOADS)}",
            file=sys.stderr,
        )
        return 2

    try:
        warmup = _parse_non_negative_int(args[1], "warmup")
        iterations = _parse_non_negative_int(args[2], "iterations")
        samples = _parse_non_negative_int(args[3], "samples")
        if iterations < 1 or samples < 1:
            raise ValueError("iterations and samples must be >= 1")
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    run_once, preflight = _make_runner(workload)
    preflight()

    sink = None
    for _ in range(warmup):
        sink = run_once()

    samples_ns: list[int] = []
    for _ in range(samples):
        start = perf_counter_ns()
        for _ in range(iterations):
            sink = run_once()
        elapsed = perf_counter_ns() - start
        samples_ns.append(elapsed)

    # Keep sink observable until after timing finishes.
    if sink is None:
        raise AssertionError("unexpected empty benchmark result")

    payload = {
        "language": "python",
        "workload": workload,
        "warmup": warmup,
        "iterations": iterations,
        "samples_ns": samples_ns,
    }
    print(json.dumps(payload, separators=(",", ":")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
