"""Phase 3 deterministic seeded adversarial property tests.

Exercises >= 2,000 generated and adversarial cases across
`quanta_reference.wire.parse_tool_call` and `quanta_reference.tools.RegisteredTools`.
"""
from __future__ import annotations

import json
import random
import string
import unittest

from quanta_reference.tools import Field, MAX_I64, MIN_I64, RegisteredTools, ToolOutcome
from quanta_reference.wire import MAX_WIRE_BYTES, WireError, parse_tool_call

_NAME_HEAD = string.ascii_lowercase
_NAME_TAIL = string.ascii_lowercase + string.digits + "_"
_ASCII_SAFE = string.ascii_letters + string.digits + " _-.,:;!?/()[]{}"
_MULTIBYTE_SAMPLES = ("\u00e9", "\u20ac", "\u4e2d", "\U0001f680")


def _rand_name(rng: random.Random, min_len: int = 1, max_len: int = 24) -> str:
    length = rng.randint(min_len, max_len)
    head = rng.choice(_NAME_HEAD)
    tail = "".join(rng.choice(_NAME_TAIL) for _ in range(length - 1))
    return head + tail


def _rand_text(rng: random.Random, max_bytes: int = 128) -> str:
    pieces: list[str] = []
    used = 0
    target = rng.randint(0, max_bytes)
    while used < target:
        ch = rng.choice(_MULTIBYTE_SAMPLES) if rng.random() < 0.15 else rng.choice(_ASCII_SAFE)
        size = len(ch.encode("utf-8"))
        if used + size > max_bytes:
            break
        pieces.append(ch)
        used += size
    return "".join(pieces)


def _rand_scalar(rng: random.Random, max_text_bytes: int = 128):
    kind = rng.choice(("text", "integer", "boolean"))
    if kind == "boolean":
        return ("boolean", rng.choice((True, False)))
    if kind == "integer":
        choice = rng.random()
        if choice < 0.1:
            val = MIN_I64
        elif choice < 0.2:
            val = MAX_I64
        elif choice < 0.3:
            val = 0
        else:
            val = rng.randint(MIN_I64, MAX_I64)
        return ("integer", val)
    return ("text", _rand_text(rng, max_text_bytes))


def _encode_doc(obj: dict) -> bytes:
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


class Phase3PropertyTests(unittest.TestCase):
    def _assert_rejected(self, raw, *, secret_marker: str | None = None) -> None:
        try:
            parse_tool_call(raw)
        except WireError as exc:
            self.assertEqual(str(exc), "invalid tool call")
            if secret_marker is not None:
                self.assertNotIn(secret_marker, str(exc))
            return
        self.fail(f"expected WireError for input {raw!r:.120}")

    def test_seeded_valid_round_trip_and_registered_tools(self):
        rng = random.Random(20261229)
        cases = 1000
        for case_idx in range(cases):
            name = _rand_name(rng, 1, 64 if case_idx % 25 == 0 else 20)
            arg_count = rng.randint(0, 32 if case_idx % 20 == 0 else 8)
            args = {}
            schema = {}
            # Keep total encoded document well under MAX_WIRE_BYTES.
            per_text_budget = 64 if arg_count > 10 else 256
            while len(args) < arg_count:
                key = _rand_name(rng, 1, 16)
                if key in args:
                    continue
                kind, value = _rand_scalar(rng, per_text_budget)
                args[key] = value
                if kind == "text":
                    max_b = max(len(value.encode("utf-8")), rng.randint(0, 4096))
                    schema[key] = Field("text", max_bytes=max_b)
                else:
                    schema[key] = Field(kind)

            raw = _encode_doc({"version": 1, "name": name, "arguments": args})
            if len(raw) > MAX_WIRE_BYTES:
                # Re-encode with empty args if random high-byte case overflowed.
                args = {}
                schema = {}
                raw = _encode_doc({"version": 1, "name": name, "arguments": args})
            self.assertLessEqual(len(raw), MAX_WIRE_BYTES)

            call = parse_tool_call(raw)
            self.assertEqual(call.name, name)
            self.assertEqual(set(call.arguments.keys()), set(args.keys()))
            for k, expected in args.items():
                actual = call.arguments[k]
                self.assertIs(type(actual), type(expected))
                self.assertEqual(actual, expected)

            registry = RegisteredTools()
            result_field = Field("integer")
            registry.register(
                name,
                schema,
                result_field,
                lambda c, exp_name=name, exp_args=args: (
                    ToolOutcome(value=len(exp_args))
                    if c.name == exp_name and dict(c.arguments) == exp_args
                    else ToolOutcome(error="InvalidArguments")
                ),
            )
            outcome = registry.dispatch(call)
            self.assertIsNone(outcome.error)
            self.assertIs(type(outcome.value), int)
            self.assertEqual(outcome.value, len(args))

            # Verify RegisteredTools rejects bool/int type confusion and text overflow.
            if args:
                sample_key = next(iter(args))
                bad_args = dict(args)
                sample_field = schema[sample_key]
                if sample_field.kind == "integer":
                    bad_args[sample_key] = True
                elif sample_field.kind == "boolean":
                    bad_args[sample_key] = 1
                else:
                    # Make a text value strictly larger than field.max_bytes (if room <= 4096).
                    if sample_field.max_bytes is not None and sample_field.max_bytes < 4096:
                        bad_args[sample_key] = "x" * (sample_field.max_bytes + 1)
                    else:
                        bad_args[sample_key] = 42
                bad_raw = _encode_doc({"version": 1, "name": name, "arguments": bad_args})
                if len(bad_raw) <= MAX_WIRE_BYTES:
                    bad_call = parse_tool_call(bad_raw)
                    self.assertEqual(
                        registry.dispatch(bad_call),
                        ToolOutcome(error="InvalidArguments"),
                    )

    def test_targeted_adversarial_wire_inputs_rejected(self):
        secret = "TOP_SECRET_CANARY_98765"
        invalid_payloads: list[object] = [
            # Non-bytes inputs.
            None,
            123,
            '{"version":1,"name":"echo","arguments":{}}',
            bytearray(b'{"version":1,"name":"echo","arguments":{}}'),
            # Duplicate keys (top-level, arguments, unicode-escaped collision).
            b'{"version":1,"version":1,"name":"echo","arguments":{}}',
            b'{"version":1,"name":"echo","name":"add","arguments":{}}',
            b'{"version":1,"name":"echo","arguments":{"a":1,"a":2}}',
            b'{"version":1,"name":"echo","arguments":{"a":1,"\\u0061":2}}',
            # Floats, exponents, -0, leading zeros.
            b'{"version":1.0,"name":"echo","arguments":{}}',
            b'{"version":1,"name":"echo","arguments":{"x":1.0}}',
            b'{"version":1,"name":"echo","arguments":{"x":0.5}}',
            b'{"version":1,"name":"echo","arguments":{"x":1e5}}',
            b'{"version":1,"name":"echo","arguments":{"x":1E0}}',
            b'{"version":1,"name":"echo","arguments":{"x":1e-2}}',
            b'{"version":-0,"name":"echo","arguments":{}}',
            b'{"version":1,"name":"echo","arguments":{"x":-0}}',
            b'{"version":1,"name":"echo","arguments":{"x":01}}',
            # Constants: NaN, Infinity, -Infinity.
            b'{"version":1,"name":"echo","arguments":{"x":NaN}}',
            b'{"version":1,"name":"echo","arguments":{"x":Infinity}}',
            b'{"version":1,"name":"echo","arguments":{"x":-Infinity}}',
            # Null, arrays, nested objects.
            b'null',
            b'[]',
            b'{"version":null,"name":"echo","arguments":{}}',
            b'{"version":1,"name":null,"arguments":{}}',
            b'{"version":1,"name":"echo","arguments":null}',
            b'{"version":1,"name":"echo","arguments":{"x":null}}',
            b'{"version":1,"name":"echo","arguments":[]}',
            b'{"version":1,"name":"echo","arguments":{"x":[1,2]}}',
            b'{"version":1,"name":"echo","arguments":{"x":{"nested":1}}}',
            # Wrong versions & bool-vs-int confusion.
            b'{"version":0,"name":"echo","arguments":{}}',
            b'{"version":2,"name":"echo","arguments":{}}',
            b'{"version":-1,"name":"echo","arguments":{}}',
            b'{"version":true,"name":"echo","arguments":{}}',
            b'{"version":false,"name":"echo","arguments":{}}',
            b'{"version":"1","name":"echo","arguments":{}}',
            # Extra / missing keys.
            b'{"version":1,"name":"echo","arguments":{},"extra":1}',
            b'{"version":1,"name":"echo"}',
            b'{"version":1,"arguments":{}}',
            b'{"name":"echo","arguments":{}}',
            # Invalid UTF-8 & unpaired surrogates.
            b'{"version":1,"name":"echo","arguments":{"t":"\xff\xfe"}}',
            b'{"version":1,"name":"echo","arguments":{"t":"\xc3\x28"}}',
            b'{"version":1,"name":"echo","arguments":{"t":"\xe2\x82"}}',
            b'{"version":1,"name":"echo","arguments":{"t":"\\ud800"}}',
            b'{"version":1,"name":"echo","arguments":{"t":"\\udfff"}}',
            b'{"version":1,"name":"echo","arguments":{"t":"\\ud83d"}}',
            # Strings > 4096 UTF-8 bytes (ASCII and multibyte where char count <= 4096).
            _encode_doc({"version": 1, "name": "echo", "arguments": {"t": "a" * 4097}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"t": "\u00e9" * 2049}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"t": "\U0001f680" * 1025}}),
            # Documents > MAX_WIRE_BYTES (16384), including whitespace padding.
            b'{"version":1,"name":"echo","arguments":{}}' + b" " * (MAX_WIRE_BYTES - 41),
            _encode_doc({"version": 1, "name": "echo", "arguments": {f"k{i}": "a" * 600 for i in range(30)}}),
            # > 32 arguments.
            _encode_doc({"version": 1, "name": "echo", "arguments": {f"k{i}": i for i in range(33)}}),
            # Bad names (tool name and argument key).
            b'{"version":1,"name":"","arguments":{}}',
            b'{"version":1,"name":"1bad","arguments":{}}',
            b'{"version":1,"name":"Bad","arguments":{}}',
            b'{"version":1,"name":"_bad","arguments":{}}',
            b'{"version":1,"name":"bad-name","arguments":{}}',
            b'{"version":1,"name":"bad.name","arguments":{}}',
            b'{"version":1,"name":"bad name","arguments":{}}',
            _encode_doc({"version": 1, "name": "a" * 65, "arguments": {}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"Bad": 1}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"1k": 1}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"k-1": 1}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"k" * 65: 1}}),
            _encode_doc({"version": 1, "name": "echo", "arguments": {"caf\u00e9": 1}}),
            # i64 out of range.
            f'{{"version":1,"name":"echo","arguments":{{"x":{MAX_I64 + 1}}}}}'.encode("ascii"),
            f'{{"version":1,"name":"echo","arguments":{{"x":{MIN_I64 - 1}}}}}'.encode("ascii"),
            b'{"version":1,"name":"echo","arguments":{"x":99999999999999999999}}',
            b'{"version":1,"name":"echo","arguments":{"x":-99999999999999999999}}',
            # Trailing garbage & malformed JSON.
            b'{"version":1,"name":"echo","arguments":{}} trailing',
            b'{"version":1,"name":"echo","arguments":{}}{}',
            b'{"version":1,"name":"echo","arguments":{}}\x00',
            b'{',
            b'',
            # Secret marker in invalid payload must never leak in error message.
            f'{{"version":2,"name":"echo","arguments":{{"s":"{secret}"}}}}'.encode("utf-8"),
            # Deep nesting attack.
            b"[" * 2000 + b"]" * 2000,
        ]
        for payload in invalid_payloads:
            with self.subTest(payload_len=len(payload) if isinstance(payload, (bytes, bytearray, str)) else None):
                self._assert_rejected(payload, secret_marker=secret)

    def test_seeded_adversarial_mutations_and_fuzz(self):
        rng = random.Random(20261229 + 3)
        total = 1200
        rejected = 0
        for i in range(total):
            mode = i % 6
            if mode == 0:
                # Mutate a valid encoded call with random byte corruption/truncation.
                base = _encode_doc({
                    "version": 1,
                    "name": _rand_name(rng, 1, 12),
                    "arguments": {_rand_name(rng, 1, 8): _rand_scalar(rng, 32)[1]},
                })
                buf = bytearray(base)
                op = rng.choice(("flip", "truncate", "append_garbage", "dup_key", "insert_byte"))
                if op == "flip":
                    pos = rng.randrange(len(buf))
                    buf[pos] ^= rng.randint(1, 255)
                elif op == "truncate":
                    del buf[rng.randint(0, len(buf) - 1) :]
                elif op == "append_garbage":
                    buf.extend(rng.choice((b"x", b"\x00", b"{}", b"\xff")))
                elif op == "dup_key":
                    buf = bytearray(base[:-1] + b',"version":1}')
                else:
                    buf.insert(rng.randrange(len(buf)), rng.randint(0, 255))
                raw = bytes(buf)
                try:
                    call = parse_tool_call(raw)
                    # If a random flip produced a valid frame, verify core invariants still hold.
                    self.assertLessEqual(len(raw), MAX_WIRE_BYTES)
                    self.assertLessEqual(len(call.arguments), 32)
                except WireError as exc:
                    self.assertEqual(str(exc), "invalid tool call")
                    rejected += 1
            elif mode == 1:
                # Out-of-range integer arguments.
                val = rng.choice((
                    MAX_I64 + rng.randint(1, 10**12),
                    MIN_I64 - rng.randint(1, 10**12),
                ))
                raw = f'{{"version":1,"name":"add","arguments":{{"a":{val}}}}}'.encode("ascii")
                self._assert_rejected(raw)
                rejected += 1
            elif mode == 2:
                # Floats / exponents / constants.
                bad_num = rng.choice(("1.5", "0.0", "-1.25", "1e3", "2E-1", "-0", "NaN", "Infinity", "-Infinity"))
                raw = f'{{"version":1,"name":"add","arguments":{{"a":{bad_num}}}}}'.encode("ascii")
                self._assert_rejected(raw)
                rejected += 1
            elif mode == 3:
                # Oversized UTF-8 strings (>4096 bytes) including multibyte sequences.
                ch = rng.choice(("a", "\u00e9", "\u4e2d", "\U0001f680"))
                size = len(ch.encode("utf-8"))
                count = (4096 // size) + rng.randint(1, 20)
                raw = _encode_doc({"version": 1, "name": "echo", "arguments": {"t": ch * count}})
                self._assert_rejected(raw)
                rejected += 1
            elif mode == 4:
                # Invalid names (uppercase, digit lead, underscore lead, dash, overlong).
                bad_name = rng.choice((
                    "",
                    "A" + _rand_name(rng, 0, 5),
                    "9" + _rand_name(rng, 0, 5),
                    "_" + _rand_name(rng, 0, 5),
                    "a-" + _rand_name(rng, 1, 5),
                    "a" * rng.randint(65, 80),
                ))
                if rng.random() < 0.5:
                    raw = _encode_doc({"version": 1, "name": bad_name, "arguments": {}})
                else:
                    raw = _encode_doc({"version": 1, "name": "echo", "arguments": {bad_name: 1}})
                self._assert_rejected(raw)
                rejected += 1
            else:
                # Extra / missing keys, wrong version, >32 args, or bad JSON type.
                variant = rng.choice(("version", "extra", "missing", "too_many_args", "nested", "surrogate"))
                if variant == "version":
                    ver = rng.choice((0, 2, -1, True, False, "1", None))
                    raw = _encode_doc({"version": ver, "name": "echo", "arguments": {}})
                elif variant == "extra":
                    raw = _encode_doc({"version": 1, "name": "echo", "arguments": {}, "extra": rng.randint(0, 9)})
                elif variant == "missing":
                    key = rng.choice(("version", "name", "arguments"))
                    d = {"version": 1, "name": "echo", "arguments": {}}
                    del d[key]
                    raw = _encode_doc(d)
                elif variant == "too_many_args":
                    count = rng.randint(33, 45)
                    raw = _encode_doc({"version": 1, "name": "echo", "arguments": {f"k{j}": j for j in range(count)}})
                elif variant == "nested":
                    raw = _encode_doc({"version": 1, "name": "echo", "arguments": {"x": rng.choice(([], {}, None))}})
                else:
                    code = rng.randint(0xD800, 0xDFFF)
                    raw = f'{{"version":1,"name":"echo","arguments":{{"t":"\\u{code:04x}"}}}}'.encode("ascii")
                self._assert_rejected(raw)
                rejected += 1

        # Sanity check that adversarial generator overwhelmingly produces rejected inputs.
        self.assertGreater(rejected, 1100)


if __name__ == "__main__":
    unittest.main()
