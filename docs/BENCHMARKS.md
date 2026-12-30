# Mock Benchmarks (Phase 9)

Raw dataset: [`benchmarks/results/mock_latest.json`](../benchmarks/results/mock_latest.json) (`schema_version: 1`).

These are **in-process mock microbenchmarks only** (no network LLM, no sandbox launch, no persistence I/O). Numbers and ratios describe this specific host, toolchain, and run — they are not projections for live agent workloads or language speed in isolation.

## Environment

| Field | Value |
| --- | --- |
| `timestamp_utc` | `2026-12-29T22:57:34.640240+00:00` |
| `git_head` | `74510a3ba3c098610bd67ef448c55c9936ec6857` (`git_dirty: true`) |
| `rustc_version` | `rustc 1.75.0 (82e1608df 2023-12-21) (built from a source tarball)` |
| `cargo_version` | `cargo 1.75.0` |
| `python_version` | `3.12.3` |
| `os_platform` | `Linux-6.18.58.1-microsoft-standard-WSL2-x86_64-with-glibc2.39` |
| `kernel` | `6.18.58.1-microsoft-standard-WSL2` |
| `machine` | `x86_64` |
| `cpu_model` | `AMD Ryzen 3 5300U with Radeon Graphics` |
| `cpu_count` | `8` |
| `memory_total_bytes` | `3749355520` |
| `virtualization_note` | `WSL` |
| `loadavg_before` | `[1.1167, 0.7173, 0.5347]` |
| `loadavg_after` | `[1.1567, 0.7529, 0.5513]` |

## Reproduce

From the repository root (with the Rust toolchain on `PATH`):

```sh
CARGO_TARGET_DIR="$HOME/.cache/quanta-target" cargo build --release --locked --offline --example bench_suite
PYTHONPATH=python python3 scripts/run_benchmarks.py \
  --rounds 5 \
  --warmup 1000 \
  --iterations 10000 \
  --samples 5 \
  --rust-bin "$HOME/.cache/quanta-target/release/examples/bench_suite" \
  --output benchmarks/results/mock_latest.json
```

## Protocol

- **Workloads**:
  - `loop_basic`: fresh `MockModel([Continue("thinking"), Finish("answer")])`, `execute(..., "task", 3)`.
  - `loop_tools`: `ToolRegistry` with `add` and `echo` enabled once **outside** the timed loop in both languages; each op constructs a fresh `MockModel([add(19, 23), echo("hello"), Finish("done")])` and calls `execute_with_tools(..., "task", 4, registry)`.
  - `loop_telemetry`: empty `ToolRegistry` created once **outside** the timed loop; each op constructs a fresh `MockModel([Continue("thinking"), Finish("answer")])`, a fresh `TelemetryCollector("bench", 16)`, and calls `execute_with_telemetry(..., "task", 3, registry, collector)`.
- **Sampling**: 5 alternating rounds (`even` rounds: `rust -> python`; `odd` rounds: `python -> rust`) × 5 samples per invocation × 10,000 iterations per sample, preceded by 1,000 warmup iterations = **25 raw samples per `(workload, language)`**.
- **Timers**: monotonic `std::time::Instant` (Rust, with `std::hint::black_box`) and `time.perf_counter_ns()` (Python).

## Summary (`n = 25` samples per cell; each sample = 10,000 iterations)

| Workload | Language | Median `ns/op` | Median `ns` (10k ops) | Min `ns` | Max `ns` | p95 `ns` | p99 `ns` | RSD `%` | `python_to_rust_median_ratio` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `loop_basic` | Rust | `293.66` | `2936562.0` | `2812607` | `3402649` | `3325346` | `3402649` | `4.5631` | `27.3277` |
| `loop_basic` | Python | `8024.95` | `80249457.0` | `79334784` | `87815693` | `86101227` | `87815693` | `2.7355` | — |
| `loop_tools` | Rust | `908.6` | `9086027.0` | `8872501` | `9738598` | `9674105` | `9738598` | `2.4813` | `23.2685` |
| `loop_tools` | Python | `21141.85` | `211418549.0` | `207650186` | `234006245` | `220884771` | `234006245` | `2.6259` | — |
| `loop_telemetry` | Rust | `1132.69` | `11326937.0` | `10976777` | `12140408` | `11956469` | `12140408` | `2.6154` | `20.8603` |
| `loop_telemetry` | Python | `23628.34` | `236283431.0` | `229774623` | `261104615` | `256053684` | `261104615` | `3.3642` | — |

Additional raw statistics (`mean_ns`, `stdev_ns`, and all 30 invocation records with `round`, `order_index`, and `samples_ns`) are stored in `benchmarks/results/mock_latest.json`.

## Limitations

- Measures **in-process mock loops only** — excludes live API/network latency, serialization over HTTP, Bubblewrap/seccomp/cgroup launch overhead, journal `fsync` cost, concurrency scaling, and memory/RSS usage.
- Implementation shapes differ intentionally: the compiled Rust release binary borrows event slices, while the pure-stdlib CPython 3.12 reference uses garbage collection and copies history tuples on each step. The reported ratios reflect these implementations on this host, not language speed in general.
- Ran under WSL2 virtualization with no CPU pinning or frequency-scaling lock; host `loadavg` ranged from `1.1167` before to `1.1567` after (`1m` average).
- Working tree had `git_dirty: true` when the benchmark executed (before committing the Phase 8/9 files).
- Live API benchmarks must be kept separate; Criterion or `pyperf` could tighten statistical methodology in future work.
