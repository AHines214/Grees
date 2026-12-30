# Experimental versioned tool-call decoding
This Phase 3 candidate is implemented in Rust and Python but is not a stable compatibility contract or an isolation boundary.
## Envelope
One UTF-8 JSON document of at most 16384 raw bytes: {"version":1,"name":"echo","arguments":{"text":"hi"}}.
The root has exactly version, name and arguments. Version is the integer token 1. Names and keys use ASCII [a-z][a-z0-9_]{0,63}. Arguments contain at most 32 unique keys. Values are strings of at most 4096 UTF-8 bytes, booleans, or signed 64-bit integer tokens. Floats, exponents, negative zero, null, arrays and nested objects are rejected.
Malformed UTF-8, duplicate decoded keys, missing or unknown fields, other versions, trailing data and out-of-range values are rejected. Errors do not include the raw input. Parsing produces a typed call only: registration, schema validation and authorization remain separate.
## Implementation and limits
Rust uses pinned serde 1.0.203 and serde_json 1.0.117 with custom visitors; Python uses the standard library JSON decoder with duplicate detection and strict numeric hooks. Cargo.lock locks transitive dependencies. The input cap bounds raw document size, not handler duration, history, side effects or process memory. Python decodes before validating shape. Neither parser is a sandbox.
Shared valid and adversarial fixtures plus separate boundary and decode-to-registry tests run in both languages. They exercise selected cases, not exhaustive parity, fuzzing or a security proof. No live adapter or automatic model-response decoding is wired up. Before treating this as a contract, expand differential and malformed-input testing and review the boundary.
