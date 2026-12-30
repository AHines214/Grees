"""Deterministic in-process mock tools; not a sandbox."""
from dataclasses import dataclass
from types import MappingProxyType
from typing import Mapping, Union, Protocol
Value = Union[str, int, bool]
MIN_I64, MAX_I64 = -(2**63), 2**63 - 1
@dataclass(frozen=True)
class ToolCall:
    name: str
    arguments: Mapping[str, Value]
    def __post_init__(self):
        if type(self.name) is not str:
            raise TypeError("tool name must be a string")
        self.name.encode("utf-8")
        args = dict(self.arguments)
        for key, value in args.items():
            if type(key) is not str or type(value) not in (str, int, bool):
                raise TypeError("invalid tool argument type")
            key.encode("utf-8")
            if type(value) is str:
                value.encode("utf-8")
            if type(value) is int and not MIN_I64 <= value <= MAX_I64:
                raise ValueError("integer outside i64")
        object.__setattr__(self, "arguments", MappingProxyType(args))
@dataclass(frozen=True)
class ToolOutcome:
    value: Union[Value, None] = None
    error: Union[str, None] = None
@dataclass(frozen=True)
class ToolRecord:
    call: ToolCall
    outcome: ToolOutcome
class ToolRegistry:
    """Only explicitly enabled built-in mock tools can run."""
    def __init__(self):
        self._enabled = set()
    def enable(self, name: str):
        if name not in ("echo", "add"):
            raise ValueError("UnknownTool")
        self._enabled.add(name)
    def dispatch(self, call: ToolCall) -> ToolOutcome:
        if call.name not in self._enabled:
            return ToolOutcome(error="UnknownTool")
        args = call.arguments
        if call.name == "echo":
            if set(args) != {"text"} or type(args["text"]) is not str:
                return ToolOutcome(error="InvalidArguments")
            if len(args["text"].encode("utf-8")) > 4096:
                return ToolOutcome(error="InvalidArguments")
            return ToolOutcome(value=args["text"])
        if call.name == "add":
            if set(args) != {"a", "b"} or type(args["a"]) is not int or type(args["b"]) is not int:
                return ToolOutcome(error="InvalidArguments")
            result = args["a"] + args["b"]
            if not MIN_I64 <= result <= MAX_I64:
                return ToolOutcome(error="Overflow")
            return ToolOutcome(value=result)
        return ToolOutcome(error="UnknownTool")

class ToolDispatcher(Protocol):
    """Trusted host code; this protocol does not provide isolation."""
    def dispatch(self, call: ToolCall) -> ToolOutcome: ...

@dataclass(frozen=True)
class Field:
    """In-memory, required scalar field; not a wire schema."""
    kind: str
    max_bytes: Union[int, None] = None
def _valid_name(name):
    return (type(name) is str and 1 <= len(name) <= 64 and "a" <= name[0] <= "z"
            and all("a" <= c <= "z" or "0" <= c <= "9" or c == "_" for c in name[1:]))
class RegisteredTools:
    """Explicit trusted handlers behind in-memory input and result schemas. Not isolation."""
    def __init__(self):
        self._entries = {}
    def register(self, name, schema, result_field, handler):
        if not _valid_name(name):
            raise ValueError("InvalidName")
        if name in self._entries:
            raise ValueError("Duplicate")
        schema = dict(schema)
        def valid_field(field):
            if type(field) is not Field:
                return False
            if field.kind == "text":
                return type(field.max_bytes) is int and 0 <= field.max_bytes <= 4096
            return field.kind in ("integer", "boolean") and field.max_bytes is None
        if len(schema) > 32 or not valid_field(result_field) or not callable(handler) or any(not _valid_name(k) or not valid_field(v) for k, v in schema.items()):
            raise ValueError("InvalidSchema")
        self._entries[name] = (MappingProxyType(schema), result_field, handler)
    def dispatch(self, call: ToolCall) -> ToolOutcome:
        if call.name not in self._entries:
            return ToolOutcome(error="UnknownTool")
        schema, result_field, handler = self._entries[call.name]
        if set(call.arguments) != set(schema):
            return ToolOutcome(error="InvalidArguments")
        for key, field in schema.items():
            value = call.arguments[key]
            if field.kind == "text":
                valid = type(value) is str and len(value.encode("utf-8")) <= field.max_bytes
            elif field.kind == "integer":
                valid = type(value) is int
            else:
                valid = type(value) is bool
            if not valid:
                return ToolOutcome(error="InvalidArguments")
        return _checked_outcome(handler(call), result_field)
def _checked_outcome(result, field):
    """Validate returned scalar shape; handler side effects already happened."""
    invalid = ToolOutcome(error="InvalidResult")
    if type(result) is not ToolOutcome or (result.value is None) == (result.error is None):
        return invalid
    if result.error is not None:
        return result if type(result.error) is str and result.error in ("UnknownTool", "InvalidArguments", "Overflow", "InvalidResult") else invalid
    value = result.value
    if type(value) is bool:
        return result if field.kind == "boolean" else invalid
    if type(value) is int:
        return result if field.kind == "integer" and MIN_I64 <= value <= MAX_I64 else invalid
    if field.kind == "text" and type(value) is str and len(value) <= field.max_bytes:
        try:
            if len(value.encode("utf-8")) <= field.max_bytes:
                return result
        except UnicodeEncodeError:
            pass
    return invalid
