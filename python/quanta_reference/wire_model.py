"""Opt-in wire bridge; not authorization or isolation."""
from dataclasses import dataclass
from . import Continue, Finish, ModelError
from .wire import parse_tool_call, WireError
@dataclass(frozen=True)
class WireCall:
    raw: bytes
class WireModel:
    def __init__(self, source):
        self.source = source
    def decide(self, input, history):
        decision = self.source.decide(input, history)
        if type(decision) is WireCall:
            try:
                return parse_tool_call(decision.raw)
            except WireError:
                raise ModelError("invalid tool call") from None
        if type(decision) in (Continue, Finish):
            return decision
        raise TypeError("invalid wire decision")
