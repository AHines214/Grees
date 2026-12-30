# IPC serialization property checks

Run from the Quanta root on Linux with Rust nightly and cargo-fuzz. The fuzz workspace owns its lockfile and dependencies. The standard offline suite still uses the root workspace.

For the isolated WSL installation, use these exports in a dedicated shell.

```bash
export RUSTUP_HOME="$HOME/.cache/quanta-fuzz/rustup"
export CARGO_HOME="$HOME/.cache/quanta-fuzz/cargo"
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/.cache/quanta-fuzz/target"
export RUSTUP_TOOLCHAIN=nightly
export CARGO_BUILD_JOBS=2
```

With dependencies already cached, run a bounded campaign from an empty corpus.

```bash
corpus=$(mktemp -d)
CARGO_NET_OFFLINE=true cargo fuzz run ipc_roundtrip "$corpus" -- -runs=100000 -max_len=768 -seed=11001 -print_final_stats=1
```

The generator turns each input into a typed request with text, signed integer and boolean fields. It checks the decoded request against the original and compares a typed success reply and a known error reply against their expected results. It only feeds serialized valid messages to the codecs. The target runs in process without launching any worker. The separate sandbox_tool tests cover malformed fixtures, byte limits and live worker behavior.

The seed and input cap specify the campaign. Counts of coverage features or retained inputs can vary with instrumentation and the toolchain.
