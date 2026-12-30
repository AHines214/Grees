import unittest
from pathlib import Path
from quanta_reference import execute, execute_with_tools, Finish, MockModel
from quanta_reference.tools import ToolCall, ToolOutcome, ToolRegistry
def value(spec):
    kind, raw = spec.split(":", 1)
    if kind == "s": return raw
    if kind == "i": return int(raw)
    if kind == "b": return {"true": True, "false": False}[raw]
    raise ValueError(spec)
class ToolTests(unittest.TestCase):
    def test_shared_contract(self):
        fixture = Path(__file__).resolve().parents[2] / "crates/quanta-core/tests/tools_contract.txt"
        lines = [line for line in fixture.read_text().splitlines() if not line.startswith("#")]
        self.assertEqual(len(lines), 17)
        for line in lines:
            enabled, name, spec, expected = line.split("|")
            registry = ToolRegistry()
            if enabled != "-": registry.enable(enabled)
            args = {}
            if spec:
                for item in spec.split(","):
                    key, raw = item.split(":", 1)
                    self.assertNotIn(key, args)
                    args[key] = value(raw)
            want = ToolOutcome(error=expected[2:]) if expected.startswith("e:") else ToolOutcome(value=value(expected))
            with self.subTest(line=line):
                self.assertEqual(registry.dispatch(ToolCall(name, args)), want)
    def test_bounds_and_immutable_call(self):
        registry = ToolRegistry()
        registry.enable("echo")
        for n, valid in ((2048, True), (2049, False)):
            text = "é" * n
            outcome = registry.dispatch(ToolCall("echo", {"text": text}))
            self.assertEqual(outcome, ToolOutcome(value=text) if valid else ToolOutcome(error="InvalidArguments"))
        source = {"text": "hi"}
        call = ToolCall("echo", source)
        source["text"] = "changed"
        self.assertEqual(call.arguments["text"], "hi")
        with self.assertRaises(TypeError):
            call.arguments["text"] = "changed"
        with self.assertRaises(ValueError): ToolCall("add", {"a": 2**63})
        with self.assertRaises(TypeError): ToolCall("echo", {"text": []})
        with self.assertRaises(ValueError): registry.enable("unknown")
    def test_result_history_and_step_budget(self):
        case = self
        class Observer:
            def decide(self, input, history):
                if len(history) == 1: return ToolCall("echo", {"text": "hi"})
                case.assertEqual(history[-1].tool.outcome, ToolOutcome(value="hi"))
                return Finish("done")
        registry = ToolRegistry()
        registry.enable("echo")
        events = execute_with_tools(Observer(), "task", 2, registry)
        self.assertEqual([e.kind for e in events], ["Started", "ToolResult", "Completed"])
        model = MockModel([ToolCall("echo", {"text": "hi"}), Finish("later")])
        limited = execute(model, "task", 1)
        self.assertEqual(limited[1].tool.outcome, ToolOutcome(error="UnknownTool"))
        self.assertEqual(limited[-1].kind, "LimitReached")
        self.assertEqual(execute(model, "next", 1)[-1].value, "later")

    def test_trusted_dispatcher_and_budget(self):
        calls = []
        class Stub:
            def dispatch(self, call):
                calls.append(call.name)
                return ToolOutcome(value="stub")
        model = MockModel([ToolCall("custom", {}), Finish("done")])
        execute_with_tools(model, "task", 0, Stub())
        self.assertEqual(calls, [])
        events = execute_with_tools(model, "task", 2, Stub())
        self.assertEqual(calls, ["custom"])
        self.assertEqual(events[1].tool.outcome, ToolOutcome(value="stub"))
        self.assertEqual(events[-1].kind, "Completed")
