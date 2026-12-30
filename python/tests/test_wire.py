import unittest
from pathlib import Path
from quanta_reference.wire import parse_tool_call, WireError, MAX_WIRE_BYTES
class WireTests(unittest.TestCase):
    def test_shared_cases(self):
        path = Path(__file__).resolve().parents[2] / "crates/quanta-core/tests/wire_cases.txt"
        for number, line in enumerate(path.read_bytes().splitlines(), 1):
            with self.subTest(case=number):
                if line.startswith(b"+"):
                    parse_tool_call(line[1:])
                else:
                    self.assertTrue(line.startswith(b"-"))
                    with self.assertRaises(WireError):
                        parse_tool_call(line[1:])
    def test_values(self):
        call = parse_tool_call(br'{"version":1,"name":"echo","arguments":{"x":-12,"s":"\u00e9","b":true}}')
        self.assertEqual(call.name, "echo")
        self.assertEqual(call.arguments, {"x": -12, "s": "\u00e9", "b": True})
    def test_bounds_and_invalid_utf8(self):
        base = b'{"version":1,"name":"a","arguments":{}}'
        self.assertIsNotNone(parse_tool_call(base.ljust(MAX_WIRE_BYTES, b" ")))
        with self.assertRaises(WireError):
            parse_tool_call(base.ljust(MAX_WIRE_BYTES + 1, b" "))
        with self.assertRaises(WireError):
            parse_tool_call(b"\xff")
        def string_call(n):
            return ('{"version":1,"name":"a","arguments":{"x":"' + "\u00e9" * n + '"}}').encode()
        self.assertIsNotNone(parse_tool_call(string_call(2048)))
        with self.assertRaises(WireError):
            parse_tool_call(string_call(2049))
        def args_call(n):
            args = ",".join('"a%d":true' % i for i in range(n))
            return ('{"version":1,"name":"a","arguments":{' + args + '}}').encode()
        self.assertIsNotNone(parse_tool_call(args_call(32)))
        with self.assertRaises(WireError):
            parse_tool_call(args_call(33))
class WireDispatchTests(unittest.TestCase):
    def test_decode_does_not_enable_or_authorize(self):
        from quanta_reference.tools import ToolRegistry, ToolOutcome
        call = parse_tool_call(b'{"version":1,"name":"echo","arguments":{"text":"hi"}}')
        registry = ToolRegistry()
        self.assertEqual(registry.dispatch(call), ToolOutcome(error="UnknownTool"))
        registry.enable("echo")
        self.assertEqual(registry.dispatch(call), ToolOutcome(value="hi"))
        invalid = parse_tool_call(b'{"version":1,"name":"echo","arguments":{"text":true}}')
        self.assertEqual(registry.dispatch(invalid), ToolOutcome(error="InvalidArguments"))
