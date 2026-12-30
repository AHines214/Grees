"""Integration tests for `quanta_agent_sdk` (`ctypes` wrapper over `libquanta_ffi.so`).

Skips cleanly if `libquanta_ffi.so` has not been built yet.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import unittest

from quanta_reference.tools import MAX_I64
from quanta_reference.wire import WireError, parse_tool_call as py_parse_tool_call
from quanta_agent_sdk import (
    EXPECTED_ABI_VERSION,
    STATUS_INVALID_INPUT,
    QuantaCore,
    QuantaFfiError,
    find_default_library,
)


def _locate_lib() -> Path | None:
    try:
        return find_default_library()
    except FileNotFoundError:
        return None


class QuantaSdkFfiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        lib_path = _locate_lib()
        if lib_path is None:
            raise unittest.SkipTest("libquanta_ffi.so not built yet")
        cls.lib_path = lib_path
        cls.core = QuantaCore(lib_path)

    def test_abi_version_matches(self) -> None:
        self.assertEqual(self.core.abi_version, EXPECTED_ABI_VERSION)
        self.assertEqual(self.core.abi_version, 1)

    def test_parse_tool_call_valid_and_adversarial_parity(self) -> None:
        valid_cases = [
            b'{"version":1,"name":"echo","arguments":{"text":"hello"}}',
            b'{"version":1,"name":"add","arguments":{"a":-10,"b":42}}',
            b'{"version":1,"name":"flag_op","arguments":{"ok":true,"msg":"caf\\u00e9"}}',
        ]
        for raw in valid_cases:
            with self.subTest(raw=raw):
                py_call = py_parse_tool_call(raw)
                rs_call = self.core.parse_tool_call(raw)
                self.assertEqual(rs_call["version"], 1)
                self.assertEqual(rs_call["name"], py_call.name)
                self.assertEqual(rs_call["arguments"], dict(py_call.arguments))

        invalid_cases = [
            b"",
            b"{",
            b'{"version":2,"name":"echo","arguments":{}}',
            b'{"version":1,"version":1,"name":"echo","arguments":{}}',
            b'{"version":1,"name":"add","arguments":{"a":1.5}}',
            b'{"version":1,"name":"add","arguments":{"a":-0}}',
            b'{"version":1,"name":"Bad","arguments":{}}',
            b'{"version":1,"name":"echo","arguments":{"x":null}}',
            b'{"version":1,"name":"echo","arguments":{"t":"\\ud800"}}',
            b'{"version":1,"name":"echo","arguments":{}} trailing',
            f'{{"version":1,"name":"add","arguments":{{"a":{MAX_I64 + 1}}}}}'.encode("ascii"),
        ]
        for raw in invalid_cases:
            with self.subTest(invalid=raw):
                with self.assertRaises(WireError):
                    py_parse_tool_call(raw)
                with self.assertRaises(QuantaFfiError) as ctx:
                    self.core.parse_tool_call(raw)
                self.assertEqual(ctx.exception.code, STATUS_INVALID_INPUT)

    def test_execute_mock_parity(self) -> None:
        # Continue -> Call(add ok) -> Call(echo ok) -> Call(add overflow) -> Finish
        result = self.core.execute_mock(
            "task",
            5,
            [
                {"action": "continue", "value": "thinking"},
                {
                    "action": "call",
                    "call": {"version": 1, "name": "add", "arguments": {"a": 19, "b": 23}},
                },
                {
                    "action": "call",
                    "call": {"version": 1, "name": "echo", "arguments": {"text": "hi"}},
                },
                {
                    "action": "call",
                    "call": {"version": 1, "name": "add", "arguments": {"a": MAX_I64, "b": 1}},
                },
                {"action": "finish", "value": "done"},
            ],
            enabled_tools=("add", "echo"),
        )
        events = result["events"]
        self.assertEqual(len(events), 6)
        self.assertEqual(events[0], {"kind": "Started", "step": 0, "value": "task"})
        self.assertEqual(events[1], {"kind": "Continued", "step": 1, "value": "thinking"})
        self.assertEqual(events[2]["kind"], "ToolResult")
        self.assertEqual(events[2]["tool"], {"name": "add", "ok": True, "value": 42})
        self.assertEqual(events[3]["tool"], {"name": "echo", "ok": True, "value": "hi"})
        self.assertEqual(events[4]["tool"], {"name": "add", "ok": False, "error": "overflow"})
        self.assertEqual(events[5], {"kind": "Completed", "step": 5, "value": "done"})

        # Model error
        err_res = self.core.execute_mock("t", 3, [{"action": "error", "value": "boom"}])
        self.assertEqual(err_res["events"][-1], {"kind": "Failed", "step": 1, "value": "boom"})

        # LimitReached
        lim_res = self.core.execute_mock("t", 1, [{"action": "continue", "value": "one"}])
        self.assertEqual(lim_res["events"][-1], {"kind": "LimitReached", "step": 1, "value": ""})

        # Zero steps
        zero_res = self.core.execute_mock("t", 0, [{"action": "finish", "value": "never"}])
        self.assertEqual(
            zero_res["events"],
            [
                {"kind": "Started", "step": 0, "value": "t"},
                {"kind": "LimitReached", "step": 0, "value": ""},
            ],
        )

    def test_validate_recovery_parity(self) -> None:
        self.assertEqual(
            self.core.validate_recovery([{"kind": "started", "value": 2}]),
            {"status": "awaiting_decision", "step": 1},
        )
        self.assertEqual(
            self.core.validate_recovery([
                {"kind": "started", "value": 2},
                {"kind": "tool_intent", "value": 1},
            ]),
            {"status": "indeterminate_tool", "step": 1},
        )
        self.assertEqual(
            self.core.validate_recovery([
                {"kind": "started", "value": 1},
                {"kind": "continued", "value": 1},
            ]),
            {"status": "needs_limit_record"},
        )
        self.assertEqual(
            self.core.validate_recovery([
                {"kind": "started", "value": 1},
                {"kind": "completed", "value": 1},
            ]),
            {"status": "terminal"},
        )
        with self.assertRaises(QuantaFfiError) as ctx:
            self.core.validate_recovery([])
        self.assertEqual(ctx.exception.code, STATUS_INVALID_INPUT)

    def test_buffer_too_small_automatic_retry(self) -> None:
        tiny_core = QuantaCore(self.lib_path, initial_buffer_size=1)
        parsed = tiny_core.parse_tool_call(
            b'{"version":1,"name":"echo","arguments":{"text":"retry-works"}}'
        )
        self.assertEqual(parsed["arguments"], {"text": "retry-works"})

        # Also verify explicit oversized input fails with INVALID_INPUT.
        oversized = json.dumps({
            "version": 1,
            "name": "echo",
            "arguments": {"text": "a" * (70 * 1024)},
        }).encode("utf-8")
        with self.assertRaises(QuantaFfiError) as ctx:
            tiny_core.parse_tool_call(oversized)
        self.assertEqual(ctx.exception.code, STATUS_INVALID_INPUT)

    def test_missing_library_raises(self) -> None:
        with self.assertRaises(FileNotFoundError):
            QuantaCore("/nonexistent/path/libquanta_ffi.so")


if __name__ == "__main__":
    unittest.main()
