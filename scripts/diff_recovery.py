"""Compare typed recovery validators on a finite generated sequence set."""
import itertools
import subprocess
import sys
from pathlib import Path
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "python"))
from quanta_reference.recovery import Record as R, RecordKind as K
from quanta_reference.recovery import StatusKind as SK, InvalidJournal, validate
kinds = dict(zip("sciodfl", (K.STARTED, K.CONTINUED, K.TOOL_INTENT,
    K.TOOL_OUTCOME, K.COMPLETED, K.FAILED, K.LIMIT_REACHED)))
values = (0, 1, 2, 0xffffffff)
tokens = tuple(itertools.product(kinds, values))
cases = []
for length in range(4):
    for tail in itertools.product(tokens, repeat=length):
        cases.append(tail)
        cases.extend((("s", budget),) + tail for budget in values)
def py_status(case):
    try:
        status = validate([R(kinds[k], value) for k, value in case])
    except InvalidJournal:
        return "x"
    prefix = {SK.TERMINAL: "t", SK.NEEDS_LIMIT_RECORD: "n",
              SK.AWAITING_DECISION: "a", SK.INDETERMINATE_TOOL: "i"}[status.kind]
    return prefix + (str(status.step) if status.step is not None else "")
data = "\n".join(" ".join(f"{k}{v}" for k, v in case) for case in cases) + "\n"
result = subprocess.run(["cargo", "run", "--offline", "--locked", "--quiet",
    "-p", "quanta-core", "--example", "recovery_probe"], cwd=ROOT,
    input=data, text=True, stdout=subprocess.PIPE, check=True)
actual = result.stdout.splitlines()
if len(actual) != len(cases):
    raise AssertionError(f"probe returned {len(actual)} lines for {len(cases)} cases")
for case, rust in zip(cases, actual):
    python = py_status(case)
    if rust != python:
        raise AssertionError(f"{case}: Rust {rust}, Python {python}")
print(f"Matched {len(cases)} generated recovery sequences")
