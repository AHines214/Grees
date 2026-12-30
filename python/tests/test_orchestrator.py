"""Tests for bounded concurrent orchestration in quanta_reference.orchestrator."""
from __future__ import annotations

from pathlib import Path
import tempfile
import threading
import time
import unittest

from quanta_reference import Continue, Event, Finish, MockModel, ModelError, ToolCall, ToolRegistry
from quanta_reference.journal import recover_journal
from quanta_reference.orchestrator import (
    MAX_CONCURRENCY,
    MAX_TASKS,
    OrchestratorConfig,
    OrchestratorError,
    RunStatus,
    TaskSpec,
    run_batch,
    run_batch_journaled,
)
from quanta_reference.recovery import StatusKind


class _CallbackModel:
    def __init__(self, fn):
        self._fn = fn
        self.calls = 0

    def decide(self, input_text, history):
        self.calls += 1
        return self._fn(self.calls, input_text, history)


class OrchestratorTests(unittest.TestCase):
    def test_empty_batch_returns_empty_tuple(self):
        self.assertEqual(run_batch([]), ())
        self.assertEqual(
            run_batch([], config=OrchestratorConfig(max_concurrency=4)),
            (),
        )

    def test_default_config_and_dispatcher(self):
        tasks = [
            TaskSpec("run_1", "hello", 2, MockModel([Finish("done")])),
        ]
        outcomes = run_batch(tasks)
        self.assertEqual(len(outcomes), 1)
        self.assertEqual(outcomes[0].index, 0)
        self.assertEqual(outcomes[0].run_id, "run_1")
        self.assertEqual(outcomes[0].status, RunStatus.COMPLETED)
        self.assertEqual(outcomes[0].events[-1], Event("Completed", 1, "done"))

    def test_validation_rejects_invalid_config(self):
        bad_concurrencies = [0, -1, True, False, MAX_CONCURRENCY + 1, 1.5, "2"]
        for value in bad_concurrencies:
            with self.subTest(max_concurrency=value):
                with self.assertRaises(OrchestratorError):
                    run_batch([], config=OrchestratorConfig(max_concurrency=value))

        with self.assertRaises(OrchestratorError):
            run_batch([], config="not-a-config")  # type: ignore[arg-type]

        with self.assertRaises(OrchestratorError):
            run_batch([], config=OrchestratorConfig(max_concurrency=1, cancel="nope"))  # type: ignore[arg-type]

    def test_validation_rejects_too_many_tasks(self):
        tasks = [
            TaskSpec(f"r{i}", "in", 0, MockModel([]))
            for i in range(MAX_TASKS + 1)
        ]
        with self.assertRaises(OrchestratorError):
            run_batch(tasks, config=OrchestratorConfig(max_concurrency=1))

    def test_validation_rejects_bad_and_duplicate_run_ids(self):
        bad_ids = ["", "a" * 65, "has space", "bad/id", "bad.id", "caf\u00e9", 123]
        for bad_id in bad_ids:
            with self.subTest(run_id=bad_id):
                tasks = [TaskSpec(bad_id, "in", 1, MockModel([Finish("ok")]))]  # type: ignore[arg-type]
                with self.assertRaises(OrchestratorError):
                    run_batch(tasks)

        dup_tasks = [
            TaskSpec("same-id", "a", 1, MockModel([Finish("1")])),
            TaskSpec("same-id", "b", 1, MockModel([Finish("2")])),
        ]
        with self.assertRaises(OrchestratorError):
            run_batch(dup_tasks)

        # Max valid length (64 ASCII chars) is accepted.
        long_id = "A" * 32 + "_" + "0" * 15 + "-" + "z" * 15
        self.assertEqual(len(long_id), 64)
        outcomes = run_batch([TaskSpec(long_id, "x", 1, MockModel([Finish("ok")]))])
        self.assertEqual(outcomes[0].status, RunStatus.COMPLETED)

    def test_validation_rejects_bad_max_steps_and_task_fields(self):
        for bad_steps in (-1, True, False, 1.5, "1"):
            with self.subTest(max_steps=bad_steps):
                tasks = [TaskSpec("r1", "in", bad_steps, MockModel([Finish("ok")]))]  # type: ignore[arg-type]
                with self.assertRaises(OrchestratorError):
                    run_batch(tasks)

        with self.assertRaises(OrchestratorError):
            run_batch(["not-a-task"])  # type: ignore[list-item]

        with self.assertRaises(OrchestratorError):
            run_batch([TaskSpec("r1", 123, 1, MockModel([Finish("ok")]))])  # type: ignore[arg-type]

    def test_bounded_parallelism_hits_and_never_exceeds_limit(self):
        lock = threading.Lock()
        active = 0
        peak = 0
        barrier = threading.Barrier(2)

        def worker(call_num, input_text, history):
            nonlocal active, peak
            with lock:
                active += 1
                if active > peak:
                    peak = active
            try:
                barrier.wait(timeout=5.0)
                time.sleep(0.02)
            finally:
                with lock:
                    active -= 1
            return Finish(f"ok-{input_text}")

        tasks = [
            TaskSpec(f"p-{i}", str(i), 1, _CallbackModel(worker))
            for i in range(6)
        ]
        outcomes = run_batch(tasks, config=OrchestratorConfig(max_concurrency=2))
        self.assertEqual(peak, 2)
        self.assertEqual([o.index for o in outcomes], list(range(6)))
        self.assertTrue(all(o.status is RunStatus.COMPLETED for o in outcomes))

    def test_deterministic_ordering_regardless_of_completion_order(self):
        delays = [0.06, 0.03, 0.00]

        def make_model(idx, delay):
            def decide(call_num, input_text, history):
                if delay:
                    time.sleep(delay)
                return Finish(f"result-{idx}")
            return _CallbackModel(decide)

        tasks = [
            TaskSpec(f"ord-{i}", f"in-{i}", 1, make_model(i, delays[i]))
            for i in range(len(delays))
        ]
        outcomes = run_batch(tasks, config=OrchestratorConfig(max_concurrency=3))
        self.assertEqual([o.index for o in outcomes], [0, 1, 2])
        self.assertEqual([o.run_id for o in outcomes], ["ord-0", "ord-1", "ord-2"])
        self.assertEqual(
            [o.events[-1].value for o in outcomes],
            ["result-0", "result-1", "result-2"],
        )

    def test_pre_cancelled_skips_all_models_including_zero_steps(self):
        cancel = threading.Event()
        cancel.set()
        m1 = _CallbackModel(lambda *_: Finish("should-not-run"))
        m2 = _CallbackModel(lambda *_: Finish("should-not-run"))
        tasks = [
            TaskSpec("c-1", "a", 3, m1),
            TaskSpec("c-2", "b", 0, m2),
        ]
        outcomes = run_batch(tasks, config=OrchestratorConfig(max_concurrency=2, cancel=cancel))
        self.assertEqual(m1.calls, 0)
        self.assertEqual(m2.calls, 0)
        for o in outcomes:
            self.assertEqual(o.status, RunStatus.CANCELLED)
            self.assertEqual(o.events[-1].kind, "Failed")
            self.assertEqual(o.events[-1].value, "cancelled")

    def test_mid_batch_cancellation_stops_in_flight_and_queued_tasks(self):
        cancel = threading.Event()
        cancelling_started = threading.Event()

        def first_decide(call_num, input_text, history):
            if call_num == 1:
                cancelling_started.set()
                cancel.set()
                return Continue("step-1")
            return Finish("should-not-reach-step-2")

        m_first = _CallbackModel(first_decide)
        m_queued = _CallbackModel(lambda *_: Finish("should-not-run"))
        tasks = [
            TaskSpec("mid-0", "in0", 3, m_first),
            TaskSpec("mid-1", "in1", 3, m_queued),
        ]
        outcomes = run_batch(
            tasks,
            config=OrchestratorConfig(max_concurrency=1, cancel=cancel),
        )
        self.assertTrue(cancelling_started.is_set())
        self.assertEqual(m_first.calls, 1)
        self.assertEqual(m_queued.calls, 0)
        self.assertEqual(outcomes[0].status, RunStatus.CANCELLED)
        self.assertEqual(outcomes[0].events[-1], Event("Failed", 2, "cancelled"))
        self.assertEqual(outcomes[1].status, RunStatus.CANCELLED)
        self.assertEqual(outcomes[1].events[-1], Event("Failed", 0, "cancelled"))

    def test_model_error_and_limit_reached_statuses(self):
        tasks = [
            TaskSpec("m-err", "a", 2, MockModel([ModelError("cancelled")])),
            TaskSpec("m-lim", "b", 1, MockModel([Continue("step")])),
            TaskSpec("m-zero", "c", 0, MockModel([Finish("never")])),
        ]
        outcomes = run_batch(tasks, config=OrchestratorConfig(max_concurrency=2))
        self.assertEqual(outcomes[0].status, RunStatus.FAILED)
        self.assertEqual(outcomes[0].events[-1], Event("Failed", 1, "cancelled"))
        self.assertEqual(outcomes[1].status, RunStatus.LIMIT_REACHED)
        self.assertEqual(outcomes[1].events[-1], Event("LimitReached", 1, ""))
        self.assertEqual(outcomes[2].status, RunStatus.LIMIT_REACHED)
        self.assertEqual(outcomes[2].events[-1], Event("LimitReached", 0, ""))

    def test_crashing_task_isolated_from_siblings(self):
        def boom(call_num, input_text, history):
            raise RuntimeError("secret internal failure")

        tasks = [
            TaskSpec("ok-before", "a", 1, MockModel([Finish("before")])),
            TaskSpec("crasher", "b", 1, _CallbackModel(boom)),
            TaskSpec("ok-after", "c", 1, MockModel([Finish("after")])),
        ]
        outcomes = run_batch(tasks, config=OrchestratorConfig(max_concurrency=2))
        self.assertEqual(outcomes[0].status, RunStatus.COMPLETED)
        self.assertEqual(outcomes[1].status, RunStatus.CRASHED)
        self.assertEqual(outcomes[1].events[-1].kind, "Failed")
        self.assertIn("RuntimeError", outcomes[1].events[-1].value)
        self.assertNotIn("secret internal failure", outcomes[1].events[-1].value)
        self.assertEqual(outcomes[2].status, RunStatus.COMPLETED)

    def test_shared_tool_registry_across_concurrent_tasks(self):
        registry = ToolRegistry()
        registry.enable("echo")
        registry.enable("add")

        tasks = [
            TaskSpec(
                f"tool-{i}",
                f"in-{i}",
                3,
                MockModel([
                    ToolCall("echo", {"text": f"msg-{i}"}),
                    ToolCall("add", {"a": i, "b": 10}),
                    Finish(f"done-{i}"),
                ]),
            )
            for i in range(8)
        ]
        outcomes = run_batch(
            tasks,
            dispatcher=registry,
            config=OrchestratorConfig(max_concurrency=4),
        )
        self.assertEqual(len(outcomes), 8)
        for i, outcome in enumerate(outcomes):
            self.assertEqual(outcome.index, i)
            self.assertEqual(outcome.status, RunStatus.COMPLETED)
            self.assertEqual(outcome.events[1].tool.outcome.value, f"msg-{i}")
            self.assertEqual(outcome.events[2].tool.outcome.value, i + 10)
            self.assertEqual(outcome.events[3], Event("Completed", 3, f"done-{i}"))

    def test_run_batch_journaled_invalid_journal_dir_raises(self):
        with self.assertRaises(OrchestratorError):
            run_batch_journaled([], journal_dir=None)
        with self.assertRaises(OrchestratorError):
            run_batch_journaled([], journal_dir="")
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "does-not-exist"
            with self.assertRaises(OrchestratorError):
                run_batch_journaled([], journal_dir=missing)
            not_a_dir = Path(tmp) / "file.txt"
            not_a_dir.write_text("hi", encoding="utf-8")
            with self.assertRaises(OrchestratorError):
                run_batch_journaled([], journal_dir=not_a_dir)

    def test_run_batch_journaled_creates_recoverable_files_in_deterministic_order(self):
        registry = ToolRegistry()
        registry.enable("echo")
        delays = [0.05, 0.02, 0.0]

        def make_model(idx, delay):
            def decide(call_num, input_text, history):
                if call_num == 1:
                    if delay:
                        time.sleep(delay)
                    return ToolCall("echo", {"text": f"t-{idx}"})
                return Finish(f"done-{idx}")
            return _CallbackModel(decide)

        with tempfile.TemporaryDirectory() as tmp:
            journal_dir = Path(tmp)
            tasks = [
                TaskSpec(f"jr-{i}", f"in-{i}", 2, make_model(i, delays[i]))
                for i in range(3)
            ]
            outcomes = run_batch_journaled(
                tasks,
                dispatcher=registry,
                config=OrchestratorConfig(max_concurrency=3),
                journal_dir=journal_dir,
            )
            self.assertEqual([o.index for o in outcomes], [0, 1, 2])
            self.assertEqual([o.run_id for o in outcomes], ["jr-0", "jr-1", "jr-2"])
            for i, outcome in enumerate(outcomes):
                self.assertEqual(outcome.status, RunStatus.COMPLETED)
                self.assertEqual(outcome.events[1].tool.outcome.value, f"t-{i}")
                jpath = journal_dir / f"jr-{i}.aegj"
                self.assertTrue(jpath.exists())
                self.assertFalse(Path(f"{jpath}.lock").exists())
                report = recover_journal(jpath)
                self.assertEqual(report.run_id, f"jr-{i}")
                self.assertEqual(report.status.kind, StatusKind.TERMINAL)

    def test_run_batch_journaled_empty_batch(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(run_batch_journaled([], journal_dir=tmp), ())

    def test_run_batch_journaled_pre_cancel_and_mid_batch_cancel(self):
        with tempfile.TemporaryDirectory() as tmp:
            journal_dir = Path(tmp)
            # Pre-cancelled: skips creating journal files.
            pre_cancel = threading.Event()
            pre_cancel.set()
            m_pre = _CallbackModel(lambda *_: Finish("never"))
            pre_outcomes = run_batch_journaled(
                [TaskSpec("pre-0", "a", 2, m_pre)],
                config=OrchestratorConfig(max_concurrency=1, cancel=pre_cancel),
                journal_dir=journal_dir,
            )
            self.assertEqual(m_pre.calls, 0)
            self.assertEqual(pre_outcomes[0].status, RunStatus.CANCELLED)
            self.assertFalse((journal_dir / "pre-0.aegj").exists())
            self.assertFalse((journal_dir / "pre-0.aegj.lock").exists())

            # Mid-batch cancel: first task persists Failed(2) and recovers TERMINAL;
            # second task is skipped without creating a journal file.
            mid_cancel = threading.Event()

            def first_decide(call_num, input_text, history):
                if call_num == 1:
                    mid_cancel.set()
                    return Continue("step-1")
                return Finish("should-not-run")

            m_first = _CallbackModel(first_decide)
            m_second = _CallbackModel(lambda *_: Finish("should-not-run"))
            mid_outcomes = run_batch_journaled(
                [
                    TaskSpec("mid-j0", "a", 3, m_first),
                    TaskSpec("mid-j1", "b", 3, m_second),
                ],
                config=OrchestratorConfig(max_concurrency=1, cancel=mid_cancel),
                journal_dir=journal_dir,
            )
            self.assertEqual(m_first.calls, 1)
            self.assertEqual(m_second.calls, 0)
            self.assertEqual(mid_outcomes[0].status, RunStatus.CANCELLED)
            self.assertEqual(mid_outcomes[1].status, RunStatus.CANCELLED)
            j0 = journal_dir / "mid-j0.aegj"
            self.assertTrue(j0.exists())
            self.assertFalse(Path(f"{j0}.lock").exists())
            self.assertEqual(recover_journal(j0).status.kind, StatusKind.TERMINAL)
            self.assertFalse((journal_dir / "mid-j1.aegj").exists())

    def test_run_batch_journaled_isolates_crash_and_releases_lock(self):
        class _BoomDispatcher:
            def dispatch(self, call):
                raise RuntimeError("secret boom")

        with tempfile.TemporaryDirectory() as tmp:
            journal_dir = Path(tmp)
            tasks = [
                TaskSpec("ok-j", "a", 1, MockModel([Finish("ok")])),
                TaskSpec("crash-j", "b", 2, MockModel([ToolCall("echo", {"text": "x"})])),
            ]
            outcomes = run_batch_journaled(
                tasks,
                dispatcher=_BoomDispatcher(),
                config=OrchestratorConfig(max_concurrency=2),
                journal_dir=journal_dir,
            )
            self.assertEqual(outcomes[0].status, RunStatus.COMPLETED)
            self.assertEqual(outcomes[1].status, RunStatus.CRASHED)
            self.assertIn("RuntimeError", outcomes[1].events[-1].value)
            self.assertNotIn("secret boom", outcomes[1].events[-1].value)
            crash_path = journal_dir / "crash-j.aegj"
            self.assertTrue(crash_path.exists())
            self.assertFalse(Path(f"{crash_path}.lock").exists())
            report = recover_journal(crash_path)
            self.assertEqual(report.status.kind, StatusKind.INDETERMINATE_TOOL)
            self.assertEqual(report.status.step, 1)

    def test_run_batch_journaled_never_overwrites_existing_journal(self):
        with tempfile.TemporaryDirectory() as tmp:
            journal_dir = Path(tmp)
            existing = journal_dir / "dup-j.aegj"
            existing.write_bytes(b"SENTINEL")
            locked = journal_dir / "lock-j.aegj.lock"
            locked.write_text("999999999\n", encoding="ascii")
            outcomes = run_batch_journaled(
                [
                    TaskSpec("dup-j", "a", 1, MockModel([Finish("nope")])),
                    TaskSpec("lock-j", "b", 1, MockModel([Finish("nope")])),
                    TaskSpec("fresh-j", "c", 1, MockModel([Finish("ok")])),
                ],
                config=OrchestratorConfig(max_concurrency=3),
                journal_dir=journal_dir,
            )
            self.assertEqual(outcomes[0].status, RunStatus.FAILED)
            self.assertEqual(outcomes[0].events, (
                Event("Started", 0, "a"),
                Event("Failed", 0, "journal already exists"),
            ))
            self.assertEqual(existing.read_bytes(), b"SENTINEL")
            self.assertFalse(Path(f"{existing}.lock").exists())

            self.assertEqual(outcomes[1].status, RunStatus.FAILED)
            self.assertEqual(outcomes[1].events, (
                Event("Started", 0, "b"),
                Event("Failed", 0, "journal error"),
            ))
            self.assertTrue(locked.exists())
            self.assertFalse((journal_dir / "lock-j.aegj").exists())

            self.assertEqual(outcomes[2].status, RunStatus.COMPLETED)
            self.assertEqual(
                recover_journal(journal_dir / "fresh-j.aegj").status.kind,
                StatusKind.TERMINAL,
            )


if __name__ == "__main__":
    unittest.main()
