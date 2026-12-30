#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
echo "Rust: $(rustc --version)"
echo "Cargo: $(cargo --version)"
echo "Python: $(python3 --version)"
cargo test --workspace --locked --offline
PYTHONPATH="$PWD/python${PYTHONPATH:+:$PYTHONPATH}" python3 -m unittest discover -s python/tests -v
cargo build --locked --offline --example wire_probe
PYTHONPATH="$PWD/python${PYTHONPATH:+:$PYTHONPATH}" python3 scripts/diff_wire.py "${CARGO_TARGET_DIR:-target}/debug/examples/wire_probe"
python3 scripts/diff_recovery.py
cargo build --locked --offline --example journal_probe
PYTHONPATH="$PWD/python${PYTHONPATH:+:$PYTHONPATH}" python3 scripts/diff_journal.py "${CARGO_TARGET_DIR:-target}/debug/examples/journal_probe"
