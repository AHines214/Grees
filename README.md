# Quanta

Quanta runs a bounded agent loop in Rust. A Python reference implementation checks event ordering and recovery behavior against the same fixtures. The experimental SDK calls the Rust library through ctypes.

**v0.1.0 developer preview** · MIT · Trusted local workloads only

## Try the Python SDK

Use Python 3.11 or later on Linux x86_64 with glibc 2.34 or later. Download the wheel from [the preview release](https://github.com/AHines214/Quanta/releases/tag/v0.1.0) and run this command from its directory.

```bash
python3 -m pip install ./quanta_agent_sdk-0.1.0-py3-none-manylinux_2_34_x86_64.whl
```

```python
from quanta_agent_sdk import QuantaCore

core = QuantaCore()
call = core.parse_tool_call(b'{"version":1,"name":"echo","arguments":{"text":"hello"}}')
print(call["arguments"]["text"])  # hello
```

The SDK bundles the native library and exposes tool-call parsing, scripted mock execution and recovery validation. Loading it runs code in the current process. The experimental Linux worker requires separate host configuration. See [review scope and limits](https://github.com/AHines214/Quanta/blob/v0.1.0/docs/SANDBOX-THREAT-MODEL.md).

## Build from source

Use Rust 1.75 or later and Python 3.11 or later. Fetch dependencies once before running offline tests.

```bash
cargo fetch --locked
cargo build --release --locked --offline -p quanta-ffi
QUANTA_FFI_LIB="$PWD/target/release/libquanta_ffi.so" bash scripts/test.sh
```

Set `QUANTA_TEST_BWRAP` to a working Bubblewrap executable for the optional live tests on a compatible Linux system with a delegated systemd user session.

## Layout
- `crates/quanta-core`: Rust library, deterministic mock, tests and mock benchmark.
- `crates/quanta-ffi`: optional offline C-ABI `cdylib` (`libquanta_ffi.so`) backing `python/quanta_agent_sdk` (`ctypes` SDK; see `docs/PYO3-NOTES.md`).
- `python/quanta_reference`: standard-library Python reference, separate from `python/quanta_agent_sdk` and a future PyO3 SDK.
- `crates/quanta-core/tests/contract.txt`: shared test cases; `benchmarks/`: mock workloads and protocol; `docs/`: architecture, decisions, roadmap and progress.
## Verify from the repository root
- `bash scripts/test.sh`
- `PYTHONPATH=python python3 -m unittest discover -s python/tests -v`
- See `benchmarks/README.md` for the equivalent mock workloads and reporting requirements, and `docs/BENCHMARKS.md` / `scripts/run_benchmarks.py` for the controlled mock benchmark run.
The core does not interpret model values as shell commands. It is not a sandbox: a supplied Model is trusted code. `execute()` and `execute_with_tools()` stay pure in-memory; opt-in `execute_journaled` / `execute_with_tools_journaled` (`journaled`) add durable journaling on top of `journal`. Additional experimental modules include `sandbox` / `sandbox_tool` (Linux Bubblewrap/seccomp/cgroup isolation, Rust only), `orchestrator` (bounded concurrent batches), `provider` (model-independent `version: 1` HTTP/JSON adapter and pluggable `HttpTransport`; see `docs/PROVIDER-PROTOCOL.md`), and `telemetry` (bounded secret-free spans, JSONL export, and `summary_stats` percentiles). Live vendor adapters, a CLI and PyO3 bindings remain future work. See `docs/ARCHITECTURE.md` for limits.
## API sketch
Rust, inside a function in a crate depending on `quanta-core`:
```rust
use quanta_core::{execute, Decision, MockModel};
let mut model = MockModel::new(vec![Ok(Decision::Continue("thinking".into())), Ok(Decision::Finish("answer".into()))]);
let events = execute(&mut model, "task", 3);
```
Python, with `PYTHONPATH=python` from the repository root:
```python
from quanta_reference import Continue, Finish, MockModel, execute
model = MockModel([Continue("thinking"), Finish("answer")])
events = execute(model, "task", 3)
```
Both produce Started, Continued and Completed events. Real model implementations must implement the respective Model interface; they are trusted in-process code.
## Trusted registered handler sketch
The Python reference can register a host-supplied callback. This runs trusted code in-process; it is not isolation. With `PYTHONPATH=python`:
```python
from quanta_reference.tools import Field, RegisteredTools, ToolCall, ToolOutcome
tools = RegisteredTools()
tools.register("identity", {"text": Field("text", 64)}, Field("text", 64),
               lambda call: ToolOutcome(value=call.arguments["text"]))
assert tools.dispatch(ToolCall("identity", {"text": "hello"})) == ToolOutcome(value="hello")
```
`RegisteredTools` also implements the Rust `ToolDispatcher` interface; see `crates/quanta-core/tests/registered.rs` for a runnable example. Custom dispatchers bypass registry checks. See `docs/ARCHITECTURE.md` for limits.
## Experimental wire decoding
Rust exposes quanta_core::wire::parse_tool_call; Python exposes quanta_reference.wire.parse_tool_call. Both accept bytes and return a typed call or an error. Decoding does not enable a tool or authorize execution. See docs/WIRE-PROPOSAL.md for limits and tests.
## Experimental opt-in wire model bridge
`wire_model::WireModel` in Rust wraps a `WireSource`; Python has `WireModel` and `WireCall` in `quanta_reference.wire_model`. Only call bytes are decoded. Invalid wire terminates the run with a generic failure before dispatch. Continue and Finish pass through.
The bridge does not enable tools or authorize execution. The source and dispatcher are trusted in-process code. There is no isolation, timeout, total history limit or guarantee against allocation before parsing. Other Models and custom dispatchers can bypass this opt-in bridge.
Python sketch (with `PYTHONPATH=python`):
```python
from quanta_reference import MockModel, execute_with_tools
from quanta_reference.tools import ToolRegistry
from quanta_reference.wire_model import WireCall, WireModel
raw = b'{"version":1,"name":"echo","arguments":{"text":"hi"}}'
tools = ToolRegistry()
tools.enable("echo")
events = execute_with_tools(WireModel(MockModel([WireCall(raw)])), "task", 1, tools)
assert events[1].tool.outcome.value == "hi"
```
Rust equivalent and tests: `crates/quanta-core/tests/wire_model.rs`.
