"""Model-independent provider adapter (protocol version 1, Python reference).

Defines a bounded, strict JSON contract (`version: 1`) decoupleable from any
specific LLM vendor:
- Request: `{"version":1,"model":"...","input":"...","history":[...]}`
- Response actions:
  * `{"version":1,"action":"continue","value":"..."}`
  * `{"version":1,"action":"finish","value":"..."}`
  * `{"version":1,"action":"call","call":{"version":1,"name":"...","arguments":{...}}}`
  * `{"version":1,"action":"error","code":"rate_limited|unavailable|invalid_request"}`

Security and honesty notes:
- `ProviderConfig.api_key_env` holds the environment variable *name* only, never
  an inline secret. `HttpModel` resolves it at call time, never caches or logs
  it, and strips error details so `ProviderError` / `ModelError` messages are
  content-free.
- Embedded URL authority credentials (`user:pass@`) and non-HTTP(S) schemes are
  rejected.
- Automated tests use fake `HttpTransport` implementations or a local loopback
  `ThreadingHTTPServer` (`127.0.0.1:0`). No live external API calls are made in
  unit tests; live HTTPS providers require caller-supplied endpoint and
  environment-variable credentials.
- Uses Python standard library only. Not a sandbox or cost/rate-limit ledger.
"""
from __future__ import annotations

import http.client
import json
import os
import re
import socket
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Protocol, Sequence, Union
from urllib.parse import urlsplit

from . import Continue, Event, Finish, ModelError
from .tools import ToolCall, ToolRecord
from .wire import WireError, _integer, _pairs, _reject, parse_tool_call

PROVIDER_PROTOCOL_VERSION = 1
MAX_TIMEOUT_MS = 60_000
MAX_BODY_BYTES = 64 * 1024
MAX_HISTORY_EVENTS = 256
MAX_TEXT_BYTES = 16 * 1024

_MODEL_NAME_RE = re.compile(r"[A-Za-z0-9._:/-]{1,128}")
_ENV_NAME_RE = re.compile(r"[A-Z_][A-Z0-9_]{0,63}")

_PLAIN_EVENT_KINDS = frozenset(
    {"Started", "Continued", "Completed", "Failed", "LimitReached"}
)
_TOOL_ERROR_CODES = {
    "UnknownTool": "unknown_tool",
    "InvalidArguments": "invalid_arguments",
    "Overflow": "overflow",
    "InvalidResult": "invalid_result",
}
_PROVIDER_ERROR_CODES = frozenset(
    {"rate_limited", "unavailable", "invalid_request"}
)

DecodedResponse = Union[Continue, Finish, ToolCall, tuple[str, str]]


class ProviderError(Exception):
    """Content-free provider error; never includes credentials or raw bodies."""

    def __init__(self, code: str) -> None:
        self.code = code
        super().__init__(code)


@dataclass(frozen=True)
class ProviderConfig:
    endpoint_url: str
    model_name: str
    timeout_ms: int = 5000
    max_request_bytes: int = MAX_BODY_BYTES
    max_response_bytes: int = MAX_BODY_BYTES
    max_history_events: int = MAX_HISTORY_EVENTS
    api_key_env: str | None = None

    def validate(self) -> None:
        if type(self.endpoint_url) is not str or not self.endpoint_url:
            raise ProviderError("invalid_config")
        if any(ord(c) <= 0x20 or ord(c) == 0x7F for c in self.endpoint_url):
            raise ProviderError("invalid_config")
        if "://" not in self.endpoint_url:
            raise ProviderError("invalid_config")
        parsed = urlsplit(self.endpoint_url)
        if parsed.scheme not in ("http", "https"):
            raise ProviderError("unsupported_scheme")
        if "@" in parsed.netloc or parsed.username is not None or parsed.password is not None:
            raise ProviderError("invalid_config")
        try:
            _ = parsed.port
        except ValueError:
            raise ProviderError("invalid_config") from None
        if not parsed.hostname:
            raise ProviderError("invalid_config")
        if type(self.model_name) is not str or _MODEL_NAME_RE.fullmatch(self.model_name) is None:
            raise ProviderError("invalid_config")
        if type(self.timeout_ms) is not int or not (1 <= self.timeout_ms <= MAX_TIMEOUT_MS):
            raise ProviderError("invalid_config")
        if type(self.max_request_bytes) is not int or not (1 <= self.max_request_bytes <= MAX_BODY_BYTES):
            raise ProviderError("invalid_config")
        if type(self.max_response_bytes) is not int or not (1 <= self.max_response_bytes <= MAX_BODY_BYTES):
            raise ProviderError("invalid_config")
        if type(self.max_history_events) is not int or not (0 <= self.max_history_events <= MAX_HISTORY_EVENTS):
            raise ProviderError("invalid_config")
        if self.api_key_env is not None:
            if type(self.api_key_env) is not str or _ENV_NAME_RE.fullmatch(self.api_key_env) is None:
                raise ProviderError("invalid_config")


class HttpTransport(Protocol):
    def post_json(
        self,
        url: str,
        headers: dict[str, str],
        body: bytes,
        timeout_ms: int,
        max_response_bytes: int,
    ) -> tuple[int, bytes]: ...


def _encode_event(event: Event) -> dict[str, object]:
    if type(event) is not Event:
        raise ProviderError("invalid_config")
    if type(event.step) is not int or event.step < 0:
        raise ProviderError("invalid_config")
    if event.kind in _PLAIN_EVENT_KINDS:
        if type(event.value) is not str:
            raise ProviderError("invalid_config")
        return {"kind": event.kind, "step": event.step, "value": event.value}
    if event.kind == "ToolResult":
        rec = event.tool
        if type(rec) is not ToolRecord:
            raise ProviderError("invalid_config")
        outcome = rec.outcome
        has_val = outcome.value is not None
        has_err = outcome.error is not None
        if has_val == has_err:
            raise ProviderError("invalid_config")
        if has_err:
            code = _TOOL_ERROR_CODES.get(outcome.error)  # type: ignore[arg-type]
            if code is None:
                raise ProviderError("invalid_config")
            return {
                "kind": "ToolResult",
                "step": event.step,
                "tool": {"name": rec.call.name, "ok": False, "error": code},
            }
        if type(outcome.value) not in (str, int, bool):
            raise ProviderError("invalid_config")
        return {
            "kind": "ToolResult",
            "step": event.step,
            "tool": {"name": rec.call.name, "ok": True, "value": outcome.value},
        }
    raise ProviderError("invalid_config")


def encode_request(
    config: ProviderConfig,
    input_text: str,
    history: Sequence[Event],
) -> bytes:
    """Encode a bounded `version: 1` provider request as canonical compact UTF-8 JSON."""
    config.validate()
    if type(input_text) is not str:
        raise ProviderError("invalid_config")
    if len(history) > config.max_history_events:
        raise ProviderError("request_too_large")
    payload = {
        "version": PROVIDER_PROTOCOL_VERSION,
        "model": config.model_name,
        "input": input_text,
        "history": [_encode_event(ev) for ev in history],
    }
    try:
        raw = json.dumps(payload, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    except (ValueError, TypeError, UnicodeEncodeError):
        raise ProviderError("invalid_config") from None
    if len(raw) > config.max_request_bytes:
        raise ProviderError("request_too_large")
    return raw


def _validate_text(value: object) -> str:
    if type(value) is not str:
        raise ProviderError("invalid_response")
    try:
        encoded = value.encode("utf-8")
    except UnicodeEncodeError:
        raise ProviderError("invalid_response") from None
    if len(encoded) > MAX_TEXT_BYTES:
        raise ProviderError("invalid_response")
    return value


def decode_response(raw: bytes, max_response_bytes: int) -> DecodedResponse:
    """Strictly decode a bounded `version: 1` provider response."""
    if type(max_response_bytes) is not int or not (1 <= max_response_bytes <= MAX_BODY_BYTES):
        raise ProviderError("invalid_config")
    if type(raw) is not bytes:
        raise ProviderError("invalid_response")
    if len(raw) > max_response_bytes:
        raise ProviderError("response_too_large")
    try:
        text = raw.decode("utf-8")
        obj = json.loads(
            text,
            object_pairs_hook=_pairs,
            parse_int=_integer,
            parse_float=_reject,
            parse_constant=_reject,
        )
    except (ValueError, TypeError, RecursionError):
        raise ProviderError("invalid_response") from None

    if type(obj) is not dict:
        raise ProviderError("invalid_response")
    version = obj.get("version")
    action = obj.get("action")
    if type(version) is not int or version != PROVIDER_PROTOCOL_VERSION:
        raise ProviderError("invalid_response")
    if type(action) is not str:
        raise ProviderError("invalid_response")

    keys = set(obj.keys())
    if action == "continue":
        if keys != {"version", "action", "value"}:
            raise ProviderError("invalid_response")
        return Continue(_validate_text(obj["value"]))
    if action == "finish":
        if keys != {"version", "action", "value"}:
            raise ProviderError("invalid_response")
        return Finish(_validate_text(obj["value"]))
    if action == "call":
        if keys != {"version", "action", "call"}:
            raise ProviderError("invalid_response")
        call_obj = obj["call"]
        if type(call_obj) is not dict:
            raise ProviderError("invalid_response")
        try:
            call_bytes = json.dumps(
                call_obj, separators=(",", ":"), ensure_ascii=False
            ).encode("utf-8")
            return parse_tool_call(call_bytes)
        except (WireError, ValueError, TypeError, UnicodeEncodeError):
            raise ProviderError("invalid_response") from None
    if action == "error":
        if keys != {"version", "action", "code"}:
            raise ProviderError("invalid_response")
        code = obj["code"]
        if type(code) is not str or code not in _PROVIDER_ERROR_CODES:
            raise ProviderError("invalid_response")
        return ("error", code)
    raise ProviderError("invalid_response")


class _NoRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):  # type: ignore[override]
        return None


class UrllibHttpTransport:
    """Stdlib HTTP/HTTPS transport with bounded reads, timeouts, and redirects disabled."""

    def __init__(self) -> None:
        self._opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            _NoRedirectHandler(),
        )

    def post_json(
        self,
        url: str,
        headers: dict[str, str],
        body: bytes,
        timeout_ms: int,
        max_response_bytes: int,
    ) -> tuple[int, bytes]:
        if type(url) is not str or "://" not in url:
            raise ProviderError("invalid_config")
        if any(ord(c) <= 0x20 or ord(c) == 0x7F for c in url):
            raise ProviderError("invalid_config")
        parsed = urlsplit(url)
        if parsed.scheme not in ("http", "https"):
            raise ProviderError("unsupported_scheme")
        if "@" in parsed.netloc or parsed.username is not None or parsed.password is not None:
            raise ProviderError("invalid_config")
        if type(timeout_ms) is not int or not (1 <= timeout_ms <= MAX_TIMEOUT_MS):
            raise ProviderError("invalid_config")
        if type(max_response_bytes) is not int or not (1 <= max_response_bytes <= MAX_BODY_BYTES):
            raise ProviderError("invalid_config")

        req = urllib.request.Request(
            url,
            data=body,
            headers=dict(headers),
            method="POST",
        )
        timeout_s = timeout_ms / 1000.0
        try:
            with self._opener.open(req, timeout=timeout_s) as resp:
                status = int(resp.status)
                data = resp.read(max_response_bytes + 1)
                if len(data) > max_response_bytes:
                    raise ProviderError("response_too_large")
                return (status, data)
        except ProviderError:
            raise
        except urllib.error.HTTPError as exc:
            code = int(exc.code)
            try:
                exc.close()
            except Exception:
                pass
            return (code, b"")
        except (TimeoutError, socket.timeout):
            raise ProviderError("timeout") from None
        except urllib.error.URLError as exc:
            if isinstance(exc.reason, (TimeoutError, socket.timeout)):
                raise ProviderError("timeout") from None
            raise ProviderError("transport_error") from None
        except (http.client.HTTPException, OSError):
            raise ProviderError("transport_error") from None


class HttpModel:
    """`Model` implementation delegating decisions to an `HttpTransport`."""

    def __init__(self, config: ProviderConfig, transport: HttpTransport) -> None:
        config.validate()
        self._config = config
        self._transport = transport

    def decide(self, input: str, history: Sequence[Event]) -> Continue | Finish | ToolCall:
        try:
            self._config.validate()
            body = encode_request(self._config, input, history)
            headers = {
                "Content-Type": "application/json",
                "Accept": "application/json",
            }
            if self._config.api_key_env is not None:
                token = os.environ.get(self._config.api_key_env)
                if not token or any(ord(c) < 0x20 or ord(c) == 0x7F for c in token):
                    raise ProviderError("missing_credential")
                headers["Authorization"] = f"Bearer {token}"
            status, resp_body = self._transport.post_json(
                self._config.endpoint_url,
                headers,
                body,
                self._config.timeout_ms,
                self._config.max_response_bytes,
            )
            if type(status) is not int or status != 200:
                if type(status) is int and 100 <= status <= 599:
                    raise ProviderError(f"http_status_{status}")
                raise ProviderError("invalid_response")
            decoded = decode_response(resp_body, self._config.max_response_bytes)
            if isinstance(decoded, tuple):
                raise ModelError(decoded[1])
            return decoded
        except ProviderError as err:
            raise ModelError(err.code) from None
