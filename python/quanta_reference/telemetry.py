"""In-process structural observability and profiling (Python reference).

Mirrors Rust's `quanta_core::telemetry` module with stdlib only:
- Records bounded monotonic spans (`time.perf_counter_ns()`) for `run`,
  `model_call`, and `tool_dispatch`.
- Enforces strict structural identifiers (`run_id` matching `[A-Za-z0-9_-]{1,64}`,
  `label` matching `[A-Za-z0-9._:-]{1,64}`). Never records raw model inputs,
  `Continue`/`Finish` text, tool arguments, tool output values, or error strings.
- Keeps `execute()` and `execute_with_tools()` untouched; callers opt in via
  `execute_with_telemetry()`.
- `TelemetryCollector` keeps aggregate counters and durations accurate even when
  `max_spans` is reached and individual spans are dropped (`spans_dropped`).
- Not a distributed tracing backend, persistent log, or secret scanner.
"""
from __future__ import annotations

import json
import re
import time
from dataclasses import dataclass
from enum import Enum
from typing import Optional, Sequence

from . import Continue, Event, Finish, Model, ModelError
from .journal import _valid_tool_name
from .tools import ToolCall, ToolDispatcher, ToolRecord

TELEMETRY_VERSION = 1
MAX_SPANS = 10_000
MAX_LABEL_BYTES = 64
MAX_STEPS_U32 = 0xFFFFFFFF

_RUN_ID_RE = re.compile(r"[A-Za-z0-9_-]{1,64}")
_LABEL_RE = re.compile(r"[A-Za-z0-9._:-]{1,64}")


class TelemetryError(ValueError):
    """Raised on invalid telemetry configuration, label, or step budget."""


class SpanKind(Enum):
    RUN = "run"
    MODEL_CALL = "model_call"
    TOOL_DISPATCH = "tool_dispatch"


@dataclass(frozen=True)
class SpanRecord:
    run_id: str
    kind: SpanKind
    step: int
    duration_ns: int
    ok: bool
    label: str


@dataclass(frozen=True)
class RunMetrics:
    run_id: str
    total_duration_ns: int
    model_calls: int
    model_duration_ns: int
    tool_calls: int
    tool_duration_ns: int
    tool_errors: int
    events_recorded: int
    terminal_kind: str
    spans_dropped: int


@dataclass(frozen=True)
class DurationSummary:
    count: int
    min_ns: int
    max_ns: int
    mean_ns: int
    p50_ns: int
    p95_ns: int
    p99_ns: int


def _nearest_rank(ordered: list[int], pct: int) -> int:
    rank = (pct * len(ordered) + 99) // 100
    idx = max(0, min(len(ordered) - 1, rank - 1))
    return ordered[idx]


def summary_stats(samples_ns: Sequence[int]) -> Optional[DurationSummary]:
    """Compute min/max/mean and nearest-rank p50/p95/p99 over nanosecond samples."""
    if not samples_ns:
        return None
    for s in samples_ns:
        if type(s) is not int or s < 0:
            raise TelemetryError("sample must be a non-negative integer")
    ordered = sorted(samples_ns)
    count = len(ordered)
    return DurationSummary(
        count=count,
        min_ns=ordered[0],
        max_ns=ordered[-1],
        mean_ns=sum(ordered) // count,
        p50_ns=_nearest_rank(ordered, 50),
        p95_ns=_nearest_rank(ordered, 95),
        p99_ns=_nearest_rank(ordered, 99),
    )


class TelemetryCollector:
    """Bounded in-memory span recorder with exact aggregate run metrics."""

    def __init__(self, run_id: str, max_spans: int = MAX_SPANS) -> None:
        if type(run_id) is not str or _RUN_ID_RE.fullmatch(run_id) is None:
            raise TelemetryError("invalid run_id")
        if type(max_spans) is not int or not (0 <= max_spans <= MAX_SPANS):
            raise TelemetryError("invalid max_spans")
        self.run_id = run_id
        self._max_spans = max_spans
        self._spans: list[SpanRecord] = []
        self._total_duration_ns = 0
        self._model_calls = 0
        self._model_duration_ns = 0
        self._tool_calls = 0
        self._tool_duration_ns = 0
        self._tool_errors = 0
        self._events_recorded = 0
        self._terminal_kind = ""
        self._spans_dropped = 0

    def record(
        self,
        kind: SpanKind,
        step: int,
        duration_ns: int,
        ok: bool,
        label: str,
    ) -> bool:
        if type(kind) is not SpanKind:
            raise TelemetryError("invalid span kind")
        if type(step) is not int or not (0 <= step <= MAX_STEPS_U32):
            raise TelemetryError("invalid step")
        if type(duration_ns) is not int or duration_ns < 0:
            raise TelemetryError("invalid duration_ns")
        if type(ok) is not bool:
            raise TelemetryError("invalid ok flag")
        if type(label) is not str or _LABEL_RE.fullmatch(label) is None:
            raise TelemetryError("invalid label")

        if kind is SpanKind.RUN:
            self._total_duration_ns += duration_ns
        elif kind is SpanKind.MODEL_CALL:
            self._model_calls += 1
            self._model_duration_ns += duration_ns
        elif kind is SpanKind.TOOL_DISPATCH:
            self._tool_calls += 1
            self._tool_duration_ns += duration_ns
            if not ok:
                self._tool_errors += 1

        if len(self._spans) < self._max_spans:
            self._spans.append(
                SpanRecord(
                    run_id=self.run_id,
                    kind=kind,
                    step=step,
                    duration_ns=duration_ns,
                    ok=ok,
                    label=label,
                )
            )
            return True
        self._spans_dropped += 1
        return False

    @property
    def spans(self) -> tuple[SpanRecord, ...]:
        return tuple(self._spans)

    def summary(self) -> RunMetrics:
        return RunMetrics(
            run_id=self.run_id,
            total_duration_ns=self._total_duration_ns,
            model_calls=self._model_calls,
            model_duration_ns=self._model_duration_ns,
            tool_calls=self._tool_calls,
            tool_duration_ns=self._tool_duration_ns,
            tool_errors=self._tool_errors,
            events_recorded=self._events_recorded,
            terminal_kind=self._terminal_kind,
            spans_dropped=self._spans_dropped,
        )

    def to_jsonl(self) -> str:
        lines: list[str] = []
        for span in self._spans:
            obj = {
                "version": TELEMETRY_VERSION,
                "run_id": span.run_id,
                "kind": span.kind.value,
                "step": span.step,
                "duration_ns": span.duration_ns,
                "ok": span.ok,
                "label": span.label,
            }
            lines.append(json.dumps(obj, separators=(",", ":"), ensure_ascii=False))
        return "\n".join(lines) + ("\n" if lines else "")


def execute_with_telemetry(
    model: Model,
    input_text: str,
    max_steps: int,
    registry: ToolDispatcher,
    collector: TelemetryCollector,
) -> tuple[Event, ...]:
    """Execute a bounded run while collecting structural spans and metrics."""
    if type(max_steps) is not int or not (0 <= max_steps <= MAX_STEPS_U32):
        raise TelemetryError("max_steps must be an integer in 0..=0xffffffff")
    if not isinstance(collector, TelemetryCollector):
        raise TelemetryError("invalid collector")

    run_start = time.perf_counter_ns()
    events: list[Event] = []
    terminal_kind = "Exception"
    run_ok = False
    run_label = "exception"
    terminal_step = 0

    try:
        events.append(Event("Started", 0, input_text))
        for step in range(1, max_steps + 1):
            t0 = time.perf_counter_ns()
            try:
                decision = model.decide(input_text, tuple(events))
            except ModelError as error:
                collector.record(
                    SpanKind.MODEL_CALL,
                    step,
                    max(0, time.perf_counter_ns() - t0),
                    False,
                    "error",
                )
                events.append(Event("Failed", step, str(error)))
                terminal_kind = "Failed"
                run_ok = False
                run_label = "failed"
                terminal_step = step
                return tuple(events)
            except BaseException:
                collector.record(
                    SpanKind.MODEL_CALL,
                    step,
                    max(0, time.perf_counter_ns() - t0),
                    False,
                    "exception",
                )
                raise

            model_ns = max(0, time.perf_counter_ns() - t0)
            if isinstance(decision, Continue):
                collector.record(SpanKind.MODEL_CALL, step, model_ns, True, "continue")
                events.append(Event("Continued", step, decision.value))
            elif isinstance(decision, ToolCall):
                collector.record(SpanKind.MODEL_CALL, step, model_ns, True, "call")
                tool_label = (
                    decision.name
                    if _valid_tool_name(decision.name)
                    else "invalid_tool_name"
                )
                td0 = time.perf_counter_ns()
                try:
                    outcome = registry.dispatch(decision)
                except BaseException:
                    collector.record(
                        SpanKind.TOOL_DISPATCH,
                        step,
                        max(0, time.perf_counter_ns() - td0),
                        False,
                        tool_label,
                    )
                    raise
                tool_ns = max(0, time.perf_counter_ns() - td0)
                tool_ok = outcome.error is None and outcome.value is not None
                collector.record(
                    SpanKind.TOOL_DISPATCH, step, tool_ns, tool_ok, tool_label
                )
                events.append(
                    Event("ToolResult", step, "", ToolRecord(decision, outcome))
                )
            elif isinstance(decision, Finish):
                collector.record(SpanKind.MODEL_CALL, step, model_ns, True, "finish")
                events.append(Event("Completed", step, decision.value))
                terminal_kind = "Completed"
                run_ok = True
                run_label = "completed"
                terminal_step = step
                return tuple(events)
            else:
                collector.record(
                    SpanKind.MODEL_CALL, step, model_ns, False, "invalid_decision"
                )
                raise TypeError("model returned an invalid decision")

        events.append(Event("LimitReached", max_steps, ""))
        terminal_kind = "LimitReached"
        run_ok = False
        run_label = "limit_reached"
        terminal_step = max_steps
        return tuple(events)
    finally:
        collector._events_recorded = len(events)
        collector._terminal_kind = terminal_kind
        collector.record(
            SpanKind.RUN,
            terminal_step,
            max(0, time.perf_counter_ns() - run_start),
            run_ok,
            run_label,
        )
