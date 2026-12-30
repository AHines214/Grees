#!/usr/bin/env python3
"""Controlled alternating Rust vs Python benchmark runner for Quanta Phase 9.

Stdlib only. Does not compile binaries itself; pass a prebuilt release binary
via --rust-bin. Records environment metadata, alternating invocation order, raw
sample timings, and descriptive summary statistics.
"""
from __future__ import annotations

import argparse
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
from typing import Any

WORKLOADS = ("loop_basic", "loop_tools", "loop_telemetry")
REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_PYTHON_BENCH = REPO_ROOT / "benchmarks" / "bench_suite_python.py"
DEFAULT_OUTPUT = REPO_ROOT / "benchmarks" / "results" / "mock_latest.json"


def _run_text(cmd: list[str], cwd: Path | None = None) -> str | None:
    try:
        completed = subprocess.run(
            cmd,
            cwd=str(cwd) if cwd is not None else None,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if completed.returncode != 0:
        return None
    return completed.stdout.strip()


def _read_cpu_model() -> str:
    cpuinfo = Path("/proc/cpuinfo")
    if not cpuinfo.exists():
        return "unknown"
    try:
        for line in cpuinfo.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.lower().startswith("model name"):
                _, _, value = line.partition(":")
                cleaned = value.strip()
                if cleaned:
                    return cleaned
    except OSError:
        pass
    return "unknown"


def _read_memory_total_bytes() -> int | None:
    meminfo = Path("/proc/meminfo")
    if not meminfo.exists():
        return None
    try:
        for line in meminfo.read_text(encoding="utf-8", errors="replace").splitlines():
            if line.startswith("MemTotal:"):
                parts = line.split()
                if len(parts) >= 2 and parts[1].isdigit():
                    return int(parts[1]) * 1024
    except OSError:
        pass
    return None


def _read_virtualization_note() -> str:
    version_path = Path("/proc/version")
    if not version_path.exists():
        return "unknown"
    try:
        text = version_path.read_text(encoding="utf-8", errors="replace").lower()
    except OSError:
        return "unknown"
    if "microsoft" in text or "wsl" in text:
        return "WSL"
    return "unknown"


def _read_loadavg() -> list[float] | None:
    try:
        return [round(v, 4) for v in os.getloadavg()]
    except (AttributeError, OSError):
        return None


def _collect_environment() -> dict[str, Any]:
    git_head = _run_text(["git", "rev-parse", "HEAD"], cwd=REPO_ROOT)
    git_status = _run_text(["git", "status", "--porcelain"], cwd=REPO_ROOT)
    return {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "git_head": git_head,
        "git_dirty": bool(git_status) if git_status is not None else None,
        "rustc_version": _run_text(["rustc", "--version"]),
        "cargo_version": _run_text(["cargo", "--version"]),
        "python_version": platform.python_version(),
        "os_platform": platform.platform(),
        "kernel": platform.release(),
        "machine": platform.machine(),
        "cpu_model": _read_cpu_model(),
        "cpu_count": os.cpu_count(),
        "memory_total_bytes": _read_memory_total_bytes(),
        "virtualization_note": _read_virtualization_note(),
        "loadavg_before": _read_loadavg(),
    }


def _nearest_rank(sorted_vals: list[int], quantile: float) -> int:
    idx = max(0, min(len(sorted_vals) - 1, math.ceil(quantile * len(sorted_vals)) - 1))
    return sorted_vals[idx]


def _summarize(samples_ns: list[int], iterations: int) -> dict[str, Any]:
    ordered = sorted(samples_ns)
    count = len(ordered)
    mean_ns = sum(ordered) / count
    median_ns = float(statistics.median(ordered))
    stdev_ns = statistics.stdev(ordered) if count >= 2 else 0.0
    rsd_pct = (stdev_ns / mean_ns) * 100.0 if mean_ns > 0 else 0.0
    return {
        "count": count,
        "min_ns": ordered[0],
        "max_ns": ordered[-1],
        "mean_ns": round(mean_ns, 2),
        "median_ns": round(median_ns, 2),
        "p95_ns": _nearest_rank(ordered, 0.95),
        "p99_ns": _nearest_rank(ordered, 0.99),
        "stdev_ns": round(stdev_ns, 2),
        "rsd_pct": round(rsd_pct, 4),
        "median_ns_per_op": round(median_ns / iterations, 2),
    }


def _invoke_suite(
    cmd: list[str],
    expected_language: str,
    expected_workload: str,
    warmup: int,
    iterations: int,
    samples: int,
    env: dict[str, str],
) -> list[int]:
    completed = subprocess.run(
        cmd,
        cwd=str(REPO_ROOT),
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        raise RuntimeError(
            f"{expected_language} benchmark {expected_workload} failed "
            f"(exit {completed.returncode}): {completed.stderr.strip()}"
        )
    stdout = completed.stdout.strip()
    try:
        data = json.loads(stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"invalid JSON from {expected_language} benchmark {expected_workload}: {exc}"
        ) from exc

    if (
        not isinstance(data, dict)
        or data.get("language") != expected_language
        or data.get("workload") != expected_workload
        or data.get("warmup") != warmup
        or data.get("iterations") != iterations
    ):
        raise RuntimeError(
            f"unexpected metadata from {expected_language} benchmark {expected_workload}: {data!r}"
        )

    raw_samples = data.get("samples_ns")
    if (
        not isinstance(raw_samples, list)
        or len(raw_samples) != samples
        or any(type(v) is not int or v < 0 for v in raw_samples)
    ):
        raise RuntimeError(
            f"invalid samples_ns from {expected_language} benchmark {expected_workload}"
        )
    return raw_samples


def _parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run controlled alternating Rust vs Python Quanta mock benchmarks.",
    )
    parser.add_argument("--rounds", type=int, default=5, help="Alternating rounds (default: 5)")
    parser.add_argument("--warmup", type=int, default=1000, help="Warmup iterations per run (default: 1000)")
    parser.add_argument("--iterations", type=int, default=10000, help="Timed iterations per sample (default: 10000)")
    parser.add_argument("--samples", type=int, default=5, help="Samples per invocation (default: 5)")
    parser.add_argument(
        "--rust-bin",
        type=Path,
        required=True,
        help="Path to prebuilt release bench_suite binary",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help=f"Output JSON path (default: {DEFAULT_OUTPUT})",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    if args.rounds < 1 or args.warmup < 0 or args.iterations < 1 or args.samples < 1:
        print("error: rounds/iterations/samples must be >= 1 and warmup >= 0", file=sys.stderr)
        return 2

    rust_bin: Path = args.rust_bin
    if not rust_bin.exists() or not rust_bin.is_file() or not os.access(rust_bin, os.X_OK):
        print(
            f"error: --rust-bin {rust_bin} does not exist or is not executable; "
            "build it first with: cargo build --release --locked --offline --example bench_suite",
            file=sys.stderr,
        )
        return 2

    if not DEFAULT_PYTHON_BENCH.exists():
        print(f"error: missing Python benchmark script: {DEFAULT_PYTHON_BENCH}", file=sys.stderr)
        return 2

    environment = _collect_environment()
    python_env = dict(os.environ)
    existing_pp = python_env.get("PYTHONPATH")
    py_dir = str(REPO_ROOT / "python")
    python_env["PYTHONPATH"] = f"{py_dir}{os.pathsep}{existing_pp}" if existing_pp else py_dir
    rust_env = dict(os.environ)

    invocations: list[dict[str, Any]] = []
    pooled: dict[tuple[str, str], list[int]] = {
        (workload, lang): [] for workload in WORKLOADS for lang in ("rust", "python")
    }

    for workload in WORKLOADS:
        for round_idx in range(args.rounds):
            order = ("rust", "python") if round_idx % 2 == 0 else ("python", "rust")
            for order_index, lang in enumerate(order):
                if lang == "rust":
                    cmd = [
                        str(rust_bin),
                        workload,
                        str(args.warmup),
                        str(args.iterations),
                        str(args.samples),
                    ]
                    env = rust_env
                else:
                    cmd = [
                        sys.executable,
                        str(DEFAULT_PYTHON_BENCH),
                        workload,
                        str(args.warmup),
                        str(args.iterations),
                        str(args.samples),
                    ]
                    env = python_env

                samples_ns = _invoke_suite(
                    cmd,
                    expected_language=lang,
                    expected_workload=workload,
                    warmup=args.warmup,
                    iterations=args.iterations,
                    samples=args.samples,
                    env=env,
                )
                pooled[(workload, lang)].extend(samples_ns)
                invocations.append(
                    {
                        "workload": workload,
                        "round": round_idx,
                        "order_index": order_index,
                        "language": lang,
                        "warmup": args.warmup,
                        "iterations": args.iterations,
                        "samples_ns": samples_ns,
                    }
                )

    environment["loadavg_after"] = _read_loadavg()

    summary: dict[str, Any] = {}
    for workload in WORKLOADS:
        rust_stats = _summarize(pooled[(workload, "rust")], args.iterations)
        py_stats = _summarize(pooled[(workload, "python")], args.iterations)
        ratio = (
            round(py_stats["median_ns"] / rust_stats["median_ns"], 4)
            if rust_stats["median_ns"] > 0
            else None
        )
        summary[workload] = {
            "rust": rust_stats,
            "python": py_stats,
            "python_to_rust_median_ratio": ratio,
        }

    report = {
        "schema_version": 1,
        "protocol": {
            "rounds": args.rounds,
            "warmup": args.warmup,
            "iterations": args.iterations,
            "samples_per_invocation": args.samples,
            "order": "even rounds rust->python; odd rounds python->rust",
        },
        "notes": (
            "In-process mock microbenchmarks only (no network LLM or sandbox). "
            "ToolRegistry setup for loop_tools and empty ToolRegistry creation for "
            "loop_telemetry happen once outside the timed loop in both languages. "
            "Ratios are descriptive for this host and run only."
        ),
        "environment": environment,
        "summary": summary,
        "invocations": invocations,
    }

    output_path: Path = args.output
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    print(f"Wrote benchmark report to {output_path}")
    for workload in WORKLOADS:
        entry = summary[workload]
        print(
            f"{workload}: rust median={entry['rust']['median_ns_per_op']} ns/op "
            f"(rsd={entry['rust']['rsd_pct']}%), "
            f"python median={entry['python']['median_ns_per_op']} ns/op "
            f"(rsd={entry['python']['rsd_pct']}%), "
            f"py/rust={entry['python_to_rust_median_ratio']}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
