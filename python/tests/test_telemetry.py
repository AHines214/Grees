import json
import unittest

from quanta_reference import Continue, Finish, MockModel, ModelError, execute_with_tools
from quanta_reference.telemetry import (
    MAX_SPANS,
    TELEMETRY_VERSION,
    DurationSummary,
    SpanKind,
    TelemetryCollector,
    TelemetryError,
    execute_with_telemetry,
    summary_stats,
)
from quanta_reference.tools import ToolCall, ToolRegistry


class TelemetryTests(unittest.TestCase):
    def test_continue_call_ok_call_err_finish_parity_and_jsonl(self) -> None:
        script = [
            Continue("thinking"),
            ToolCall("add", {"a": 2, "b": 3}),
            ToolCall("add", {"a": 2**63 - 1, "b": 1}),
            Finish("done"),
        ]
        reg_mem = ToolRegistry()
        reg_mem.enable("add")
        expected = tuple(execute_with_tools(MockModel(script), "task", 5, reg_mem))

        reg_tel = ToolRegistry()
        reg_tel.enable("add")
        collector = TelemetryCollector("run-tel-1")
        actual = execute_with_telemetry(
            MockModel(script), "task", 5, reg_tel, collector
        )
        self.assertEqual(actual, expected)

        metrics = collector.summary()
        self.assertEqual(metrics.run_id, "run-tel-1")
        self.assertEqual(metrics.model_calls, 4)
        self.assertEqual(metrics.tool_calls, 2)
        self.assertEqual(metrics.tool_errors, 1)
        self.assertEqual(metrics.events_recorded, 5)
        self.assertEqual(metrics.terminal_kind, "Completed")
        self.assertEqual(metrics.spans_dropped, 0)
        self.assertGreaterEqual(metrics.total_duration_ns, 0)
        self.assertGreaterEqual(metrics.model_duration_ns, 0)
        self.assertGreaterEqual(metrics.tool_duration_ns, 0)

        jsonl = collector.to_jsonl()
        lines = jsonl.strip().splitlines()
        self.assertEqual(len(lines), 7)  # 4 model + 2 tool + 1 run
        parsed = [json.loads(line) for line in lines]
        for obj in parsed:
            self.assertEqual(obj["version"], TELEMETRY_VERSION)
            self.assertEqual(obj["run_id"], "run-tel-1")
            self.assertEqual(
                set(obj.keys()),
                {"version", "run_id", "kind", "step", "duration_ns", "ok", "label"},
            )
        self.assertEqual(
            [(o["kind"], o["step"], o["ok"], o["label"]) for o in parsed],
            [
                ("model_call", 1, True, "continue"),
                ("model_call", 2, True, "call"),
                ("tool_dispatch", 2, True, "add"),
                ("model_call", 3, True, "call"),
                ("tool_dispatch", 3, False, "add"),
                ("model_call", 4, True, "finish"),
                ("run", 4, True, "completed"),
            ],
        )

    def test_zero_step_limit_reached_model_error_and_exception(self) -> None:
        # Zero-step budget.
        c_zero = TelemetryCollector("run-zero")
        events = execute_with_telemetry(
            MockModel([Finish("unused")]), "task", 0, ToolRegistry(), c_zero
        )
        self.assertEqual([e.kind for e in events], ["Started", "LimitReached"])
        self.assertEqual(c_zero.summary().model_calls, 0)
        self.assertEqual(c_zero.summary().terminal_kind, "LimitReached")
        self.assertEqual(c_zero.spans[-1].kind, SpanKind.RUN)
        self.assertEqual(c_zero.spans[-1].label, "limit_reached")
        self.assertFalse(c_zero.spans[-1].ok)

        # Exhausted budget.
        c_lim = TelemetryCollector("run-lim")
        events = execute_with_telemetry(
            MockModel([Continue("a"), Continue("b")]), "task", 2, ToolRegistry(), c_lim
        )
        self.assertEqual(events[-1].kind, "LimitReached")
        self.assertEqual(c_lim.summary().model_calls, 2)
        self.assertEqual(c_lim.summary().events_recorded, 4)
        self.assertEqual(c_lim.summary().terminal_kind, "LimitReached")

        # ModelError.
        c_err = TelemetryCollector("run-err")
        events = execute_with_telemetry(
            MockModel([ModelError("offline")]), "task", 3, ToolRegistry(), c_err
        )
        self.assertEqual(events[-1].kind, "Failed")
        self.assertEqual(c_err.summary().model_calls, 1)
        self.assertEqual(c_err.summary().terminal_kind, "Failed")
        self.assertFalse(c_err.spans[0].ok)
        self.assertEqual(c_err.spans[0].label, "error")
        self.assertFalse(c_err.spans[-1].ok)
        self.assertEqual(c_err.spans[-1].label, "failed")

        # Unexpected exception still records RUN span with ok=False, label="exception".
        class BoomModel:
            def decide(self, _input, _history):
                raise RuntimeError("boom secret")

        c_exc = TelemetryCollector("run-exc")
        with self.assertRaisesRegex(RuntimeError, "boom secret"):
            execute_with_telemetry(BoomModel(), "task", 2, ToolRegistry(), c_exc)
        self.assertEqual(c_exc.summary().model_calls, 1)
        self.assertEqual(c_exc.summary().terminal_kind, "Exception")
        self.assertEqual(c_exc.spans[-1].kind, SpanKind.RUN)
        self.assertFalse(c_exc.spans[-1].ok)
        self.assertEqual(c_exc.spans[-1].label, "exception")
        self.assertNotIn("boom secret", c_exc.to_jsonl())

    def test_span_cap_drops_excess_but_keeps_aggregates(self) -> None:
        collector = TelemetryCollector("run-cap", max_spans=2)
        self.assertTrue(collector.record(SpanKind.MODEL_CALL, 1, 100, True, "continue"))
        self.assertTrue(collector.record(SpanKind.TOOL_DISPATCH, 1, 200, False, "add"))
        self.assertFalse(collector.record(SpanKind.MODEL_CALL, 2, 300, True, "finish"))
        self.assertFalse(collector.record(SpanKind.RUN, 2, 600, True, "completed"))
        self.assertFalse(collector.record(SpanKind.RUN, 2, 150, True, "completed"))

        self.assertEqual(len(collector.spans), 2)
        metrics = collector.summary()
        self.assertEqual(metrics.spans_dropped, 3)
        self.assertEqual(metrics.model_calls, 2)
        self.assertEqual(metrics.model_duration_ns, 400)
        self.assertEqual(metrics.tool_calls, 1)
        self.assertEqual(metrics.tool_duration_ns, 200)
        self.assertEqual(metrics.tool_errors, 1)
        self.assertEqual(metrics.total_duration_ns, 750)

    def test_privacy_omits_all_secrets_and_invalid_tool_name(self) -> None:
        secrets = [
            "SECRET_INPUT_111",
            "SECRET_CONTINUE_222",
            "SECRET_ARG_333",
            "SECRET_FINISH_444",
            "SECRET_ERR_555",
            "SECRET_TOOL_NAME_666",
        ]
        reg = ToolRegistry()
        reg.enable("echo")

        c1 = TelemetryCollector("run-priv-1")
        execute_with_telemetry(
            MockModel(
                [
                    Continue(secrets[1]),
                    ToolCall("echo", {"text": secrets[2]}),
                    ToolCall(secrets[5], {}),
                    Finish(secrets[3]),
                ]
            ),
            secrets[0],
            5,
            reg,
            c1,
        )
        c2 = TelemetryCollector("run-priv-2")
        execute_with_telemetry(
            MockModel([ModelError(secrets[4])]),
            secrets[0],
            2,
            reg,
            c2,
        )

        combined = c1.to_jsonl() + repr(c1.spans) + c2.to_jsonl() + repr(c2.spans)
        for s in secrets:
            self.assertNotIn(s, combined)
        # Invalid tool name is scrubbed to a fixed safe label.
        self.assertIn('"label":"invalid_tool_name"', c1.to_jsonl())

    def test_validation_errors(self) -> None:
        for bad_id in ("", "bad id", "bad/id", "a" * 65, 123):
            with self.subTest(run_id=bad_id):
                with self.assertRaises(TelemetryError):
                    TelemetryCollector(bad_id)  # type: ignore[arg-type]

        for bad_cap in (-1, True, MAX_SPANS + 1, "10"):
            with self.subTest(max_spans=bad_cap):
                with self.assertRaises(TelemetryError):
                    TelemetryCollector("ok-id", max_spans=bad_cap)  # type: ignore[arg-type]

        c = TelemetryCollector("ok-id")
        for bad_label in ("", "bad label", "a/b", "a" * 65, "lbl\n"):
            with self.subTest(label=bad_label):
                with self.assertRaises(TelemetryError):
                    c.record(SpanKind.MODEL_CALL, 1, 10, True, bad_label)

        for bad_steps in (True, False, -1, 0x100000000, 1.0, "1"):
            with self.subTest(max_steps=bad_steps):
                with self.assertRaises(TelemetryError):
                    execute_with_telemetry(
                        MockModel([]), "task", bad_steps, ToolRegistry(), c  # type: ignore[arg-type]
                    )

    def test_summary_stats(self) -> None:
        self.assertIsNone(summary_stats([]))
        self.assertEqual(
            summary_stats([42]),
            DurationSummary(
                count=1, min_ns=42, max_ns=42, mean_ns=42, p50_ns=42, p95_ns=42, p99_ns=42
            ),
        )
        unsorted = [100, 20, 40, 80, 60, 10, 90, 30, 50, 70]
        self.assertEqual(
            summary_stats(unsorted),
            DurationSummary(
                count=10,
                min_ns=10,
                max_ns=100,
                mean_ns=55,
                p50_ns=50,
                p95_ns=100,
                p99_ns=100,
            ),
        )
        big = 2**64 - 1
        self.assertEqual(
            summary_stats([big, big]),
            DurationSummary(
                count=2, min_ns=big, max_ns=big, mean_ns=big, p50_ns=big, p95_ns=big, p99_ns=big
            ),
        )
        with self.assertRaises(TelemetryError):
            summary_stats([-1])
        with self.assertRaises(TelemetryError):
            summary_stats([True])


if __name__ == "__main__":
    unittest.main()
