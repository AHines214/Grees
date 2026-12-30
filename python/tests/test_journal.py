import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from quanta_reference.journal import (
    JournalError,
    JournalPayload,
    JournalWriter,
    LockKind,
    LockStatus,
    break_stale_lock,
    crc32_ieee,
    decode_frame,
    encode_frame,
    inspect_lock,
    recover_journal,
)
from quanta_reference.recovery import Record, RecordKind, Status, StatusKind


class JournalTests(unittest.TestCase):
    def test_failed_append_requires_recovery(self) -> None:
        payload = JournalPayload("run", Record(RecordKind.CONTINUED, 1))
        for failure in ("partial", "zero", "fsync"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as td:
                path = Path(td) / "run.aegj"
                with JournalWriter.create(path, "run", 3) as writer:
                    real_write = os.write

                    def partial_write(fd, data):
                        real_write(fd, data[:5])
                        raise OSError("injected write failure")

                    if failure == "fsync":
                        fault = mock.patch.object(os, "fsync", side_effect=OSError("sync failed"))
                    elif failure == "partial":
                        fault = mock.patch.object(os, "write", side_effect=partial_write)
                    else:
                        fault = mock.patch.object(os, "write", return_value=0)
                    with fault, self.assertRaises(OSError):
                        writer.append_payload(payload)
                    before = path.read_bytes()
                    with self.assertRaisesRegex(JournalError, "reopen"):
                        writer.append_payload(payload)
                    self.assertEqual(path.read_bytes(), before)
                    self.assertEqual(writer.status, Status(StatusKind.AWAITING_DECISION, 1))
                if failure == "partial":
                    with self.assertRaises(JournalError):
                        recover_journal(path)
                else:
                    with JournalWriter.open_existing(path) as reopened:
                        step = 2 if failure == "fsync" else 1
                        self.assertEqual(reopened.status, Status(StatusKind.AWAITING_DECISION, step))

    def test_crc32_vector(self) -> None:
        self.assertEqual(crc32_ieee(b"123456789"), 0xCBF43926)

    def test_lifecycle_lock_and_terminal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "run.aegj"
            with JournalWriter.create(path, "run-py-1", 3) as w:
                with self.assertRaises(JournalError):
                    JournalWriter.open_existing(path)
                self.assertEqual(
                    w.append_payload(JournalPayload("run-py-1", Record(RecordKind.CONTINUED, 1))),
                    Status(StatusKind.AWAITING_DECISION, 2),
                )
                self.assertEqual(
                    w.append_payload(
                        JournalPayload(
                            "run-py-1",
                            Record(RecordKind.TOOL_INTENT, 2),
                            intent_id="i-2",
                            tool="add",
                        )
                    ),
                    Status(StatusKind.INDETERMINATE_TOOL, 2),
                )
                with self.assertRaises(JournalError):
                    w.append_payload(
                        JournalPayload(
                            "run-py-1",
                            Record(RecordKind.TOOL_OUTCOME, 2),
                            intent_id="wrong",
                            status="ok",
                        )
                    )
                self.assertEqual(
                    w.append_payload(
                        JournalPayload(
                            "run-py-1",
                            Record(RecordKind.TOOL_OUTCOME, 2),
                            intent_id="i-2",
                            status="error",
                            error="overflow",
                        )
                    ),
                    Status(StatusKind.AWAITING_DECISION, 3),
                )
                self.assertEqual(
                    w.append_payload(JournalPayload("run-py-1", Record(RecordKind.COMPLETED, 3))),
                    Status(StatusKind.TERMINAL),
                )
                with self.assertRaises(JournalError):
                    w.append_payload(JournalPayload("run-py-1", Record(RecordKind.COMPLETED, 3)))

            report = recover_journal(path)
            self.assertEqual(report.run_id, "run-py-1")
            self.assertEqual(report.status, Status(StatusKind.TERMINAL))
            self.assertEqual(len(report.entries), 5)
            self.assertIsNone(report.pending_intent_id)

    def test_indeterminate_and_reconcile_unknown(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "crash.aegj"
            with JournalWriter.create(path, "run-crash", 2) as w:
                w.append_payload(
                    JournalPayload(
                        "run-crash",
                        Record(RecordKind.TOOL_INTENT, 1),
                        intent_id="intent-a",
                        tool="echo",
                    )
                )
            report = recover_journal(path)
            self.assertEqual(report.status, Status(StatusKind.INDETERMINATE_TOOL, 1))
            self.assertEqual(report.pending_intent_id, "intent-a")
            with JournalWriter.open_existing(path) as w:
                with self.assertRaises(JournalError):
                    w.reconcile_unknown(1, "wrong")
                self.assertEqual(
                    w.reconcile_unknown(1, "intent-a"),
                    Status(StatusKind.AWAITING_DECISION, 2),
                )

    def test_corruption_truncation_version_and_sequence(self) -> None:
        p0 = JournalPayload("run-x", Record(RecordKind.STARTED, 2))
        f0 = encode_frame(0, p0)
        with self.assertRaises(JournalError):
            decode_frame(f0[:-1])
        bad_crc = bytearray(f0)
        bad_crc[20] ^= 1
        with self.assertRaises(JournalError):
            decode_frame(bytes(bad_crc))
        bad_ver = bytearray(f0)
        bad_ver[4] = 2
        with self.assertRaises(JournalError):
            decode_frame(bytes(bad_ver))
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "bad.aegj"
            path.write_bytes(f0[:-3])
            with self.assertRaises(JournalError):
                recover_journal(path)
            f_gap = encode_frame(2, JournalPayload("run-x", Record(RecordKind.CONTINUED, 1)))
            path.write_bytes(f0 + f_gap)
            with self.assertRaises(JournalError):
                recover_journal(path)
            f_other = encode_frame(1, JournalPayload("other", Record(RecordKind.CONTINUED, 1)))
            path.write_bytes(f0 + f_other)
            with self.assertRaises(JournalError):
                recover_journal(path)

    def test_lock_inspection_and_stale_lock_recovery(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "locktest.aegj"
            lock_path = Path(f"{path}.lock")

            # Unlocked path.
            self.assertEqual(inspect_lock(path), LockStatus(LockKind.UNLOCKED))
            break_stale_lock(path)  # no-op
            self.assertFalse(lock_path.exists())

            # Active writer -> LIVE, break_stale_lock refuses and preserves lockfile.
            with JournalWriter.create(path, "run-lock", 2):
                self.assertEqual(
                    inspect_lock(path),
                    LockStatus(LockKind.LIVE, os.getpid()),
                )
                with self.assertRaises(JournalError):
                    break_stale_lock(path)
                self.assertTrue(lock_path.exists())
                with self.assertRaises(JournalError):
                    JournalWriter.open_existing(path)

            self.assertEqual(inspect_lock(path), LockStatus(LockKind.UNLOCKED))

            # Stale dead PID lock -> STALE_OR_UNREADABLE -> removed -> open_existing succeeds.
            lock_path.write_text("999999999\n", encoding="ascii")
            self.assertEqual(
                inspect_lock(path),
                LockStatus(LockKind.STALE_OR_UNREADABLE, 999999999),
            )
            with self.assertRaises(JournalError):
                JournalWriter.open_existing(path)
            break_stale_lock(path)
            self.assertFalse(lock_path.exists())
            with JournalWriter.open_existing(path) as w:
                self.assertEqual(w.status, Status(StatusKind.AWAITING_DECISION, 1))

            # Unreadable/corrupt lock contents -> STALE_OR_UNREADABLE(None) -> removed.
            for raw in (b"garbage\n", b"\xff\xfe", b"", b"0\n", b"-5\n", b"9" * 70):
                with self.subTest(raw=raw):
                    lock_path.write_bytes(raw)
                    self.assertEqual(
                        inspect_lock(path),
                        LockStatus(LockKind.STALE_OR_UNREADABLE, None),
                    )
                    break_stale_lock(path)
                    self.assertFalse(lock_path.exists())

            # Non-Linux conservative behavior: valid PID treated as LIVE.
            lock_path.write_text("999999999\n", encoding="ascii")
            with mock.patch("quanta_reference.journal.sys.platform", "darwin"):
                self.assertEqual(
                    inspect_lock(path),
                    LockStatus(LockKind.LIVE, 999999999),
                )
                with self.assertRaises(JournalError):
                    break_stale_lock(path)
            self.assertTrue(lock_path.exists())

    def test_journal_frames_omit_secret_arguments_and_values(self) -> None:
        from quanta_reference import Continue, Finish, MockModel
        from quanta_reference.journaled import execute_with_tools_journaled
        from quanta_reference.tools import ToolCall, ToolRegistry

        secret_arg = "SUPER_SECRET_ARG_VALUE_987654"
        secret_continue = "SECRET_MODEL_THOUGHT_123456"
        secret_finish = "SECRET_FINAL_ANSWER_654321"
        registry = ToolRegistry()
        registry.enable("echo")

        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "privacy.aegj"
            events = execute_with_tools_journaled(
                MockModel(
                    [
                        Continue(secret_continue),
                        ToolCall("echo", {"text": secret_arg}),
                        Finish(secret_finish),
                    ]
                ),
                "SECRET_INPUT_PROMPT_111222",
                4,
                registry,
                path,
                "run-priv",
            )
            self.assertEqual(events[2].tool.outcome.value, secret_arg)
            raw = path.read_bytes()
            for secret in (
                b"SECRET_INPUT_PROMPT_111222",
                secret_continue.encode("ascii"),
                secret_arg.encode("ascii"),
                secret_finish.encode("ascii"),
            ):
                self.assertNotIn(secret, raw)
            # Only structural metadata appears on disk.
            self.assertIn(b'"tool":"echo"', raw)
            self.assertIn(b'"status":"ok"', raw)


if __name__ == "__main__":
    unittest.main()
