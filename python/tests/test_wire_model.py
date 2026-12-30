import unittest
from quanta_reference import Continue, Finish, MockModel, execute_with_tools
from quanta_reference.tools import ToolCall, ToolOutcome, ToolRegistry
from quanta_reference.wire_model import WireCall, WireModel
VALID = b'{"version":1,"name":"echo","arguments":{"text":"hi"}}'
class Counter:
    def __init__(self):
        self.calls = 0
    def dispatch(self, call):
        self.calls += 1
        return ToolOutcome(value=True)
class WireModelTests(unittest.TestCase):
    def test_invalid_never_dispatches(self):
        for raw in (b"secret invalid", b" " * 16385, bytearray(VALID)):
            counter = Counter()
            events = execute_with_tools(WireModel(MockModel([WireCall(raw)])), "x", 2, counter)
            self.assertEqual(counter.calls, 0)
            self.assertEqual(len(events), 2)
            self.assertEqual((events[1].kind, events[1].value), ("Failed", "invalid tool call"))
    def test_valid_call_and_policy(self):
        model = WireModel(MockModel([WireCall(VALID)]))
        events = execute_with_tools(model, "x", 1, ToolRegistry())
        self.assertEqual(events[1].tool.outcome.error, "UnknownTool")
        counter = Counter()
        script = [Continue("next"), WireCall(VALID), Finish("ok")]
        events = execute_with_tools(WireModel(MockModel(script)), "x", 3, counter)
        self.assertEqual(counter.calls, 1)
        self.assertEqual([e.kind for e in events], ["Started", "Continued", "ToolResult", "Completed"])
        self.assertEqual(events[-1].value, "ok")
    def test_typed_call_cannot_bypass_bridge(self):
        model = WireModel(MockModel([ToolCall("echo", {"text": "hi"})]))
        with self.assertRaises(TypeError):
            execute_with_tools(model, "x", 1, Counter())
