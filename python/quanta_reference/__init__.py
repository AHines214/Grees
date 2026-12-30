"""Independent, synchronous reference for the Quanta core contract."""
from .tools import ToolCall, ToolRecord, ToolRegistry, ToolDispatcher
from collections import deque
from dataclasses import dataclass
from typing import Iterable, Protocol, Sequence, Union
@dataclass(frozen=True)
class Continue:
    value: str
@dataclass(frozen=True)
class Finish:
    value: str
Decision = Union[Continue, Finish, ToolCall]
@dataclass(frozen=True)
class Event:
    kind: str
    step: int
    value: str
    tool: Union[ToolRecord, None] = None
class ModelError(Exception):
    """Expected model failure, equivalent to Rust's Err(String)."""
class Model(Protocol):
    def decide(self, input: str, history: Sequence[Event]) -> Decision: ...
class MockModel:
    """Consume a script once; exhaustion is a model failure."""
    def __init__(self, script: Iterable[Union[Decision, ModelError]]):
        self._script = deque(script)
    def decide(self, input: str, history: Sequence[Event]) -> Decision:
        if not self._script:
            raise ModelError("mock script exhausted")
        item = self._script.popleft()
        if isinstance(item, ModelError):
            raise item
        return item
def execute(model: Model, input: str, max_steps: int) -> list[Event]:
    return execute_with_tools(model, input, max_steps, ToolRegistry())
def execute_with_tools(model: Model, input: str, max_steps: int, registry: ToolDispatcher) -> list[Event]:
    """Return ordered events. Model values are data, never commands."""
    if type(max_steps) is not int or max_steps < 0:
        raise ValueError("max_steps must be a non-negative integer")
    events = [Event("Started", 0, input)]
    for step in range(1, max_steps + 1):
        try:
            decision = model.decide(input, tuple(events))
        except ModelError as error:
            events.append(Event("Failed", step, str(error)))
            return events
        if isinstance(decision, Continue):
            events.append(Event("Continued", step, decision.value))
        elif isinstance(decision, ToolCall):
            events.append(Event("ToolResult", step, "", ToolRecord(decision, registry.dispatch(decision))))
        elif isinstance(decision, Finish):
            events.append(Event("Completed", step, decision.value))
            return events
        else:
            raise TypeError("model returned an invalid decision")
    events.append(Event("LimitReached", max_steps, ""))
    return events
