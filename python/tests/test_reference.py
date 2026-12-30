import unittest
from pathlib import Path
from quanta_reference import Continue, Finish, Event, MockModel, ModelError, execute
class ReferenceTests(unittest.TestCase):
    def test_shared_contract(self):
        fixture = Path(__file__).resolve().parents[2] / "crates" / "quanta-core" / "tests" / "contract.txt"
        for line in fixture.read_text(encoding="utf-8").splitlines():
            if not line or line.startswith("#"):
                continue
            input, budget, spec, expected = line.split("|")
            script = []
            if spec != "-":
                for item in spec.split(";"):
                    tag, value = item.split("/", 1)
                    script.append({"C": Continue, "F": Finish, "E": ModelError}[tag](value))
            with self.subTest(line=line):
                actual = execute(MockModel(script), input, int(budget))
                encoded = ";".join(f"{e.kind}/{e.step}/{e.value}" for e in actual)
                self.assertEqual(encoded, expected)
    def test_limit_does_not_consume_future_decisions(self):
        model = MockModel([Continue("one"), Finish("two")])
        self.assertEqual(execute(model, "task", 1)[-1], Event("LimitReached", 1, ""))
        self.assertEqual(execute(model, "next", 1)[-1], Event("Completed", 1, "two"))
    def test_history_is_prior_immutable_snapshot(self):
        class HistoryModel:
            def decide(self, input, history):
                self_history = history
                assert isinstance(self_history, tuple) and input == "task"
                if len(history) == 1:
                    return Continue("first")
                assert history[1] == Event("Continued", 1, "first")
                return Finish("done")
        self.assertEqual(execute(HistoryModel(), "task", 2)[-1], Event("Completed", 2, "done"))
    def test_invalid_budget_and_unexpected_errors(self):
        for budget in (-1, True, 1.5):
            with self.subTest(budget=budget), self.assertRaises(ValueError):
                execute(MockModel([]), "task", budget)
        class Broken:
            def decide(self, input, history):
                raise RuntimeError("bug")
        with self.assertRaises(RuntimeError):
            execute(Broken(), "task", 1)
if __name__ == "__main__":
    unittest.main()
