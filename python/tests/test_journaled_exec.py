import tempfile
import unittest
from pathlib import Path

from quanta_reference import (
    Continue,
    Finish,
    MockModel,
    ModelError,
    execute_with_tools,
)
from quanta_reference.journal import JournalError, recover_journal
from quanta_reference.journaled import (
    execute_journaled,
    execute_with_tools_journaled,
)
from quanta_reference.recovery import RecordKind, Status, StatusKind
from quanta_reference.tools import ToolCall, ToolOutcome, ToolRegistry


class CountingDispatcher:
    def __init__(self, inner=None, on_dispatch=None):
        self.inner = inner
        self.on_dispatch = on_dispatch
        self.calls = 0

    def dispatch(self, call: ToolCall) -> ToolOutcome:
        self.calls += 1
        if self.on_dispatch is not None:
            return self.on_dispatch(call)
        return self.inner.dispatch(call)


class JournaledExecTests(unittest.TestCase):
    def test_continue_call_ok_call_error_finish_matches_in_memory(self) -> None:
        script = [
            Continue("thinking"),
            ToolCall("add", {"a": 2, "b": 3}),
            ToolCall("add", {"a": 2**63 - 1, "b": 1}),
            Finish("done"),
        ]
        registry_mem = ToolRegistry()
        registry_mem.enable("add")
        expected = tuple(
            execute_with_tools(MockModel(script), "task", 5, registry_mem)
        )

        registry_j = ToolRegistry()
        registry_j.enable("add")
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "run.aegj"
            actual = execute_with_tools_journaled(
                MockModel(script), "task", 5, registry_j, path, "run-1"
            )
            self.assertIsInstance(actual, tuple)
            self.assertEqual(actual, expected)
            self.assertFalse(Path(f"{path}.lock").exists())

            report = recover_journal(path)
            self.assertEqual(report.run_id, "run-1")
            self.assertEqual(report.status, Status(StatusKind.TERMINAL))
            self.assertIsNone(report.pending_intent_id)
            kinds = [e.payload.record.kind for e in report.entries]
            self.assertEqual(
                kinds,
                [
                    RecordKind.STARTED,
                    RecordKind.CONTINUED,
                    RecordKind.TOOL_INTENT,
                    RecordKind.TOOL_OUTCOME,
                    RecordKind.TOOL_INTENT,
                    RecordKind.TOOL_OUTCOME,
                    RecordKind.COMPLETED,
                ],
            )
            self.assertEqual(report.entries[2].payload.intent_id, "run-1-step-2")
            self.assertEqual(report.entries[2].payload.tool, "add")
            self.assertEqual(report.entries[3].payload.intent_id, "run-1-step-2")
            self.assertEqual(report.entries[3].payload.status, "ok")
            self.assertIsNone(report.entries[3].payload.error)
            self.assertEqual(report.entries[4].payload.intent_id, "run-1-step-3")
            self.assertEqual(report.entries[4].payload.tool, "add")
            self.assertEqual(report.entries[5].payload.intent_id, "run-1-step-3")
            self.assertEqual(report.entries[5].payload.status, "error")
            self.assertEqual(report.entries[5].payload.error, "overflow")

    def test_all_error_codes_mapped(self) -> None:
        cases = [
            ("UnknownTool", "unknown_tool"),
            ("InvalidArguments", "invalid_arguments"),
            ("Overflow", "overflow"),
            ("InvalidResult", "invalid_result"),
        ]
        for tool_err, expected_code in cases:
            with self.subTest(tool_err=tool_err):
                dispatcher = CountingDispatcher(
                    on_dispatch=lambda _c, err=tool_err: ToolOutcome(error=err)
                )
                with tempfile.TemporaryDirectory() as td:
                    path = Path(td) / "err.aegj"
                    events = execute_with_tools_journaled(
                        MockModel([ToolCall("probe", {}), Finish("ok")]),
                        "task",
                        2,
                        dispatcher,
                        path,
                        "run-err",
                    )
                    self.assertEqual(events[1].tool.outcome.error, tool_err)
                    report = recover_journal(path)
                    self.assertEqual(report.status, Status(StatusKind.TERMINAL))
                    self.assertEqual(report.entries[2].payload.status, "error")
                    self.assertEqual(report.entries[2].payload.error, expected_code)

    def test_zero_step_budget_never_calls_model(self) -> None:
        called = 0

        class NeverCalledModel:
            def decide(self, _input, _history):
                nonlocal called
                called += 1
                return Finish("should-not-run")

        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "zero.aegj"
            events = execute_journaled(NeverCalledModel(), "task", 0, path, "run-zero")
            self.assertEqual(called, 0)
            self.assertEqual([e.kind for e in events], ["Started", "LimitReached"])
            self.assertEqual(events[1].step, 0)
            self.assertFalse(Path(f"{path}.lock").exists())

            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.TERMINAL))
            self.assertEqual(
                [e.payload.record.kind for e in report.entries],
                [RecordKind.STARTED, RecordKind.LIMIT_REACHED],
            )
            self.assertEqual(report.entries[0].payload.record.value, 0)
            self.assertEqual(report.entries[1].payload.record.value, 0)

    def test_model_error_writes_failed_and_recovers_terminal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "fail.aegj"
            events = execute_journaled(
                MockModel([ModelError("offline")]), "task", 3, path, "run-fail"
            )
            self.assertEqual([e.kind for e in events], ["Started", "Failed"])
            self.assertEqual(events[1].step, 1)
            self.assertEqual(events[1].value, "offline")
            self.assertFalse(Path(f"{path}.lock").exists())

            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.TERMINAL))
            self.assertEqual(
                [e.payload.record.kind for e in report.entries],
                [RecordKind.STARTED, RecordKind.FAILED],
            )
            self.assertEqual(report.entries[1].payload.record.value, 1)

    def test_budget_exhaustion_writes_limit_reached_and_recovers_terminal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "limit.aegj"
            events = execute_journaled(
                MockModel([Continue("one"), Continue("two"), Finish("unused")]),
                "task",
                2,
                path,
                "run-limit",
            )
            self.assertEqual(
                [e.kind for e in events],
                ["Started", "Continued", "Continued", "LimitReached"],
            )
            self.assertEqual(events[-1].step, 2)
            self.assertFalse(Path(f"{path}.lock").exists())

            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.TERMINAL))
            self.assertEqual(
                [e.payload.record.kind for e in report.entries],
                [
                    RecordKind.STARTED,
                    RecordKind.CONTINUED,
                    RecordKind.CONTINUED,
                    RecordKind.LIMIT_REACHED,
                ],
            )
            self.assertEqual(report.entries[-1].payload.record.value, 2)

    def test_invalid_tool_name_raises_before_dispatch(self) -> None:
        bad_names = ["", "BadName", "1tool", "bad-name", "a" * 65, "tool!"]
        for name in bad_names:
            with self.subTest(tool_name=name):
                dispatcher = CountingDispatcher(inner=ToolRegistry())
                with tempfile.TemporaryDirectory() as td:
                    path = Path(td) / "bad_tool.aegj"
                    with self.assertRaises(JournalError):
                        execute_with_tools_journaled(
                            MockModel([ToolCall(name, {})]),
                            "task",
                            2,
                            dispatcher,
                            path,
                            "run-bad-tool",
                        )
                    self.assertEqual(dispatcher.calls, 0)
                    self.assertFalse(Path(f"{path}.lock").exists())
                    report = recover_journal(path)
                    self.assertEqual(
                        report.status, Status(StatusKind.AWAITING_DECISION, 1)
                    )

    def test_intent_persisted_before_dispatch_visible_as_indeterminate(self) -> None:
        observed = {}
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "mid.aegj"

            def inspect_during_dispatch(_call: ToolCall) -> ToolOutcome:
                mid = recover_journal(path)
                observed["status"] = mid.status
                observed["pending_intent_id"] = mid.pending_intent_id
                observed["entry_count"] = len(mid.entries)
                return ToolOutcome(value="ok")

            dispatcher = CountingDispatcher(on_dispatch=inspect_during_dispatch)
            events = execute_with_tools_journaled(
                MockModel([Continue("prep"), ToolCall("echo", {"text": "hi"}), Finish("done")]),
                "task",
                4,
                dispatcher,
                path,
                "run-mid",
            )
            self.assertEqual(dispatcher.calls, 1)
            self.assertEqual(events[2].tool.outcome.value, "ok")
            self.assertEqual(
                observed["status"], Status(StatusKind.INDETERMINATE_TOOL, 2)
            )
            self.assertEqual(observed["pending_intent_id"], "run-mid-step-2")
            self.assertEqual(observed["entry_count"], 3)

            final = recover_journal(path)
            self.assertEqual(final.status, Status(StatusKind.TERMINAL))
            self.assertIsNone(final.pending_intent_id)

    def test_reuse_existing_journal_path_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "existing.aegj"
            execute_journaled(MockModel([Finish("first")]), "task", 1, path, "run-1")
            original_bytes = path.read_bytes()

            with self.assertRaises(FileExistsError):
                execute_journaled(MockModel([Finish("second")]), "task", 1, path, "run-2")
            self.assertEqual(path.read_bytes(), original_bytes)
            self.assertFalse(Path(f"{path}.lock").exists())

            # Existing lockfile also fails closed with JournalError.
            lock_path = Path(f"{path}.lock")
            fresh_path = Path(td) / "locked.aegj"
            fresh_lock = Path(f"{fresh_path}.lock")
            fresh_lock.write_text("99999\n", encoding="ascii")
            with self.assertRaises(JournalError):
                execute_journaled(MockModel([Finish("x")]), "task", 1, fresh_path, "run-3")
            self.assertFalse(fresh_path.exists())
            self.assertTrue(fresh_lock.exists())
            self.assertFalse(lock_path.exists())

    def test_invalid_max_steps_fails_closed(self) -> None:
        invalid_values = [True, False, -1, -100, 0x100000000, 1.0, "1", None]
        with tempfile.TemporaryDirectory() as td:
            for idx, bad in enumerate(invalid_values):
                with self.subTest(max_steps=bad):
                    path = Path(td) / f"bad_{idx}.aegj"
                    with self.assertRaises(JournalError):
                        execute_journaled(
                            MockModel([Finish("x")]), "task", bad, path, "run-bad"
                        )
                    self.assertFalse(path.exists())
                    self.assertFalse(Path(f"{path}.lock").exists())

    def test_unexpected_dispatcher_exception_releases_lock_and_leaves_indeterminate(
        self,
    ) -> None:
        def boom(_call: ToolCall) -> ToolOutcome:
            raise RuntimeError("handler exploded")

        dispatcher = CountingDispatcher(on_dispatch=boom)
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "crash.aegj"
            with self.assertRaisesRegex(RuntimeError, "handler exploded"):
                execute_with_tools_journaled(
                    MockModel([ToolCall("risky", {})]),
                    "task",
                    2,
                    dispatcher,
                    path,
                    "run-crash",
                )
            self.assertEqual(dispatcher.calls, 1)
            self.assertFalse(Path(f"{path}.lock").exists())

            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.INDETERMINATE_TOOL, 1))
            self.assertEqual(report.pending_intent_id, "run-crash-step-1")
            self.assertEqual(
                [e.payload.record.kind for e in report.entries],
                [RecordKind.STARTED, RecordKind.TOOL_INTENT],
            )

    def test_unexpected_model_exception_releases_lock(self) -> None:
        class BoomModel:
            def decide(self, _input, _history):
                raise RuntimeError("model exploded")

        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "model_boom.aegj"
            with self.assertRaisesRegex(RuntimeError, "model exploded"):
                execute_journaled(BoomModel(), "task", 2, path, "run-mboom")
            self.assertFalse(Path(f"{path}.lock").exists())
            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.AWAITING_DECISION, 1))

    def test_boolean_and_zero_tool_values_persist_as_ok(self) -> None:
        outputs = [ToolOutcome(value=False), ToolOutcome(value=0), ToolOutcome(value="")]
        idx = 0

        def produce(_call: ToolCall) -> ToolOutcome:
            nonlocal idx
            out = outputs[idx]
            idx += 1
            return out

        dispatcher = CountingDispatcher(on_dispatch=produce)
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "falsy.aegj"
            execute_with_tools_journaled(
                MockModel(
                    [
                        ToolCall("flag", {}),
                        ToolCall("count", {}),
                        ToolCall("empty", {}),
                        Finish("ok"),
                    ]
                ),
                "task",
                4,
                dispatcher,
                path,
                "run-falsy",
            )
            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.TERMINAL))
            outcome_entries = [
                e for e in report.entries if e.payload.record.kind is RecordKind.TOOL_OUTCOME
            ]
            self.assertEqual(len(outcome_entries), 3)
            for entry in outcome_entries:
                self.assertEqual(entry.payload.status, "ok")
                self.assertIsNone(entry.payload.error)


if __name__ == "__main__":
    unittest.main()
