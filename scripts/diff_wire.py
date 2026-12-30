"""Deterministic differential smoke test; generated inputs only, not a security proof."""
import json
import random
import subprocess
import sys
from pathlib import Path
from quanta_reference.wire import parse_tool_call, WireError, MAX_WIRE_BYTES
def python_result(raw):
    try:
        call = parse_tool_call(raw)
    except WireError:
        return {"error": True}
    def tag(v):
        return ["b" if type(v) is bool else "i" if type(v) is int else "s", v]
    return {"name": call.name, "arguments": {k: tag(v) for k, v in call.arguments.items()}}
root = Path(__file__).resolve().parents[1]
fixture = root / "crates/quanta-core/tests/wire_cases.txt"
cases = [line[1:] for line in fixture.read_bytes().splitlines()]
seeds = [b'{"version":1,"name":"echo","arguments":{"text":"hi"}}',
         b'{"version":1,"name":"add","arguments":{"a":-1,"b":2}}',
         br'{"version":1,"name":"a","arguments":{"x":"\u00e9","b":true}}']
for seed in seeds:
    cases.append(seed)
    for i in range(len(seed)):
        cases.append(seed[:i] + seed[i+1:])
        for byte in (0, 32, 34, 48, 92, 125, 128, 255):
            cases.append(seed[:i] + bytes([byte]) + seed[i+1:])
rng = random.Random(530)
for n in range(200):
    args = {f"a{i}": rng.choice([True, False, rng.randint(-1000000, 1000000), "", "é", "😀", "\\"]) for i in range(n % 8)}
    obj = {"version": 1, "name": "a_" + str(n), "arguments": args}
    cases.append(json.dumps(obj, ensure_ascii=bool(n % 2)).encode("utf-8"))
# Seeded bounded byte mutations and arbitrary bytes; differential smoke, not fuzzing.
for _ in range(3000):
    data = bytearray(rng.choice(seeds))
    for _ in range(rng.randint(1, 8)):
        op = rng.randrange(3)
        pos = rng.randrange(len(data) + 1)
        if op == 0:
            data[pos:pos] = bytes([rng.randrange(256)])
        elif data and op == 1:
            del data[min(pos, len(data) - 1)]
        elif data:
            data[min(pos, len(data) - 1)] = rng.randrange(256)
    cases.append(bytes(data))
for _ in range(256):
    cases.append(bytes(rng.randrange(256) for _ in range(rng.randrange(128))))
base = b'{"version":1,"name":"a","arguments":{}}'
cases.extend([base.ljust(MAX_WIRE_BYTES, b" "), base.ljust(MAX_WIRE_BYTES + 1, b" ")])
if len(sys.argv) != 2:
    raise SystemExit("usage: diff_wire.py PATH_TO_WIRE_PROBE")
payload = "".join(raw.hex() + "\n" for raw in cases)
proc = subprocess.run([sys.argv[1]], input=payload, text=True, capture_output=True, check=True, timeout=60)
lines = proc.stdout.splitlines()
if len(lines) != len(cases):
    raise AssertionError(f"probe returned {len(lines)} results for {len(cases)} cases")
for i, (raw, line) in enumerate(zip(cases, lines)):
    rust = json.loads(line)
    python = python_result(raw)
    if rust != python:
        raise AssertionError(f"case {i}: {raw.hex()} rust={rust!r} python={python!r}")
print(f"Matched {len(cases)} generated and fixture cases")
