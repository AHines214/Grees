#!/usr/bin/env python3
"""Cross-language journal compatibility & corruption-rejection check."""
import subprocess
import sys
import tempfile
from pathlib import Path

from quanta_reference.journal import (
    JournalError,
    JournalPayload,
    JournalWriter,
    break_stale_lock,
    recover_journal,
)
from quanta_reference.recovery import Record, RecordKind, Status, StatusKind


def main() -> None:
    if len(sys.argv) != 2:
        raise SystemExit("usage: diff_journal.py <journal_probe_bin>")
    probe = sys.argv[1]
    with tempfile.TemporaryDirectory() as td:
        rs_path = Path(td) / "from_rust.aegj"
        subprocess.run([probe, "write", str(rs_path)], check=True)
        py_report = recover_journal(rs_path)
        assert py_report.run_id == "parity-run"
        assert len(py_report.entries) == 5
        assert py_report.status == Status(StatusKind.INDETERMINATE_TOOL, 3)
        assert py_report.pending_intent_id == "i3"

        # Python appends explicit UNKNOWN reconciliation, Rust reads it back.
        with JournalWriter.open_existing(rs_path) as w:
            w.reconcile_unknown(3, "i3")
            w.append_payload(
                JournalPayload("parity-run", Record(RecordKind.LIMIT_REACHED, 3))
            )
        rs_out = subprocess.check_output([probe, "read", str(rs_path)], text=True).strip()
        assert rs_out == "OK parity-run 7 TERMINAL -", rs_out

        # Corrupt and truncate checks must be rejected by both implementations.
        raw = rs_path.read_bytes()
        for label, mutated in [
            ("truncated", raw[:-5]),
            ("bitflip", raw[:10] + bytes([raw[10] ^ 0x40]) + raw[11:]),
            ("bad_magic", b"NOPE" + raw[4:]),
            ("bad_ver", raw[:4] + b"\x02\x00" + raw[6:]),
        ]:
            bad = Path(td) / f"{label}.aegj"
            bad.write_bytes(mutated)
            try:
                recover_journal(bad)
            except JournalError:
                pass
            else:
                raise SystemExit(f"python accepted {label}")
            rs_bad = subprocess.check_output([probe, "read", str(bad)], text=True).strip()
            assert rs_bad == "ERR", f"rust accepted {label}: {rs_bad}"

        if sys.platform.startswith("linux"):
            # A process exit after a synced intent must preserve uncertainty and fencing.
            exit_path = Path(td) / "abrupt_exit.aegj"
            writer = subprocess.run([probe, "write-and-exit", str(exit_path)], timeout=10)
            assert writer.returncode == 23, writer.returncode
            report = recover_journal(exit_path)
            assert report == py_report
            lock_path = exit_path.with_suffix(".aegj.lock")
            assert lock_path.exists()
            try:
                with JournalWriter.open_existing(exit_path):
                    raise AssertionError("journal reopened before explicit lock recovery")
            except JournalError:
                assert lock_path.exists()

            break_stale_lock(exit_path)
            with JournalWriter.open_existing(exit_path) as writer:
                writer.reconcile_unknown(3, "i3")
                writer.append_payload(
                    JournalPayload("parity-run", Record(RecordKind.LIMIT_REACHED, 3))
                )
            output = subprocess.check_output([probe, "read", str(exit_path)], text=True)
            assert output.strip() == "OK parity-run 7 TERMINAL -", output
            print("Journal abrupt writer exit and explicit recovery check passed")

    print("Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)")


if __name__ == "__main__":
    main()
