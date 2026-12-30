import unittest
from quanta_reference.tools import Field, RegisteredTools, ToolCall, ToolOutcome

class ResultSchemaTests(unittest.TestCase):
    def test_per_tool_result(self):
        registry = RegisteredTools()
        cases = [
            ("text_ok", Field("text", 2), "é", True),
            ("text_long", Field("text", 2), "éa", False),
            ("wrong", Field("integer"), True, False),
            ("integer", Field("integer"), -(2**63), True),
            ("bool", Field("boolean"), False, True),
            ("empty", Field("text", 0), "", True),
        ]
        for name, field, value, valid in cases:
            registry.register(name, {}, field, lambda call, value=value: ToolOutcome(value=value))
            expected = ToolOutcome(value=value) if valid else ToolOutcome(error="InvalidResult")
            self.assertEqual(registry.dispatch(ToolCall(name, {})), expected)
        with self.assertRaisesRegex(ValueError, "InvalidSchema"):
            registry.register("bad_result", {}, Field("text", 4097), lambda call: ToolOutcome(value=""))
