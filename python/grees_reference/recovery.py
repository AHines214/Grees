"""Experimental order/budget validation only; no persistence, dispatch or resume."""
from dataclasses import dataclass
from enum import Enum, auto
from typing import Sequence

class RecordKind(Enum):
    STARTED = auto()
    CONTINUED = auto()
    TOOL_INTENT = auto()
    TOOL_OUTCOME = auto()
    COMPLETED = auto()
    FAILED = auto()
    LIMIT_REACHED = auto()

@dataclass(frozen=True)
class Record:
    kind: RecordKind
    value: int  # max_steps for STARTED; step for all other kinds

class StatusKind(Enum):
    AWAITING_DECISION = auto()
    INDETERMINATE_TOOL = auto()
    NEEDS_LIMIT_RECORD = auto()
    TERMINAL = auto()

@dataclass(frozen=True)
class Status:
    kind: StatusKind
    step: int | None = None

class InvalidJournal(ValueError):
    pass

def validate(records: Sequence[Record]) -> Status:
    """Validate trusted decoded order/budget; not authorization to resume."""
    if not records:
        raise InvalidJournal()
    for record in records:
        if type(record) is not Record or type(record.kind) is not RecordKind:
            raise InvalidJournal()
        if type(record.value) is not int or not 0 <= record.value <= 0xffffffff:
            raise InvalidJournal()
    if records[0].kind is not RecordKind.STARTED:
        raise InvalidJournal()
    max_steps = records[0].value
    next_step, pending, terminal = 1, None, False
    for record in records[1:]:
        if terminal:
            raise InvalidJournal()
        if pending is not None:
            if record.kind is not RecordKind.TOOL_OUTCOME or record.value != pending:
                raise InvalidJournal()
            pending = None
            next_step += 1
            continue
        if next_step <= max_steps and record.value == next_step:
            if record.kind is RecordKind.CONTINUED:
                next_step += 1
            elif record.kind is RecordKind.TOOL_INTENT:
                pending = record.value
            elif record.kind in (RecordKind.COMPLETED, RecordKind.FAILED):
                terminal = True
            else:
                raise InvalidJournal()
        elif (record.kind is RecordKind.LIMIT_REACHED and
              next_step == max_steps + 1 and record.value == max_steps):
            terminal = True
        else:
            raise InvalidJournal()
    if terminal:
        return Status(StatusKind.TERMINAL)
    if pending is not None:
        return Status(StatusKind.INDETERMINATE_TOOL, pending)
    if next_step > max_steps:
        return Status(StatusKind.NEEDS_LIMIT_RECORD)
    return Status(StatusKind.AWAITING_DECISION, next_step)
