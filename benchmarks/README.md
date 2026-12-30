# Mock benchmark protocol
First run both test suites. From the repository root:
- Rust: `cargo run --release --offline -p quanta-core --example mock_bench`
- Python: `PYTHONPATH=python python3 benchmarks/mock_python.py`
Each operation constructs a fresh scripted mock with Continue("thinking") and Finish("answer"), input "task" and a budget of 3. Preflight checks behavior. Model construction, event allocation and destruction are timed; startup and compilation are not.
Each program warms up for 1,000 operations and prints monotonic elapsed nanoseconds for five samples of 10,000 operations. Preserve every raw sample. Repeat and alternate order on the same machine; record source revision or hashes, runtime/compiler versions, OS, CPU, affinity, power settings, virtualization and background load. Report variability and limitations.
Python uses normal CPython allocation and GC, and copies history into a tuple; Rust borrows a slice and uses a release build. This measures these implementations, not language speed in isolation. The seven shared cases test selected semantics, not all behavior.
This is an in-process mock microbenchmark, not a live API, memory, concurrency, sandbox or end-to-end benchmark. Smoke runs completed, but no controlled comparative result is reported. Criterion or pyperf could improve statistical rigor later at added dependency cost. Do not extrapolate or claim a winner without a documented study.
