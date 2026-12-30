"""Journaled execution reference mirroring Rust's crash-safe execution contract.

Wraps the core synchronous execution loop with a single-writer framed journal
(`JournalWriter`). Each step's lifecycle record is fsynced before proceeding:
- `Started(max_steps)` is fsynced before any `model.decide()` call.
- On `ToolCall`, the tool name and deterministic `intent_id`
  (`f"{run_id}-step-{step}"`) are validated before dispatch (invalid tool names
  and overlong `intent_id`s exceeding 64 ASCII characters are rejected with
  `JournalError` before `registry.dispatch(call)` is called), and `ToolIntent`
  is fsynced BEFORE `registry.dispatch(call)` is invoked.
- After `registry.dispatch(call)` returns, `ToolOutcome` is fsynced with the
  matching `intent_id` and mapped outcome status (`ok` or `error` with code
  `unknown_tool`, `invalid_arguments`, `overflow`, or `invalid_result`).
- `Continued`, `Completed`, `Failed`, and `LimitReached` are persisted in the
  same order as `execute_with_tools()`.

This module does NOT provide sandboxing, isolation, encryption, or automatic
retry/resume. `JournalWriter` is always closed via context manager so its
`.lock` file is released on normal return or exception. If a tool dispatcher
raises unexpectedly or the process crashes during dispatch, the journal retains
the fsynced `ToolIntent` and recovers as `INDETERMINATE_TOOL` at that step.
`JournalWriter.create` raises `FileExistsError` if the journal file already
exists and `JournalError` if the lockfile exists or `run_id` is invalid.
"""
from __future__ import annotations

from pathlib import Path
from typing import Optional

from . import Continue, Event, Finish, Model, ModelError
from .journal import (
    JournalError,
    JournalPayload,
    JournalWriter,
    _valid_tool_name,
)
from .recovery import Record, RecordKind
from .tools import ToolCall, ToolDispatcher, ToolOutcome, ToolRecord, ToolRegistry

MAX_STEPS_U32 = 0xFFFFFFFF

_TOOL_ERROR_CODES = {
    "UnknownTool": "unknown_tool",
    "InvalidArguments": "invalid_arguments",
    "Overflow": "overflow",
    "InvalidResult": "invalid_result",
}


def _outcome_to_journal_fields(outcome: ToolOutcome) -> tuple[str, Optional[str]]:
    if type(outcome) is not ToolOutcome:
        raise JournalError("invalid tool outcome")
    has_value = outcome.value is not None
    has_error = outcome.error is not None
    if has_value == has_error:
        raise JournalError("tool outcome must contain exactly one of value or error")
    if has_error:
        code = _TOOL_ERROR_CODES.get(outcome.error)  # type: ignore[arg-type]
        if code is None:
            raise JournalError(f"unknown tool error code: {outcome.error}")
        return ("error", code)
    return ("ok", None)


def execute_journaled(
    model: Model,
    input_text: str,
    max_steps: int,
    journal_path: Path | str,
    run_id: str,
) -> tuple[Event, ...]:
    """Execute with default empty `ToolRegistry` and write a crash-safe journal."""
    return execute_with_tools_journaled(
        model,
        input_text,
        max_steps,
        ToolRegistry(),
        journal_path,
        run_id,
    )


def execute_with_tools_journaled(
    model: Model,
    input_text: str,
    max_steps: int,
    registry: ToolDispatcher,
    journal_path: Path | str,
    run_id: str,
) -> tuple[Event, ...]:
    """Execute a bounded run while fsyncing lifecycle and tool intent/outcome frames."""
    if type(max_steps) is not int or not (0 <= max_steps <= MAX_STEPS_U32):
        raise JournalError("max_steps must be an integer in 0..=0xffffffff")

    events = [Event("Started", 0, input_text)]
    with JournalWriter.create(journal_path, run_id, max_steps) as writer:
        for step in range(1, max_steps + 1):
            try:
                decision = model.decide(input_text, tuple(events))
            except ModelError as error:
                writer.append_payload(
                    JournalPayload(
                        run_id=run_id,
                        record=Record(RecordKind.FAILED, step),
                    )
                )
                events.append(Event("Failed", step, str(error)))
                return tuple(events)

            if isinstance(decision, Continue):
                writer.append_payload(
                    JournalPayload(
                        run_id=run_id,
                        record=Record(RecordKind.CONTINUED, step),
                    )
                )
                events.append(Event("Continued", step, decision.value))
            elif isinstance(decision, ToolCall):
                if not _valid_tool_name(decision.name):
                    raise JournalError("invalid tool name")
                intent_id = f"{run_id}-step-{step}"
                writer.append_payload(
                    JournalPayload(
                        run_id=run_id,
                        record=Record(RecordKind.TOOL_INTENT, step),
                        intent_id=intent_id,
                        tool=decision.name,
                    )
                )
                outcome = registry.dispatch(decision)
                status, error_code = _outcome_to_journal_fields(outcome)
                writer.append_payload(
                    JournalPayload(
                        run_id=run_id,
                        record=Record(RecordKind.TOOL_OUTCOME, step),
                        intent_id=intent_id,
                        status=status,
                        error=error_code,
                    )
                )
                events.append(
                    Event("ToolResult", step, "", ToolRecord(decision, outcome))
                )
            elif isinstance(decision, Finish):
                writer.append_payload(
                    JournalPayload(
                        run_id=run_id,
                        record=Record(RecordKind.COMPLETED, step),
                    )
                )
                events.append(Event("Completed", step, decision.value))
                return tuple(events)
            else:
                raise TypeError("model returned an invalid decision")

        writer.append_payload(
            JournalPayload(
                run_id=run_id,
                record=Record(RecordKind.LIMIT_REACHED, max_steps),
            )
        )
        events.append(Event("LimitReached", max_steps, ""))
        return tuple(events)
