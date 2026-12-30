"""Experimental bounded tool-call decoding; not authorization or isolation."""
import json
import re
from .tools import ToolCall
MAX_WIRE_BYTES = 16_384
class WireError(ValueError):
    pass
def _reject(_token):
    raise ValueError("invalid token")
def _integer(token):
    if token == "-0" or len(token.lstrip("-")) > 19:
        raise ValueError("integer range")
    n = int(token)
    if not -(2**63) <= n <= 2**63 - 1:
        raise ValueError("integer range")
    return n
def _pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate key")
        result[key] = value
    return result
def _name(value):
    return type(value) is str and re.fullmatch(r"[a-z][a-z0-9_]{0,63}", value) is not None
def parse_tool_call(raw: bytes) -> ToolCall:
    """Parse one complete document; failures do not expose its contents."""
    try:
        if type(raw) is not bytes or len(raw) > MAX_WIRE_BYTES:
            raise ValueError("input")
        obj = json.loads(raw.decode("utf-8"), object_pairs_hook=_pairs,
                         parse_int=_integer, parse_float=_reject, parse_constant=_reject)
        if type(obj) is not dict or set(obj) != {"version", "name", "arguments"}:
            raise ValueError("envelope")
        if type(obj["version"]) is not int or obj["version"] != 1 or not _name(obj["name"]):
            raise ValueError("envelope")
        args = obj["arguments"]
        if type(args) is not dict or len(args) > 32:
            raise ValueError("arguments")
        for key, value in args.items():
            if not _name(key) or type(value) not in (str, int, bool):
                raise ValueError("argument")
            if type(value) is str and len(value.encode("utf-8")) > 4096:
                raise ValueError("text length")
        return ToolCall(obj["name"], args)
    except (ValueError, TypeError, RecursionError):
        raise WireError("invalid tool call") from None
