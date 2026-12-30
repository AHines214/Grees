import unittest
from quanta_reference.recovery import Record as R, RecordKind as K
from quanta_reference.recovery import Status as S, StatusKind as SK, InvalidJournal, validate

class RecoveryTests(unittest.TestCase):
    def test_prefixes_and_terminals(self):
        start = R(K.STARTED, 2)
        intent = R(K.TOOL_INTENT, 1)
        outcome = R(K.TOOL_OUTCOME, 1)
        self.assertEqual(validate([start]), S(SK.AWAITING_DECISION, 1))
        self.assertEqual(validate([start, intent]), S(SK.INDETERMINATE_TOOL, 1))
        self.assertEqual(validate([start, intent, outcome]), S(SK.AWAITING_DECISION, 2))
        seq = [start, intent, outcome, R(K.CONTINUED, 2)]
        self.assertEqual(validate(seq), S(SK.NEEDS_LIMIT_RECORD))
        self.assertEqual(validate(seq + [R(K.LIMIT_REACHED, 2)]), S(SK.TERMINAL))
        self.assertEqual(validate([R(K.STARTED, 0)]), S(SK.NEEDS_LIMIT_RECORD))
        for kind in (K.COMPLETED, K.FAILED):
            self.assertEqual(validate([start, R(kind, 1)]), S(SK.TERMINAL))

    def test_invalid(self):
        start = R(K.STARTED, 1)
        intent = R(K.TOOL_INTENT, 1)
        bad = [[], [R(K.CONTINUED, 1)], [start, start],
               [start, R(K.CONTINUED, 2)], [start, R(K.TOOL_OUTCOME, 1)],
               [start, intent, R(K.TOOL_OUTCOME, 2)],
               [start, intent, R(K.COMPLETED, 1)],
               [start, R(K.LIMIT_REACHED, 1)],
               [start, R(K.COMPLETED, 1), R(K.CONTINUED, 2)],
               [R(K.STARTED, True)], [R(K.STARTED, -1)],
               [R(K.STARTED, 2**32)], [R("STARTED", 1)]]
        for records in bad:
            with self.subTest(records=records), self.assertRaises(InvalidJournal):
                validate(records)

    def test_shared_cases(self):
        from pathlib import Path
        path = Path(__file__).resolve().parents[2] / "crates/quanta-core/tests/recovery_cases.txt"
        cases = path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(cases), 21)
        kinds = {"s": K.STARTED, "c": K.CONTINUED, "i": K.TOOL_INTENT,
                 "o": K.TOOL_OUTCOME, "d": K.COMPLETED, "f": K.FAILED,
                 "l": K.LIMIT_REACHED}
        for line in cases:
            expected, raw = line.split("|")
            records = [R(kinds[t[0]], int(t[1:])) for t in raw.split()]
            try:
                status = validate(records)
                prefix = {SK.TERMINAL: "t", SK.NEEDS_LIMIT_RECORD: "n",
                          SK.AWAITING_DECISION: "a", SK.INDETERMINATE_TOOL: "i"}[status.kind]
                actual = prefix + (str(status.step) if status.step is not None else "")
            except InvalidJournal:
                actual = "x"
            self.assertEqual(actual, expected, line)
