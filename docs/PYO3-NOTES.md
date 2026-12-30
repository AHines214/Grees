# PyO3 and Maturin Packaging Notes (Phase 10)

## Why Phase 10 Ships an Offline `cdylib` + `ctypes` SDK First

The original Phase 10 WSL2 environment is verified offline with:
- `rustc 1.75.0` / `cargo 1.75.0`
- `Python 3.12.3` with `python3-dev 3.12.3-0ubuntu2.1` (`Python.h` and `python3-config` installed)
- Zero `pyo3*` or `maturin*` crates in `$HOME/.cargo/registry/cache/`
- No `maturin`, `pyo3`, `cffi`, or `cython` installed in Python (and no `.deb` packages cached in `/var/cache/apt/archives`)

Because `rustc --crate-type=cdylib` and Python stdlib `ctypes` work completely offline with **zero new Cargo or Python dependencies**, Phase 10 delivers:
- `crates/quanta-ffi`: minimal, panic-safe (`catch_unwind`), caller-owned-buffer C-ABI `cdylib` reusing `quanta-core`
- `python/quanta_agent_sdk`: stdlib `ctypes` wrapper (`QuantaCore`, `QuantaFfiError`) separate from the pure-Python `quanta_reference` suite

## Requirements for a Future PyO3 + Maturin Wheel Backend

When network access and new dependencies are explicitly approved:

1. **MSRV constraint (Rust 1.75.0)**:
   - PyO3 `0.21`–`0.22` support Rust `1.75.0` and Python `3.12`.
   - PyO3 `0.23+` requires a newer Rust toolchain (upgrade `rustc` or pin PyO3 `<= 0.22`).
   - Ubuntu Noble's apt package `librust-pyo3-dev 0.20.2-2` is older than ideal for Python `3.12+`.
2. **Build tooling**:
   - Install `maturin` (e.g., pinned in a dedicated virtualenv or CI image) and add `pyproject.toml` with `[build-system] requires = ["maturin>=1.5,<2"]`.
   - Keep `crates/quanta-ffi` (or a new `crates/quanta-py` member) isolated from `crates/quanta-core` so the core library stays free of Python linking dependencies.
3. **Security & ABI parity**:
   - Preserve the same strict validation, input caps, zero raw secret leakage in errors, and fail-closed behavior already tested in `python/tests/test_sdk_ffi.py`.
   - Keep `python/quanta_reference/` pure Python as the independent differential oracle.
   - Note that in-process Python extensions (both `ctypes` and PyO3) share the host process and do NOT provide sandboxing or isolation.
