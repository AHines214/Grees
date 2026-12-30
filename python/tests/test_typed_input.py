import unittest
from quanta_reference.tools import ToolCall
class TypedInputTests(unittest.TestCase):
    def test_unencodable_text_is_rejected(self):
        bad = "\ud800"
        for name, args in ((bad, {}), ("echo", {bad: "ok"}), ("echo", {"text": bad})):
            with self.subTest(name=name, args=args):
                with self.assertRaises(UnicodeEncodeError):
                    ToolCall(name, args)

    def test_i64_edges_and_outside_are_checked(self):
        for n in (-(2**63), 2**63 - 1):
            self.assertEqual(ToolCall("x", {"n": n}).arguments["n"], n)
        for n in (-(2**63) - 1, 2**63):
            with self.assertRaises(ValueError):
                ToolCall("x", {"n": n})
