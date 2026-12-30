import unittest
from quanta_reference.tools import Field, RegisteredTools, ToolCall, ToolOutcome
class RegisteredTests(unittest.TestCase):
    def test_registration_and_validation(self):
        registry = RegisteredTools()
        valid = {"text": "éé", "n": 1, "flag": True}
        self.assertEqual(registry.dispatch(ToolCall("demo", valid)), ToolOutcome(error="UnknownTool"))
        seen = []
        def handler(call):
            seen.append(call)
            return ToolOutcome(value=7)
        self.assertRaisesRegex(ValueError, "InvalidName", registry.register, "Bad", {}, Field("integer"), handler)
        self.assertRaisesRegex(ValueError, "InvalidSchema", registry.register, "bad", {"text": Field("text", 4097)}, Field("integer"), handler)
        self.assertRaisesRegex(ValueError, "InvalidSchema", registry.register, "bad", {f"a{i}": Field("integer") for i in range(33)}, Field("integer"), handler)
        self.assertRaisesRegex(ValueError, "InvalidSchema", registry.register, "bad", {"text": Field("text", True)}, Field("integer"), handler)
        schema = {"text": Field("text", 4), "n": Field("integer"), "flag": Field("boolean")}
        registry.register("demo", schema, Field("integer"), handler)
        schema["n"] = Field("boolean")
        self.assertRaisesRegex(ValueError, "Duplicate", registry.register, "demo", {}, Field("integer"), lambda call: ToolOutcome(value=0))
        missing = dict(valid); del missing["n"]
        extra = dict(valid, other=0)
        wrong = dict(valid, n=True)
        long = dict(valid, text="ééa")
        for args in (missing, extra, wrong, long):
            self.assertEqual(registry.dispatch(ToolCall("demo", args)), ToolOutcome(error="InvalidArguments"))
        self.assertEqual(seen, [])
        self.assertEqual(registry.dispatch(ToolCall("demo", valid)), ToolOutcome(value=7))
        self.assertEqual(len(seen), 1)
    def test_handler_exceptions_propagate(self):
        registry = RegisteredTools()
        def fail(call):
            raise RuntimeError("handler failure")
        registry.register("fail", {}, Field("integer"), fail)
        with self.assertRaisesRegex(RuntimeError, "handler failure"):
            registry.dispatch(ToolCall("fail", {}))
    def test_registered_output_validation(self):
        registry = RegisteredTools()
        invalid = ToolOutcome(error="InvalidResult")
        small = ToolOutcome(value="é" * 2048)
        cases = [
            ("small", small, small),
            ("large", ToolOutcome(value="é" * 2049), invalid),
            ("neither", ToolOutcome(), invalid),
            ("both", ToolOutcome(value=1, error="Overflow"), invalid),
            ("untyped", 7, invalid),
            ("big_int", ToolOutcome(value=2**63), invalid),
            ("bad_utf8", ToolOutcome(value=chr(0xd800)), invalid),
            ("bad_error", ToolOutcome(error="other"), invalid),
            ("error", ToolOutcome(error="Overflow"), ToolOutcome(error="Overflow")),
        ]
        for name, result, expected in cases:
            registry.register(name, {}, Field("text", 4096), lambda call, result=result: result)
            self.assertEqual(registry.dispatch(ToolCall(name, {})), expected)
