import http.server
import json
import os
import threading
import time
import unittest
from unittest import mock

from quanta_reference import Continue, Event, Finish, ModelError, execute_with_tools
from quanta_reference.provider import (
    MAX_BODY_BYTES,
    MAX_HISTORY_EVENTS,
    MAX_TEXT_BYTES,
    MAX_TIMEOUT_MS,
    PROVIDER_PROTOCOL_VERSION,
    HttpModel,
    ProviderConfig,
    ProviderError,
    UrllibHttpTransport,
    decode_response,
    encode_request,
)
from quanta_reference.tools import ToolCall, ToolOutcome, ToolRecord, ToolRegistry


class FakeTransport:
    def __init__(self, responses):
        self._responses = list(responses)
        self.requests = []

    def post_json(self, url, headers, body, timeout_ms, max_response_bytes):
        self.requests.append((url, dict(headers), body, timeout_ms, max_response_bytes))
        item = self._responses.pop(0)
        if isinstance(item, Exception):
            raise item
        return item


class _LoopbackHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):  # noqa: A002
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        req = json.loads(raw.decode("utf-8"))
        if self.path == "/agent":
            step = len(req["history"])
            if step == 1:
                body = json.dumps({"version": 1, "action": "continue", "value": "thinking"}).encode()
            elif step == 2:
                body = json.dumps(
                    {
                        "version": 1,
                        "action": "call",
                        "call": {"version": 1, "name": "add", "arguments": {"a": 20, "b": 22}},
                    }
                ).encode()
            else:
                last_val = req["history"][-1]["tool"]["value"]
                body = json.dumps({"version": 1, "action": "finish", "value": f"sum={last_val}"}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/oversized":
            body = b"x" * 2048
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/unavailable":
            body = b"SECRET_BACKEND_STACKTRACE"
            self.send_response(503)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "http://127.0.0.1:1/evil")
            self.end_headers()
        elif self.path == "/slow":
            time.sleep(0.4)
            body = json.dumps({"version": 1, "action": "finish", "value": "late"}).encode()
            try:
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass
        else:
            self.send_response(404)
            self.end_headers()


class ProviderTests(unittest.TestCase):
    def test_config_validation(self) -> None:
        ProviderConfig("http://127.0.0.1:8080/v1", "test-model:v1").validate()
        ProviderConfig("https://api.example.com/v1", "gpt_4.1-mini", api_key_env="QUANTA_API_KEY").validate()

        bad_scheme = [
            "ftp://example.com/v1",
            "file:///etc/passwd",
            "ws://example.com/v1",
        ]
        for url in bad_scheme:
            with self.subTest(url=url):
                with self.assertRaises(ProviderError) as ctx:
                    ProviderConfig(url, "m").validate()
                self.assertEqual(ctx.exception.code, "unsupported_scheme")

        bad_configs = [
            ProviderConfig("", "m"),
            ProviderConfig("not-a-url", "m"),
            ProviderConfig("http://user:pass@127.0.0.1/v1", "m"),
            ProviderConfig("https://token@example.com/v1", "m"),
            ProviderConfig("http://127.0.0.1/v1\r\nInjected: 1", "m"),
            ProviderConfig("http://127.0.0.1/v1", "has space"),
            ProviderConfig("http://127.0.0.1/v1", ""),
            ProviderConfig("http://127.0.0.1/v1", "a" * 129),
            ProviderConfig("http://127.0.0.1/v1", "m", timeout_ms=0),
            ProviderConfig("http://127.0.0.1/v1", "m", timeout_ms=True),
            ProviderConfig("http://127.0.0.1/v1", "m", timeout_ms=MAX_TIMEOUT_MS + 1),
            ProviderConfig("http://127.0.0.1/v1", "m", max_request_bytes=0),
            ProviderConfig("http://127.0.0.1/v1", "m", max_request_bytes=MAX_BODY_BYTES + 1),
            ProviderConfig("http://127.0.0.1/v1", "m", max_response_bytes=0),
            ProviderConfig("http://127.0.0.1/v1", "m", max_response_bytes=MAX_BODY_BYTES + 1),
            ProviderConfig("http://127.0.0.1/v1", "m", max_history_events=-1),
            ProviderConfig("http://127.0.0.1/v1", "m", max_history_events=MAX_HISTORY_EVENTS + 1),
            ProviderConfig("http://127.0.0.1/v1", "m", api_key_env="lowercase"),
            ProviderConfig("http://127.0.0.1/v1", "m", api_key_env="sk-live-secret"),
            ProviderConfig("http://127.0.0.1/v1", "m", api_key_env="1BAD"),
            ProviderConfig("http://127.0.0.1/v1", "m", api_key_env="A" * 65),
        ]
        for cfg in bad_configs:
            with self.subTest(cfg=cfg):
                with self.assertRaises(ProviderError) as ctx:
                    cfg.validate()
                self.assertEqual(ctx.exception.code, "invalid_config")

    def test_encode_request_and_bounds(self) -> None:
        cfg = ProviderConfig("http://127.0.0.1/v1", "m-1")
        history = [
            Event("Started", 0, "task"),
            Event("Continued", 1, "step1"),
            Event(
                "ToolResult",
                2,
                "",
                ToolRecord(ToolCall("add", {"a": 1, "b": 2}), ToolOutcome(value=3)),
            ),
            Event(
                "ToolResult",
                3,
                "",
                ToolRecord(ToolCall("add", {"a": 1, "b": 2}), ToolOutcome(error="Overflow")),
            ),
        ]
        raw = encode_request(cfg, "task", history)
        self.assertEqual(
            json.loads(raw.decode("utf-8")),
            {
                "version": PROVIDER_PROTOCOL_VERSION,
                "model": "m-1",
                "input": "task",
                "history": [
                    {"kind": "Started", "step": 0, "value": "task"},
                    {"kind": "Continued", "step": 1, "value": "step1"},
                    {"kind": "ToolResult", "step": 2, "tool": {"name": "add", "ok": True, "value": 3}},
                    {"kind": "ToolResult", "step": 3, "tool": {"name": "add", "ok": False, "error": "overflow"}},
                ],
            },
        )
        # Compact canonical JSON (no spaces after separators).
        self.assertNotIn(b": ", raw)
        self.assertNotIn(b", ", raw)

        # History length bound.
        tiny_hist = ProviderConfig("http://127.0.0.1/v1", "m-1", max_history_events=1)
        with self.assertRaises(ProviderError) as ctx:
            encode_request(tiny_hist, "task", history)
        self.assertEqual(ctx.exception.code, "request_too_large")

        # Body byte bound.
        tiny_body = ProviderConfig("http://127.0.0.1/v1", "m-1", max_request_bytes=16)
        with self.assertRaises(ProviderError) as ctx:
            encode_request(tiny_body, "task", [])
        self.assertEqual(ctx.exception.code, "request_too_large")

    def test_decode_response_valid_and_adversarial(self) -> None:
        self.assertEqual(
            decode_response(b'{"version":1,"action":"continue","value":"hi"}', MAX_BODY_BYTES),
            Continue("hi"),
        )
        self.assertEqual(
            decode_response(b'{"version":1,"action":"finish","value":"done"}', MAX_BODY_BYTES),
            Finish("done"),
        )
        self.assertEqual(
            decode_response(
                b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":1,"b":2}}}',
                MAX_BODY_BYTES,
            ),
            ToolCall("add", {"a": 1, "b": 2}),
        )
        for code in ("rate_limited", "unavailable", "invalid_request"):
            self.assertEqual(
                decode_response(
                    f'{{"version":1,"action":"error","code":"{code}"}}'.encode("ascii"),
                    MAX_BODY_BYTES,
                ),
                ("error", code),
            )

        with self.assertRaises(ProviderError) as ctx:
            decode_response(b'{"version":1,"action":"continue","value":"hi"}', 10)
        self.assertEqual(ctx.exception.code, "response_too_large")

        adversarial = [
            b'{"version":2,"action":"finish","value":"x"}',
            b'{"version":true,"action":"finish","value":"x"}',
            b'{"version":1,"action":"finish","value":"x","extra":1}',
            b'{"version":1,"version":1,"action":"finish","value":"x"}',
            b'{"version":1,"action":"unknown","value":"x"}',
            b'{"version":1,"action":"error","code":"secret_dump"}',
            b'{"version":1,"action":"continue","value":123}',
            b'{"version":1,"action":"continue","value":"' + b"a" * (MAX_TEXT_BYTES + 1) + b'"}',
            b'{"version":1,"action":"continue","value":"\\ud800"}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":1.5}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":1e2}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":-0}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":NaN}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":Infinity}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":null}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":[1]}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":{"k":1}}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":1,"a":2}}}',
            b'{"version":1,"action":"call","call":{"version":1,"name":"BadName","arguments":{}}}',
            b'{"version":1,"action":"finish","value":"ok"} trailing',
            b"\xff\xfe",
            b"[]",
        ]
        for raw in adversarial:
            with self.subTest(raw=raw[:60]):
                with self.assertRaises(ProviderError) as ctx:
                    decode_response(raw, MAX_BODY_BYTES)
                self.assertEqual(ctx.exception.code, "invalid_response")

    def test_http_model_bearer_auth_and_content_free_errors(self) -> None:
        secret = "SUPER_SECRET_TOKEN_XYZ_999"
        env_name = "QUANTA_TEST_PROVIDER_KEY"
        cfg = ProviderConfig("https://example.invalid/v1", "mock-1", api_key_env=env_name)
        registry = ToolRegistry()
        registry.enable("add")

        # Missing env var fails closed.
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop(env_name, None)
            transport = FakeTransport([])
            model = HttpModel(cfg, transport)
            events = execute_with_tools(model, "task", 2, registry)
            self.assertEqual(events[-1].kind, "Failed")
            self.assertEqual(events[-1].value, "missing_credential")
            self.assertEqual(transport.requests, [])

        # Bearer injected at call time; full run succeeds.
        with mock.patch.dict(os.environ, {env_name: secret}, clear=False):
            transport = FakeTransport(
                [
                    (200, b'{"version":1,"action":"continue","value":"c"}'),
                    (200, b'{"version":1,"action":"call","call":{"version":1,"name":"add","arguments":{"a":2,"b":5}}}'),
                    (200, b'{"version":1,"action":"finish","value":"ok"}'),
                ]
            )
            model = HttpModel(cfg, transport)
            events = execute_with_tools(model, "task", 4, registry)
            self.assertEqual([e.kind for e in events], ["Started", "Continued", "ToolResult", "Completed"])
            self.assertEqual(events[2].tool.outcome.value, 7)
            for req in transport.requests:
                self.assertEqual(req[1]["Authorization"], f"Bearer {secret}")

        # HTTP 429 / 500 never leak token or body.
        for status in (429, 500):
            with mock.patch.dict(os.environ, {env_name: secret}, clear=False):
                transport = FakeTransport([(status, f"echo {secret}".encode())])
                model = HttpModel(cfg, transport)
                events = execute_with_tools(model, "task", 1, registry)
                self.assertEqual(events[-1].kind, "Failed")
                self.assertEqual(events[-1].value, f"http_status_{status}")
                self.assertNotIn(secret, events[-1].value)

        # Provider error action maps to safe fixed code string.
        with mock.patch.dict(os.environ, {env_name: secret}, clear=False):
            transport = FakeTransport([(200, b'{"version":1,"action":"error","code":"rate_limited"}')])
            model = HttpModel(cfg, transport)
            with self.assertRaises(ModelError) as ctx:
                model.decide("task", [])
            self.assertEqual(str(ctx.exception), "rate_limited")

    def test_loopback_urllib_transport_end_to_end(self) -> None:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _LoopbackHandler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            transport = UrllibHttpTransport()
            registry = ToolRegistry()
            registry.enable("add")

            # Full Continue -> Call(add) -> Finish run.
            cfg = ProviderConfig(f"http://127.0.0.1:{port}/agent", "loop-model", timeout_ms=2000)
            events = execute_with_tools(HttpModel(cfg, transport), "compute", 5, registry)
            self.assertEqual(
                [e.kind for e in events],
                ["Started", "Continued", "ToolResult", "Completed"],
            )
            self.assertEqual(events[2].tool.outcome.value, 42)
            self.assertEqual(events[3].value, "sum=42")

            # Oversized response -> response_too_large.
            over_cfg = ProviderConfig(
                f"http://127.0.0.1:{port}/oversized",
                "loop-model",
                timeout_ms=2000,
                max_response_bytes=512,
            )
            over_events = execute_with_tools(HttpModel(over_cfg, transport), "x", 1, registry)
            self.assertEqual(over_events[-1].kind, "Failed")
            self.assertEqual(over_events[-1].value, "response_too_large")

            # HTTP 503 -> http_status_503 (body not leaked).
            unavail_cfg = ProviderConfig(f"http://127.0.0.1:{port}/unavailable", "loop-model")
            unavail_events = execute_with_tools(HttpModel(unavail_cfg, transport), "x", 1, registry)
            self.assertEqual(unavail_events[-1].value, "http_status_503")

            # Redirect disabled -> http_status_302 (does not follow Location).
            redir_cfg = ProviderConfig(f"http://127.0.0.1:{port}/redirect", "loop-model")
            redir_events = execute_with_tools(HttpModel(redir_cfg, transport), "x", 1, registry)
            self.assertEqual(redir_events[-1].value, "http_status_302")

            # Timeout -> timeout.
            slow_cfg = ProviderConfig(f"http://127.0.0.1:{port}/slow", "loop-model", timeout_ms=50)
            slow_events = execute_with_tools(HttpModel(slow_cfg, transport), "x", 1, registry)
            self.assertEqual(slow_events[-1].value, "timeout")

            # Unsupported scheme rejected directly by transport.
            with self.assertRaises(ProviderError) as ctx:
                transport.post_json("file:///etc/passwd", {}, b"{}", 1000, 1024)
            self.assertEqual(ctx.exception.code, "unsupported_scheme")
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)


if __name__ == "__main__":
    unittest.main()
