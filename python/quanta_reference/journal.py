"""Experimental crash-safe framed append-only journal (Python reference).

Matches the Rust `quanta_core::journal` frame format byte-for-byte:
  [magic: 4B "AEGJ"][version: u16 LE = 1][seq: u64 LE][len: u32 LE][json][crc32: u32 LE]
Does not provide encryption, tamper resistance, or power-loss guarantees beyond
POSIX fsync. Never auto-retries or dispatches tools on recovery.
"""
from __future__ import annotations

import json
import os
import struct
import sys
import zlib
from dataclasses import dataclass
from enum import Enum, auto
from pathlib import Path
from typing import Optional

from . import recovery
from .recovery import InvalidJournal, Record, RecordKind, Status, StatusKind

FRAME_MAGIC = b"AEGJ"
FRAME_VERSION = 1
HEADER_STRUCT = struct.Struct("<4sHQI")
TRAILER_STRUCT = struct.Struct("<I")
HEADER_BYTES = HEADER_STRUCT.size  # 18
TRAILER_BYTES = TRAILER_STRUCT.size  # 4
MAX_PAYLOAD_BYTES = 16 * 1024
MAX_FRAMES = 10_000

_KIND_TO_STR = {
    RecordKind.STARTED: "started",
    RecordKind.CONTINUED: "continued",
    RecordKind.TOOL_INTENT: "tool_intent",
    RecordKind.TOOL_OUTCOME: "tool_outcome",
    RecordKind.COMPLETED: "completed",
    RecordKind.FAILED: "failed",
    RecordKind.LIMIT_REACHED: "limit_reached",
}
_STR_TO_KIND = {v: k for k, v in _KIND_TO_STR.items()}
_ERROR_CODES = frozenset({"unknown_tool", "invalid_arguments", "overflow", "invalid_result"})


class JournalError(Exception):
    pass


def crc32_ieee(data: bytes) -> int:
    return zlib.crc32(data) & 0xFFFFFFFF


def _valid_id(s: object) -> bool:
    return (
        type(s) is str
        and 1 <= len(s) <= 64
        and all(c.isascii() and (c.isalnum() or c in "-_") for c in s)
    )


def _valid_tool_name(s: object) -> bool:
    return (
        type(s) is str
        and 1 <= len(s) <= 64
        and "a" <= s[0] <= "z"
        and all(c.isascii() and (c.islower() or c.isdigit() or c == "_") for c in s)
    )


@dataclass(frozen=True)
class JournalPayload:
    run_id: str
    record: Record
    intent_id: Optional[str] = None
    tool: Optional[str] = None
    status: Optional[str] = None  # "ok", "error", "unknown"
    error: Optional[str] = None


@dataclass(frozen=True)
class JournalEntry:
    seq: int
    payload: JournalPayload


@dataclass(frozen=True)
class RecoveryReport:
    run_id: str
    entries: tuple[JournalEntry, ...]
    status: Status
    pending_intent_id: Optional[str]


class LockKind(Enum):
    UNLOCKED = auto()
    LIVE = auto()
    STALE_OR_UNREADABLE = auto()


@dataclass(frozen=True)
class LockStatus:
    kind: LockKind
    pid: Optional[int] = None


def _parse_lock_pid(raw: bytes) -> Optional[int]:
    if len(raw) > 64:
        return None
    try:
        text = raw.decode("ascii").strip()
    except UnicodeDecodeError:
        return None
    if not text or not text.isascii() or not text.isdigit():
        return None
    pid = int(text)
    if not (1 <= pid <= 0xFFFFFFFF):
        return None
    return pid


def inspect_lock(journal_path: Path | str) -> LockStatus:
    """Inspect `<journal_path>.lock` without modifying it.

    On Linux, checks `/proc/<pid>` existence for valid positive u32 PIDs.
    On non-Linux platforms, conservatively treats any valid PID as `LIVE`.
    """
    lock_path = Path(str(journal_path) + ".lock")
    try:
        with lock_path.open("rb") as fh:
            raw = fh.read(65)
    except FileNotFoundError:
        return LockStatus(LockKind.UNLOCKED)
    except OSError as exc:
        raise JournalError(f"failed to read journal lockfile: {exc}") from exc
    pid = _parse_lock_pid(raw)
    if pid is None:
        return LockStatus(LockKind.STALE_OR_UNREADABLE, None)
    if sys.platform.startswith("linux"):
        if Path(f"/proc/{pid}").exists():
            return LockStatus(LockKind.LIVE, pid)
        return LockStatus(LockKind.STALE_OR_UNREADABLE, pid)
    return LockStatus(LockKind.LIVE, pid)


def break_stale_lock(journal_path: Path | str) -> None:
    """Opt-in removal of a stale or unreadable `.lock` file.

    Refuses with `JournalError` when the lock is held by a live process;
    no-op when unlocked. Never alters the journal file itself.
    """
    status = inspect_lock(journal_path)
    if status.kind is LockKind.UNLOCKED:
        return
    if status.kind is LockKind.LIVE:
        raise JournalError("journal lock is held by a live process")
    Path(str(journal_path) + ".lock").unlink(missing_ok=True)


def _validate_payload(p: JournalPayload) -> None:
    if not _valid_id(p.run_id):
        raise JournalError("invalid run_id")
    if type(p.record) is not Record or type(p.record.kind) is not RecordKind:
        raise JournalError("invalid record")
    if type(p.record.value) is not int or not (0 <= p.record.value <= 0xFFFFFFFF):
        raise JournalError("record value out of u32 range")
    if p.record.kind is RecordKind.TOOL_INTENT:
        if not _valid_id(p.intent_id):
            raise JournalError("tool_intent requires valid intent_id")
        if not _valid_tool_name(p.tool):
            raise JournalError("tool_intent requires valid tool")
        if p.status is not None or p.error is not None:
            raise JournalError("tool_intent must not have outcome status")
    elif p.record.kind is RecordKind.TOOL_OUTCOME:
        if not _valid_id(p.intent_id):
            raise JournalError("tool_outcome requires valid intent_id")
        if p.tool is not None:
            raise JournalError("tool_outcome must not have tool")
        if p.status in ("ok", "unknown"):
            if p.error is not None:
                raise JournalError("unexpected error field")
        elif p.status == "error":
            if p.error not in _ERROR_CODES:
                raise JournalError("invalid error code")
        else:
            raise JournalError("invalid outcome status")
    else:
        if any(x is not None for x in (p.intent_id, p.tool, p.status, p.error)):
            raise JournalError("unexpected tool metadata")


def _no_dup_object_pairs(pairs: list[tuple[str, object]]) -> dict[str, object]:
    out: dict[str, object] = {}
    for k, v in pairs:
        if k in out:
            raise JournalError("duplicate json key")
        out[k] = v
    return out


def _reject_float(_: str) -> object:
    raise JournalError("float not allowed in journal payload")


def _reject_const(_: str) -> object:
    raise JournalError("invalid json constant")


def encode_frame(seq: int, payload: JournalPayload) -> bytes:
    if type(seq) is not int or not (0 <= seq <= 0xFFFFFFFFFFFFFFFF):
        raise JournalError("invalid seq")
    _validate_payload(payload)
    obj: dict[str, object] = {
        "run_id": payload.run_id,
        "kind": _KIND_TO_STR[payload.record.kind],
        "value": payload.record.value,
    }
    if payload.intent_id is not None:
        obj["intent_id"] = payload.intent_id
    if payload.tool is not None:
        obj["tool"] = payload.tool
    if payload.status is not None:
        obj["status"] = payload.status
    if payload.error is not None:
        obj["error"] = payload.error
    body = json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    if len(body) > MAX_PAYLOAD_BYTES:
        raise JournalError("payload too large")
    header = HEADER_STRUCT.pack(FRAME_MAGIC, FRAME_VERSION, seq, len(body))
    frame_no_crc = header + body
    return frame_no_crc + TRAILER_STRUCT.pack(crc32_ieee(frame_no_crc))


def decode_frame(data: bytes) -> tuple[JournalEntry, int]:
    if len(data) < HEADER_BYTES + TRAILER_BYTES:
        raise JournalError("truncated frame")
    magic, version, seq, length = HEADER_STRUCT.unpack_from(data, 0)
    if magic != FRAME_MAGIC:
        raise JournalError("bad frame magic")
    if version != FRAME_VERSION:
        raise JournalError(f"unsupported frame version: {version}")
    if length > MAX_PAYLOAD_BYTES:
        raise JournalError("payload length exceeds bound")
    total = HEADER_BYTES + length + TRAILER_BYTES
    if len(data) < total:
        raise JournalError("truncated frame")
    (expected_crc,) = TRAILER_STRUCT.unpack_from(data, HEADER_BYTES + length)
    if crc32_ieee(data[: HEADER_BYTES + length]) != expected_crc:
        raise JournalError("crc32 mismatch")
    try:
        text = data[HEADER_BYTES : HEADER_BYTES + length].decode("utf-8")
        obj = json.loads(
            text,
            object_pairs_hook=_no_dup_object_pairs,
            parse_float=_reject_float,
            parse_constant=_reject_const,
        )
    except JournalError:
        raise
    except Exception as exc:
        raise JournalError("invalid payload json") from exc
    if type(obj) is not dict:
        raise JournalError("payload must be object")
    allowed = {"run_id", "kind", "value", "intent_id", "tool", "status", "error"}
    if not set(obj.keys()).issubset(allowed):
        raise JournalError("unknown payload field")
    run_id = obj.get("run_id")
    kind_s = obj.get("kind")
    val = obj.get("value")
    if type(kind_s) is not str or kind_s not in _STR_TO_KIND:
        raise JournalError("unknown kind")
    if type(val) is not int or not (0 <= val <= 0xFFFFFFFF):
        raise JournalError("invalid value")
    payload = JournalPayload(
        run_id=run_id,  # type: ignore[arg-type]
        record=Record(_STR_TO_KIND[kind_s], val),
        intent_id=obj.get("intent_id"),  # type: ignore[arg-type]
        tool=obj.get("tool"),  # type: ignore[arg-type]
        status=obj.get("status"),  # type: ignore[arg-type]
        error=obj.get("error"),  # type: ignore[arg-type]
    )
    _validate_payload(payload)
    return JournalEntry(seq=seq, payload=payload), total


def _validate_entries(entries: list[JournalEntry]) -> RecoveryReport:
    if not entries:
        raise JournalError("empty journal")
    run_id = entries[0].payload.run_id
    records: list[Record] = []
    pending_intent: Optional[str] = None
    for idx, entry in enumerate(entries):
        if entry.seq != idx:
            raise JournalError("non-contiguous sequence id")
        if entry.payload.run_id != run_id:
            raise JournalError("mismatched run_id")
        if entry.payload.record.kind is RecordKind.TOOL_INTENT:
            pending_intent = entry.payload.intent_id
        elif entry.payload.record.kind is RecordKind.TOOL_OUTCOME:
            if pending_intent != entry.payload.intent_id:
                raise JournalError("intent_id mismatch")
            pending_intent = None
        records.append(entry.payload.record)
    try:
        status = recovery.validate(records)
    except InvalidJournal as exc:
        raise JournalError("invalid transition") from exc
    return RecoveryReport(
        run_id=run_id,
        entries=tuple(entries),
        status=status,
        pending_intent_id=pending_intent,
    )


def recover_journal(path: Path | str) -> RecoveryReport:
    raw = Path(path).read_bytes()
    offset = 0
    entries: list[JournalEntry] = []
    while offset < len(raw):
        if len(entries) >= MAX_FRAMES:
            raise JournalError("too many frames")
        entry, consumed = decode_frame(raw[offset:])
        entries.append(entry)
        offset += consumed
    return _validate_entries(entries)


def _sync_parent_dir(path: Path) -> None:
    parent = path.parent if str(path.parent) else Path(".")
    try:
        dfd = os.open(parent, os.O_RDONLY)
    except OSError:
        return
    try:
        os.fsync(dfd)
    except OSError:
        pass
    finally:
        os.close(dfd)


class JournalWriter:
    def __init__(
        self,
        fd: int,
        lock_path: Path,
        run_id: str,
        records: list[Record],
        status: Status,
        pending_intent: Optional[str],
    ) -> None:
        self._fd = fd
        self._lock_path = lock_path
        self.run_id = run_id
        self._records = records
        self.status = status
        self.pending_intent_id = pending_intent
        self._closed = False
        self._write_failed = False

    @staticmethod
    def _acquire_lock(path: Path) -> Path:
        lock_path = Path(str(path) + ".lock")
        try:
            lfd = os.open(lock_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except FileExistsError as exc:
            raise JournalError("journal lockfile already exists") from exc
        try:
            os.write(lfd, f"{os.getpid()}\n".encode("ascii"))
            os.fsync(lfd)
        finally:
            os.close(lfd)
        return lock_path

    @classmethod
    def create(cls, path: Path | str, run_id: str, max_steps: int) -> "JournalWriter":
        if not _valid_id(run_id):
            raise JournalError("invalid run_id")
        p = Path(path)
        lock_path = cls._acquire_lock(p)
        try:
            fd = os.open(p, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except Exception:
            lock_path.unlink(missing_ok=True)
            raise
        writer = cls(
            fd=fd,
            lock_path=lock_path,
            run_id=run_id,
            records=[],
            status=Status(StatusKind.AWAITING_DECISION, 1),
            pending_intent=None,
        )
        try:
            writer.append_payload(JournalPayload(run_id=run_id, record=Record(RecordKind.STARTED, max_steps)))
            _sync_parent_dir(p)
        except Exception:
            writer.close()
            raise
        return writer

    @classmethod
    def open_existing(cls, path: Path | str) -> "JournalWriter":
        p = Path(path)
        lock_path = cls._acquire_lock(p)
        try:
            report = recover_journal(p)
            fd = os.open(p, os.O_WRONLY | os.O_APPEND)
        except Exception:
            lock_path.unlink(missing_ok=True)
            raise
        return cls(
            fd=fd,
            lock_path=lock_path,
            run_id=report.run_id,
            records=[e.payload.record for e in report.entries],
            status=report.status,
            pending_intent=report.pending_intent_id,
        )

    def append_payload(self, payload: JournalPayload) -> Status:
        if self._closed:
            raise JournalError("journal closed")
        if self._write_failed:
            raise JournalError("reopen journal after failed append")
        if self.status.kind is StatusKind.TERMINAL:
            raise JournalError("cannot append to terminal run")
        if payload.run_id != self.run_id:
            raise JournalError("mismatched run_id")
        if len(self._records) >= MAX_FRAMES:
            raise JournalError("max frames reached")
        _validate_payload(payload)
        if payload.record.kind is RecordKind.TOOL_OUTCOME and self.pending_intent_id != payload.intent_id:
            raise JournalError("intent_id mismatch")
        candidate = self._records + [payload.record]
        try:
            next_status = recovery.validate(candidate)
        except InvalidJournal as exc:
            raise JournalError("invalid transition") from exc
        frame = encode_frame(len(self._records), payload)
        view = memoryview(frame)
        # Only recovery can establish how much reached disk after an I/O error.
        self._write_failed = True
        written = 0
        while written < len(frame):
            count = os.write(self._fd, view[written:])
            if count == 0:
                raise OSError("journal write made no progress")
            written += count
        os.fsync(self._fd)
        if payload.record.kind is RecordKind.TOOL_INTENT:
            self.pending_intent_id = payload.intent_id
        elif payload.record.kind is RecordKind.TOOL_OUTCOME:
            self.pending_intent_id = None
        self._records.append(payload.record)
        self.status = next_status
        self._write_failed = False
        return next_status

    def reconcile_unknown(self, step: int, intent_id: str) -> Status:
        if self.status != Status(StatusKind.INDETERMINATE_TOOL, step):
            raise JournalError("invalid transition")
        return self.append_payload(
            JournalPayload(
                run_id=self.run_id,
                record=Record(RecordKind.TOOL_OUTCOME, step),
                intent_id=intent_id,
                status="unknown",
            )
        )

    def close(self) -> None:
        if not self._closed:
            self._closed = True
            try:
                os.close(self._fd)
            finally:
                self._lock_path.unlink(missing_ok=True)

    def __enter__(self) -> "JournalWriter":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()
