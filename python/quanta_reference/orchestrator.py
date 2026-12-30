"""Bounded concurrent orchestration for the Quanta Python reference.

Matches the Rust `quanta_core::orchestrator` contract using a bounded
`concurrent.futures.ThreadPoolExecutor`.

Important security and runtime boundaries:
- Worker threads share the host process and memory space. Models and
  dispatchers are trusted host code unless the caller supplies an explicitly
  sandboxed `ToolDispatcher`.
- This module is NOT an async runtime, NOT a sandbox, and does NOT provide
  priority/fairness scheduling or distributed execution.
- `run_batch_journaled` persists each non-pre-cancelled task to
  `<journal_dir>/<run_id>.aegj` via `execute_with_tools_journaled`.
  Pre-cancelled tasks skip journal creation and return `RunStatus.CANCELLED`.
"""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
import threading
from typing import Iterable, Optional, Sequence

from . import (
    Decision,
    Event,
    Model,
    ModelError,
    ToolDispatcher,
    ToolRegistry,
    execute_with_tools,
)
from .journal import JournalError
from .journaled import execute_with_tools_journaled

MAX_CONCURRENCY = 64
MAX_TASKS = 1024

_ALLOWED_RUN_ID_CHARS = frozenset(
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_"
)


class OrchestratorError(ValueError):
    """Raised when batch configuration or task specs are invalid."""


class RunStatus(Enum):
    COMPLETED = "completed"
    FAILED = "failed"
    LIMIT_REACHED = "limit_reached"
    CANCELLED = "cancelled"
    CRASHED = "crashed"


@dataclass(frozen=True)
class TaskSpec:
    run_id: str
    input_text: str
    max_steps: int
    model: Model


@dataclass(frozen=True)
class TaskOutcome:
    index: int
    run_id: str
    status: RunStatus
    events: tuple[Event, ...]


@dataclass(frozen=True)
class OrchestratorConfig:
    max_concurrency: int
    cancel: Optional[threading.Event] = None


def _valid_run_id(value: object) -> bool:
    return (
        type(value) is str
        and 1 <= len(value) <= 64
        and all(c in _ALLOWED_RUN_ID_CHARS for c in value)
    )


def _validate_config(config: OrchestratorConfig) -> None:
    if not isinstance(config, OrchestratorConfig):
        raise OrchestratorError("config must be an OrchestratorConfig")
    if type(config.max_concurrency) is not int or not (
        1 <= config.max_concurrency <= MAX_CONCURRENCY
    ):
        raise OrchestratorError(
            f"max_concurrency must be an integer in 1..={MAX_CONCURRENCY}"
        )
    if config.cancel is not None and not isinstance(config.cancel, threading.Event):
        raise OrchestratorError("cancel must be a threading.Event or None")


def _validate_tasks(tasks: tuple[TaskSpec, ...]) -> None:
    if len(tasks) > MAX_TASKS:
        raise OrchestratorError(f"task count exceeds MAX_TASKS ({MAX_TASKS})")
    seen_ids: set[str] = set()
    for index, task in enumerate(tasks):
        if not isinstance(task, TaskSpec):
            raise OrchestratorError(f"task {index} must be a TaskSpec")
        if not _valid_run_id(task.run_id):
            raise OrchestratorError(f"task {index} has invalid run_id")
        if task.run_id in seen_ids:
            raise OrchestratorError(f"duplicate run_id: {task.run_id}")
        seen_ids.add(task.run_id)
        if type(task.input_text) is not str:
            raise OrchestratorError(f"task {index} input_text must be a str")
        if type(task.max_steps) is not int or task.max_steps < 0:
            raise OrchestratorError(
                f"task {index} max_steps must be a non-negative integer"
            )


class _CancellingModel:
    """Thin wrapper that checks the shared cancel event before each decide()."""

    def __init__(self, inner: Model, cancel: Optional[threading.Event]) -> None:
        self._inner = inner
        self._cancel = cancel
        self.cancelled = False

    def decide(self, input: str, history: Sequence[Event]) -> Decision:
        if self._cancel is not None and self._cancel.is_set():
            self.cancelled = True
            raise ModelError("cancelled")
        return self._inner.decide(input, history)


def _classify_events(events: Sequence[Event], cancelled: bool) -> RunStatus:
    if cancelled:
        return RunStatus.CANCELLED
    if not events:
        return RunStatus.CRASHED
    last_kind = events[-1].kind
    if last_kind == "Completed":
        return RunStatus.COMPLETED
    if last_kind == "Failed":
        return RunStatus.FAILED
    if last_kind == "LimitReached":
        return RunStatus.LIMIT_REACHED
    return RunStatus.CRASHED


def _run_one(
    index: int,
    task: TaskSpec,
    dispatcher: ToolDispatcher,
    cancel: Optional[threading.Event],
) -> TaskOutcome:
    if cancel is not None and cancel.is_set():
        return TaskOutcome(
            index=index,
            run_id=task.run_id,
            status=RunStatus.CANCELLED,
            events=(
                Event("Started", 0, task.input_text),
                Event("Failed", 0, "cancelled"),
            ),
        )
    wrapper = _CancellingModel(task.model, cancel)
    try:
        events = execute_with_tools(wrapper, task.input_text, task.max_steps, dispatcher)
    except Exception as exc:
        return TaskOutcome(
            index=index,
            run_id=task.run_id,
            status=RunStatus.CRASHED,
            events=(
                Event("Started", 0, task.input_text),
                Event("Failed", 0, f"crashed: {type(exc).__name__}"),
            ),
        )
    status = _classify_events(events, wrapper.cancelled)
    return TaskOutcome(
        index=index,
        run_id=task.run_id,
        status=status,
        events=tuple(events),
    )


def run_batch(
    tasks: Iterable[TaskSpec],
    dispatcher: Optional[ToolDispatcher] = None,
    config: Optional[OrchestratorConfig] = None,
) -> tuple[TaskOutcome, ...]:
    """Execute a bounded batch of tasks concurrently and return outcomes by submission index."""
    effective_config = config if config is not None else OrchestratorConfig(max_concurrency=1)
    _validate_config(effective_config)

    task_list = tuple(tasks)
    _validate_tasks(task_list)

    if not task_list:
        return ()

    effective_dispatcher: ToolDispatcher = dispatcher if dispatcher is not None else ToolRegistry()
    max_workers = min(effective_config.max_concurrency, len(task_list))

    outcomes: list[TaskOutcome] = []
    with ThreadPoolExecutor(max_workers=max_workers) as executor:
        futures = [
            executor.submit(
                _run_one,
                index,
                task,
                effective_dispatcher,
                effective_config.cancel,
            )
            for index, task in enumerate(task_list)
        ]
        for future in futures:
            outcomes.append(future.result())

    outcomes.sort(key=lambda outcome: outcome.index)
    return tuple(outcomes)


def _validate_journal_dir(journal_dir: Optional[Path | str]) -> Path:
    if not isinstance(journal_dir, (str, Path)):
        raise OrchestratorError("journal_dir must be an existing directory path")
    if isinstance(journal_dir, str) and not journal_dir:
        raise OrchestratorError("journal_dir must not be empty")
    path = Path(journal_dir)
    if not path.exists() or not path.is_dir():
        raise OrchestratorError("journal_dir must be an existing directory")
    return path


def _run_one_journaled(
    index: int,
    task: TaskSpec,
    dispatcher: ToolDispatcher,
    cancel: Optional[threading.Event],
    journal_dir: Path,
) -> TaskOutcome:
    if cancel is not None and cancel.is_set():
        return TaskOutcome(
            index=index,
            run_id=task.run_id,
            status=RunStatus.CANCELLED,
            events=(
                Event("Started", 0, task.input_text),
                Event("Failed", 0, "cancelled"),
            ),
        )
    journal_path = journal_dir / f"{task.run_id}.aegj"
    wrapper = _CancellingModel(task.model, cancel)
    try:
        events = execute_with_tools_journaled(
            wrapper,
            task.input_text,
            task.max_steps,
            dispatcher,
            journal_path,
            task.run_id,
        )
    except FileExistsError:
        return TaskOutcome(
            index=index,
            run_id=task.run_id,
            status=RunStatus.FAILED,
            events=(
                Event("Started", 0, task.input_text),
                Event("Failed", 0, "journal already exists"),
            ),
        )
    except JournalError:
        return TaskOutcome(
            index=index,
            run_id=task.run_id,
            status=RunStatus.FAILED,
            events=(
                Event("Started", 0, task.input_text),
                Event("Failed", 0, "journal error"),
            ),
        )
    except Exception as exc:
        return TaskOutcome(
            index=index,
            run_id=task.run_id,
            status=RunStatus.CRASHED,
            events=(
                Event("Started", 0, task.input_text),
                Event("Failed", 0, f"crashed: {type(exc).__name__}"),
            ),
        )
    status = _classify_events(events, wrapper.cancelled)
    return TaskOutcome(
        index=index,
        run_id=task.run_id,
        status=status,
        events=tuple(events),
    )


def run_batch_journaled(
    tasks: Iterable[TaskSpec],
    dispatcher: Optional[ToolDispatcher] = None,
    config: Optional[OrchestratorConfig] = None,
    journal_dir: Optional[Path | str] = None,
) -> tuple[TaskOutcome, ...]:
    """Execute a bounded batch concurrently, journaling each task to `<journal_dir>/<run_id>.aegj`.

    `run_id` is validated as ASCII `[a-zA-Z0-9_-]{1,64}`, preventing path
    traversal. Pre-cancelled tasks skip creating a `.aegj` file and return
    `RunStatus.CANCELLED`. Journal errors (`FileExistsError` for an existing
    `.aegj` file or `JournalError`) map to `RunStatus.FAILED` with generic
    messages (never leaking arbitrary paths or details), matching Rust.
    Unexpected non-journal exceptions (model/dispatcher crashes) are isolated
    as `RunStatus.CRASHED` without leaking exception text, and `JournalWriter`
    releases its `.lock` file on exit.
    """
    effective_config = config if config is not None else OrchestratorConfig(max_concurrency=1)
    _validate_config(effective_config)
    validated_dir = _validate_journal_dir(journal_dir)

    task_list = tuple(tasks)
    _validate_tasks(task_list)

    if not task_list:
        return ()

    effective_dispatcher: ToolDispatcher = dispatcher if dispatcher is not None else ToolRegistry()
    max_workers = min(effective_config.max_concurrency, len(task_list))

    outcomes: list[TaskOutcome] = []
    with ThreadPoolExecutor(max_workers=max_workers) as executor:
        futures = [
            executor.submit(
                _run_one_journaled,
                index,
                task,
                effective_dispatcher,
                effective_config.cancel,
                validated_dir,
            )
            for index, task in enumerate(task_list)
        ]
        for future in futures:
            outcomes.append(future.result())

    outcomes.sort(key=lambda outcome: outcome.index)
    return tuple(outcomes)
