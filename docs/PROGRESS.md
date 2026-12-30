# Grees development log

Grees is the release name. The historical entries below refer to Quanta and Aegis. For current instructions use the root README.

## Phase 12 Grees v0.1.0

The Rust core and installed Python distribution use grees. The FFI crate is grees-ffi. The SDK loads libgrees_ffi.so through GreesCore. Use GREES_FFI_LIB for an explicit path and GREES_TEST_BWRAP for live sandbox tests.

The renamed checkout passed 95 Rust tests and 82 Python tests on WSL2 with Rust 1.75.0 and Python 3.12.3, including all four live sandbox checks. Wire parity matched 4,979 cases and recovery parity matched 113,825 sequences. Both journal checks passed. Strict Twine checks passed for the source archive and manylinux_2_34_x86_64 wheel. A fresh environment loaded the bundled library and passed all six SDK tests.

## Quanta development log

## Phase 12 experimental preview v0.1.0

Quanta is the public name for the project developed as Aegis. The historical entries below use the original module names, paths and private development commit IDs. Use the root README for current setup. The earlier AI assessment applies to the pre-rename snapshot. This preview is for trusted local work.

The Quanta snapshot passed 95 Rust tests including four live sandbox checks and 82 Python tests with the release C ABI library on x86_64 WSL2. Rust/Cargo 1.75.0 and Python 3.12.3 matched 4,979 wire and 113,825 recovery cases. Journal parity and abrupt-exit recovery passed.

The core package built from its crate archive. The Python source distribution and wheel passed strict Twine checks. Auditwheel selected manylinux_2_34_x86_64. A clean Python 3.12 virtual environment loaded the native library from the installed wheel and passed six SDK tests with no explicit library override.

## Historical development notes

## 2026-12-29
Read the Aegis Development Plan. Initialized a local Git repository; no commit or publication. Implemented a minimal Rust loop, independent Python reference, scripted mocks, shared golden cases and mock benchmarks.
On Ubuntu 24.04.5 WSL2 with Python 3.12.3 and Git 2.43.0, official Ubuntu Rust 1.75.0 and Cargo 1.75.0 packages were unpacked under the user home with approval. They are enabled in the current shell, not installed system-wide or permanently on PATH.
`cargo test --workspace --offline` passed six Rust unit tests and zero doctests. `PYTHONPATH=python python3 -m unittest discover -s python/tests -v` passed four tests, including seven shared cases. The tests were rerun after moving the fixture into the crate.
Both mock benchmark programs completed exploratory smoke runs and printed five raw samples. Environment and load were not controlled or recorded sufficiently for a comparative claim; no performance conclusion is asserted.
Next: broaden parity and edge-case coverage, automate CI and controlled repeated measurements. Tool execution, isolation, durable state, live adapters, bindings, packaging and release are not implemented.

### Reusing this WSL toolchain
On this machine, the extracted packages are not on the default PATH. In a fresh WSL shell, from the repository root:
```sh
export PATH="$HOME/.local/share/aegis-toolchain/root/usr/bin:$PATH"
export LD_LIBRARY_PATH="$HOME/.local/share/aegis-toolchain/root/usr/lib/x86_64-linux-gnu"
CARGO_TARGET_DIR="$HOME/.cache/aegis-target" cargo test --workspace --offline
```
These exports affect the current shell and children, not future shells. The command was rerun successfully with a clean environment using these paths. Other systems should use their own Rust installation.

### Phase 3 starter and test gate
Added typed in-process echo and signed-i64 add calls in Rust and the independent Python reference. Both registries start empty; only named built-ins can be enabled. Unknown or disabled calls fail, arguments are checked, echo is limited to 4096 UTF-8 bytes, and addition is checked for overflow. Tool outcomes enter history and consume a model step. No command execution or isolation is provided.
On Ubuntu 24.04.5 WSL2, Rust/Cargo 1.75.0 and Python 3.12.3, bash scripts/test.sh passed 9 Rust tests (6 unit, 3 integration) and 7 Python tests. The suites include shared tool cases, boundary checks, result history and step-budget behavior. These are local results, not proof of production security or complete parity.
Added a local test script and a draft GitHub Actions workflow using a pinned checkout action and Ubuntu 24.04 runner. The workflow has not run on GitHub; runner toolchain versions may change. Cargo.lock must accompany the repository for --locked. No commit or publication has occurred.
Phase 3 remains in progress: general versioned schemas, parser limits, general per-tool result schemas and broader differential/adversarial tests remain. Phase 4 isolation is not implemented or validated. Do not run untrusted code or treat this harness as a sandbox.
### Phase 3: trusted registration increment
Added a trusted dispatcher interface and an explicit in-memory registry with required scalar schemas in Rust and Python. Custom dispatchers bypass registry validation; registered handlers run synchronously in-process. No sandbox, wire parser or output validation was added.
On Ubuntu 24.04.5 WSL2 with Rust/Cargo 1.75.0 and Python 3.12.3, `bash scripts/test.sh` passed 11 Rust tests and 10 Python tests. Registry tests cover unknown names, duplicate and invalid registration, missing/extra/wrong fields, UTF-8 byte boundaries, non-invocation on rejection and a Python handler exception. These selected local tests are not proof of security or full cross-language parity. CI remains unverified on GitHub.
Phase 3 remains in progress. Versioned wire schemas, bounded parsing, per-tool result schemas and broader differential/adversarial tests remain before the next phase gate. Phase 4 isolation has not been implemented or validated.
### Phase 3: returned scalar boundary
RegisteredTools now checks results after the trusted handler returns: Rust rejects text over 4096 UTF-8 bytes, while Python validates ToolOutcome shape, scalar types, i64 range, UTF-8 and the same byte cap. Invalid results become InvalidResult. These checks do not prevent allocation or side effects and do not apply to arbitrary custom dispatchers.
On the same WSL2 toolchain, `bash scripts/test.sh` passed 12 Rust tests and 11 Python tests, including output boundary and malformed Python outcome cases. CI was not run on GitHub. The draft `docs/WIRE-PROPOSAL.md` describes an unimplemented bounded JSON envelope and proposed tests; Phase 3 is still in progress.
### Experimental wire decoder
With approval, pinned and fetched serde 1.0.203 and serde_json 1.0.117 from crates.io. Added independent bounded JSON decoders in Rust and Python, shared adversarial fixtures, boundary tests and decode-to-registry checks. The decoder is not automatically connected to model responses and is not isolation or authorization.
On Ubuntu 24.04.5 WSL2 with Rust/Cargo 1.75.0 and Python 3.12.3, bash scripts/test.sh passed 16 Rust tests and 15 Python tests with locked offline dependencies. CI has not run on GitHub. These selected cases do not establish exhaustive parity or security. Phase 3 remains in progress; broader differential and malformed-input testing and a reviewed execution boundary remain.

### Phase 3 result schemas and differential gate
RegisteredTools now requires a per-tool scalar success-result Field in Rust and Python. Mismatched type or UTF-8 byte bound returns InvalidResult after the handler returns; known errors pass through. This deliberately breaks the experimental registration signature. The schema is not a sandbox, cannot undo side effects or bound handler allocation/time, and custom dispatchers bypass it.
On Ubuntu 24.04.5 WSL with Rust/Cargo 1.75.0 and Python 3.12.3, CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh passed 17 Rust and 16 Python tests and matched 1,723 deterministic wire inputs. Before this change the same script also passed with the default target path. The differential check is a smoke test, not fuzzing or a security proof. CI has not run on GitHub. Phase 3 remains in progress; Phase 4 isolation is not implemented.

### Phase 4 local feasibility smoke
On WSL2 Linux 6.18.58.1, /usr/bin/unshare ran `true` in user+mount+PID namespaces and separately user+network namespaces with exit 0. The cgroup v2 controllers file listed cpuset cpu io memory hugetlb pids rdma; `test -w /sys/fs/cgroup` returned 1, and the probe process reported Seccomp: 0. This checks neither delegated cgroups nor actual resource or syscall enforcement. It is not a sandbox or a security test, and other environments may differ. No system settings were changed.
## Wire bridge and broader differential smoke
Added an opt-in Rust and Python model bridge from versioned call bytes to the typed loop. Malformed calls fail with a generic terminal event before dispatch; valid calls still require explicit dispatcher policy. This does not contain handlers.
On WSL Ubuntu 24.04.5, `CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh` passed 19 Rust and 19 Python tests and matched 4,979 fixture, generated and seeded mutated wire inputs. This is deterministic smoke testing, not fuzzing or a security proof.
Phase 3 remains experimental and Phase 4 remains unimplemented. CI has not run; no commit or publication.
## Typed input validation and recovery design
Added Python regression tests for surrogate rejection at ToolCall construction and i64 boundaries. On WSL Ubuntu 24.04.5, CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh passed 19 Rust and 21 Python tests and matched 4,979 differential wire cases. This is smoke testing, not fuzzing or a security proof.
Added docs/PERSISTENCE-DESIGN.md as a Phase 5 draft, including indeterminate side effects and recovery gates. No persistence backend or recovery is implemented. Phase 4 remains unimplemented; Phase 3 remains experimental. CI has not run, and nothing was committed or published.

## Recovery transition prerequisite
Added experimental pure Rust and Python order/budget validators for trusted decoded record sequences. A pending intent is indeterminate; the validator never dispatches or authorizes resumption.
There is no storage, codec, payload integrity check, authoritative tail detection, recovery policy or replay. Phase 5 is not complete; the two implementations have selected tests, not a shared parity gate.
On WSL Ubuntu 24.04.5, CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh passed 22 Rust and 23 Python tests and matched 4,979 wire inputs. CI has not run.
## Recovery comparison smoke
Shared 21-case fixtures and a generated Rust/Python comparison were added to scripts/test.sh.
It compares 113,825 sequences including duplicates, with tails of up to three records over seven kinds and values 0, 1, 2 and u32 max, alone or prefixed by four Started budgets. Agreement is not independent correctness or coverage of all histories.
On WSL Ubuntu 24.04.5, Rust/Cargo 1.75 and Python 3.12.3, the full test script passed 23 Rust and 24 Python tests.
It also matched 4,979 wire inputs and 113,825 recovery sequences. CI has not run.
Phase 5 has no durable backend, codec, integrity or tail detection, recovery authorization, replay or crash tests.
The validator does not dispatch or authorize resumption. Phase 4 isolation remains unimplemented.
## Delegated cgroup v2 feasibility (2026-12-29)
The earlier root-writability probe did not test systemd user delegation. On this WSL Ubuntu 24.04.5 installation, a transient delegated user scope supplied writable cpu, memory and pids controls without host configuration changes. `bash scripts/cgroup-smoke.sh` passed: pids denial and event increment, CPU throttling, and a controlled 64 MiB memory OOM kill. The scope was inactive and its directory absent afterward. See CGROUP-TEST.md for prerequisites, exact observation, and limitations.
This is an environment smoke test, not a sandbox backend or isolation validation. Phase 4 remains unimplemented. No CI run, commit, package install or publication in this step.

## Bubblewrap and seccomp feasibility probes (2026-12-29)
Using the locally unpacked Bubblewrap 0.9.0-1ubuntu0.3 executable at `$HOME/.cache/aegis-bwrap/root/usr/bin/bwrap` (no host config change or sudo install):
- `BWRAP=$HOME/.cache/aegis-bwrap/root/usr/bin/bwrap bash scripts/bwrap-smoke.sh` passed (`namespace/mount/environment smoke passed`).
- `BWRAP=$HOME/.cache/aegis-bwrap/root/usr/bin/bwrap python3 scripts/seccomp-bwrap-smoke.py` passed (`seccomp transport smoke passed; default-allow probe is not a policy`), printing `bwrap: Invalid seccomp data, must be multiple of 8` for the malformed filter case.
See `docs/BWRAP-TEST.md` for prerequisites and limitations. These are feasibility probes, not a sandbox policy or security proof.

## Phase 4 experimental Bubblewrap launcher (2026-12-29)
Added `crates/aegis-core/src/sandbox.rs` (zero new dependencies, no `unsafe`, Rust 1.75.0 compatible) with a validated `SandboxPolicy`, pure `build_bwrap_args`, and fail-closed `run_bwrap`. It enforces user/mount/PID/network/IPC/UTS/cgroup namespaces, `--disable-userns`, `--assert-userns-disabled`, `--new-session`, `--die-with-parent`, `--clearenv`, host `env_clear()`, explicit `--ro-bind`/`--symlink`/`--setenv`, bounded `--size` `/tmp` tmpfs, wall-clock timeout with kill/reap, and concurrent bounded stdout/stderr readers. It is not wired into `execute()` or `ToolRegistry`, never falls back to direct execution, and must not run untrusted code.
On Ubuntu 24.04.5 WSL2 with Rust/Cargo 1.75.0 and Python 3.12.3:
- `CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh` passed 27 Rust test entries (6 unit, 21 integration across 6 test binaries; note `live_bwrap_isolation_and_bounds` returns early without `AEGIS_TEST_BWRAP`), 24 Python tests, 4,979 wire differential cases, and 113,825 recovery differential sequences.
- `AEGIS_TEST_BWRAP=$HOME/.cache/aegis-bwrap/root/usr/bin/bwrap cargo test --workspace --locked --offline --test sandbox -- --nocapture` passed all 4 tests in 0.64s, actually exercising namespace/mount/env/network/CapEff=0/nested-unshare isolation, timeout termination, stdout/stderr flood caps, non-zero exit code propagation, and `/tmp` tmpfs `ENOSPC` enforcement.
Remaining Phase 4 gates: scoped default-deny seccomp BPF policy and safe FD transport, delegated cgroup v2 (`cpu`/`memory`/`pids`) race-free placement, explicit descendant cleanup/crash recovery, independent security review, and IPC fuzzing. CI has not run; no commit or publication.

## Phase 4 default-deny seccomp BPF and pre-exec cgroup v2 scope (2026-12-29)
Extended `crates/aegis-core/src/sandbox.rs` (zero new dependencies, Rust 1.75.0 compatible) with:
- Pure-Rust classic BPF generator `build_seccomp_bpf` for `x86_64`: checks `AUDIT_ARCH_X86_64` (`SECCOMP_RET_KILL_PROCESS` on mismatch), allows only an explicit sorted/deduplicated allowlist, and defaults to `SECCOMP_RET_ERRNO | EPERM`. `SeccompPolicy::ComputeNoNetNoSpawn` excludes networking, spawning (`fork`/`vfork`/`clone`/`clone3`), namespaces/mounts (`unshare`/`setns`/`mount`), `ptrace`, `bpf`, and `io_uring_setup`. Note: `unlink` (87) and `clock_nanosleep` (230) were added after live Python 3.12 probe runs hit `EPERM`.
- Anonymous unlinked BPF temp file written per launch and passed to `bwrap --seccomp <fd>` using one minimal `unsafe` `fcntl(fd, F_SETFD, 0)` call inside `pre_exec`.
- Optional `CgroupLimits` placed pre-exec via `systemd-run --user --scope --quiet --unit=aegis-sbx-<pid>-<seq>.scope -p MemoryMax=... -p MemorySwapMax=0 -p CPUQuota=...% -p TasksMax=... --`, forwarding only `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` to `systemd-run` (still stripped by `bwrap --clearenv`), and invoking best-effort `systemctl --user stop <unit>` on timeout/output overflow.
On Ubuntu 24.04.5 WSL2 (kernel 6.18.58.1), Rust/Cargo 1.75.0, Python 3.12.3, Bubblewrap 0.9.0-1ubuntu0.3:
- `CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh` passed 30 Rust test entries (6 unit, 24 integration across 6 test binaries; the 2 `live_*` tests in `tests/sandbox.rs` return early without `AEGIS_TEST_BWRAP`), 24 Python tests, 4,979 wire differential cases, and 113,825 recovery differential sequences.
- `AEGIS_TEST_BWRAP=$HOME/.cache/aegis-bwrap/root/usr/bin/bwrap cargo test --workspace --locked --offline --test sandbox -- --nocapture` passed all 7 tests in 0.75s, verifying `Seccomp: 2`, `CapEff: 0`, zero leaked `bpf`/`aegis-seccomp` FDs, `HOME`/`XDG_RUNTIME_DIR`/`DBUS_SESSION_BUS_ADDRESS` absence, `EPERM` on all 11 denied syscalls, tmpfs compute/unlink, OOM SIGKILL (`137` or `None`) of a 128 MiB allocation under `MemoryMax=64 MiB`, and timeout kill/scope teardown.
Remaining Phase 4 gates: integrate an explicit opt-in sandboxed tool/IPC runner (with bounded request/response framing), host crash recovery/orphan-scope cleanup, non-x86_64/non-systemd fallback errors across platforms, IPC fuzzing, and independent security review. Still not wired into `execute()`, not production-ready, CI unrun, and no commit or publication.

## Phase 4 bounded IPC sandboxed tool dispatcher (2026-12-29)
Extended `crates/aegis-core/src/sandbox.rs` with bounded `stdin_bytes` piping (capped at 16 KiB, written on a dedicated thread so slow/early-exiting children cannot deadlock) and best-effort `systemctl --user reset-failed <unit>` cleanup after nonzero exit, timeout, or output overflow.
Added `crates/aegis-core/src/sandbox_tool.rs` (zero new dependencies, Rust 1.75.0 compatible) with:
- `encode_tool_call` (canonical version-1 JSON, capped at `MAX_WIRE_BYTES = 16384`, round-trips through `wire::parse_tool_call`).
- `parse_tool_result` (strict version-1 response envelope, capped at `MAX_RESULT_BYTES = 8192`, exact keys, no duplicate keys/floats/null/arrays/objects/trailing bytes/invalid UTF-8, per-tool `Field` type and UTF-8 byte cap validation).
- `SandboxedToolDispatcher` implementing `ToolDispatcher` for `execute_with_tools`. Registration is explicit, rejects `SeccompPolicy::Disabled`, validates schema/names/policy up front without spawning, passes requests over stdin (never argv), caps stdout at 8 KiB, and maps any launch/timeout/OOM/overflow/decode failure to `Err(ToolError::InvalidResult)` without leaking raw stderr or falling back in-process.
On Ubuntu 24.04.5 WSL2 (kernel 6.18.58.1), Rust/Cargo 1.75.0, Python 3.12.3, Bubblewrap 0.9.0-1ubuntu0.3:
- `CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh` passed 34 Rust test entries (6 unit, 28 integration across 7 test binaries; the 3 `live_*` tests return early without `AEGIS_TEST_BWRAP`), 24 Python tests, 4,979 wire differential cases, and 113,825 recovery differential sequences.
- `AEGIS_TEST_BWRAP=$HOME/.cache/aegis-bwrap/root/usr/bin/bwrap cargo test --workspace --locked --offline --test sandbox --test sandbox_tool -- --nocapture` passed `sandbox` (7/7 in 0.84s) and `sandbox_tool` (4/4 in 1.26s), covering `execute_with_tools` calling a sandboxed `add` worker (valid `42` and typed `Overflow`), pre-launch rejection of unknown tools and bad args, and `InvalidResult` containment for `socket()`, stdout flooding, wrong-type JSON, timeout, and 128 MiB OOM under `MemoryMax=64 MiB`.
- Cleanup check confirmed no `/tmp/aegis-seccomp-*` files and `0 loaded units listed` for `aegis-sbx-*` even after OOM and timeout kills.
Remaining Phase 4 gates: host crash recovery / orphan-scope reaper, non-`x86_64` / non-systemd platform coverage, IPC fuzzing, and independent security review. Not wired into `execute()`, not production-ready, CI unrun, and no commit or publication.

## Phase 5 crash-safe append-only journal (2026-12-29)
Implemented matching framed append-only journals in Rust (`crates/aegis-core/src/journal.rs`, zero new dependencies, Rust 1.75.0 compatible) and Python (`python/aegis_reference/journal.py`, stdlib only) with byte-for-byte identical framing:
`[magic "AEGJ": 4B][version: u16 LE = 1][seq: u64 LE][payload_len: u32 LE][canonical JSON][crc32 IEEE: u32 LE]`.
Features: atomic `.lock` single-writer fencing (stale lockfiles after `SIGKILL`/power loss require explicit inspection), `fsync`/`sync_all` before acknowledgement, parent directory sync on creation, contiguous `seq`, uniform `run_id`, strict `version: 1` payload validation (no duplicate keys/floats/extra fields, `MAX_PAYLOAD_BYTES = 16 KiB`, `MAX_FRAMES = 10_000`), matching `intent_id` across `ToolIntent`/`ToolOutcome`, terminal-run append rejection, `recovery::validate` transition checks, and explicit `reconcile_unknown(step, intent_id)`. Never auto-retries or dispatches on recovery.
Added `crates/aegis-core/tests/journal.rs`, `python/tests/test_journal.py`, `crates/aegis-core/examples/journal_probe.rs`, and `scripts/diff_journal.py` (wired into `scripts/test.sh`).
On Ubuntu 24.04.5 WSL2, Rust/Cargo 1.75.0, Python 3.12.3:
- `CARGO_TARGET_DIR=$HOME/.cache/aegis-target bash scripts/test.sh` passed 38 Rust test entries (6 unit, 32 integration across 8 binaries; the 3 `live_*` sandbox tests return early without `AEGIS_TEST_BWRAP`), 28 Python tests, 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
Remaining Phase 5 limits: no `execute()` durability hook yet, no encryption/confidentiality or tamper resistance against an attacker who can rewrite checksums, no stale-lock auto-recovery, and no real power-loss durability test. CI has not run; no commit or publication.

## Journaled execution wiring and Phase 6 bounded orchestration (2026-12-29)
- Opt-in journaled execution (`crates/aegis-core/src/journaled.rs`, `python/aegis_reference/journaled.py`): kept `execute()` and `execute_with_tools()` pure in-memory so callers opt into filesystem side effects and `.lock` lifecycle explicitly. Added `execute_journaled` and `execute_with_tools_journaled` (zero new dependencies, Rust 1.75.0 compatible, zero `unsafe`, Python stdlib only) to reject `max_steps > u32::MAX` before opening the journal, `fsync` `Started` before any model call, validate tool names and deterministic `intent_id = "{run_id}-step-{step}"` (rejecting invalid tool names and `intent_id > 64` bytes before dispatch), persist and `fsync` `ToolIntent` before `dispatch()`, and persist and `fsync` `ToolOutcome` after `dispatch()`. Both release `.lock` on return or exception.
- Phase 6 bounded concurrent orchestrators (`crates/aegis-core/src/orchestrator.rs`, `python/aegis_reference/orchestrator.py`): `MAX_CONCURRENCY = 64`, `MAX_TASKS = 1024`, unique ASCII `[a-zA-Z0-9_-]{1,64}` `run_id` validation, cooperative cancellation (tracking the wrapper's `cancelled` flag separately so a model returning `Err("cancelled")` / `ModelError("cancelled")` remains `Failed`), unwinding-only panic / exception isolation (`Panicked` / `CRASHED` without leaking exception message text), and deterministic output ordering by submission index. Built on `std::thread::scope` (Rust, zero `unsafe`) and `ThreadPoolExecutor` (Python, stdlib only).
- Verified results (Ubuntu 24.04.5 WSL2, rustc/cargo 1.75.0, Python 3.12.3):
  * `bash scripts/test.sh`: 59 Rust test entries passed (6 unit, 53 integration across 10 binaries; 3 `live_*` sandbox tests return early without `AEGIS_TEST_BWRAP`), 53 Python tests passed (0.567s), 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
  * Live sandbox tests with `AEGIS_TEST_BWRAP`: `sandbox` 7/7 passed (0.97s), `sandbox_tool` 4/4 passed (1.28s); cleanup check found zero `/tmp/aegis-seccomp-*` files and `0 loaded units` for `aegis-sbx-*`.
- Honest limits and review notes: orchestrators run tasks on shared host-process threads (not an async runtime, scheduler, fairness mechanism, or distributed runner), cancellation is cooperative only, and Rust panic isolation covers unwinding panics only. Both orchestrators emit `Failed` with `step: 0` on pre-cancelled, panicked, or crashed runs — acceptable in memory, but future `journaled` + `orchestrator` wiring must account for `recovery::validate` requiring `step >= 1` for `Failed`. Minor parity notes: `journaled.py`'s docstring omits mentioning `>64`-char `intent_id` rejection (enforced by `journal.py`, documented explicitly in `journaled.rs`), and an existing journal path raises `FileExistsError` in Python versus `JournalError::Io` in Rust (both fail closed without overwriting; existing `.lock` raises `JournalError` / `JournalError::Locked`). Encryption/redaction, stale-lock recovery policy, power-loss testing, CI execution, commits, and publication remain undone.

## Phases 3-6 hardening and integration (2026-12-29)
- Phase 3 (`python/tests/test_phase3_properties.py`): added deterministic seeded suite (`random.Random(20261229)`) covering >2,270 valid round-trip, targeted adversarial, and seeded mutation cases across `wire.parse_tool_call` and `RegisteredTools`.
- Phase 4 (`crates/aegis-core/src/sandbox.rs`, `crates/aegis-core/tests/sandbox.rs`): added `parse_aegis_scope_pid` (strictly matching canonical `aegis-sbx-<pid>-<seq>.scope`) and `reap_orphan_scopes` (minimal `XDG_RUNTIME_DIR` / `DBUS_SESSION_BUS_ADDRESS` env, dead-PID check via `/proc/<pid>`, stops/resets-failed only orphaned matching scopes, fails closed on invalid paths or non-Linux).
- Phase 5 (`crates/aegis-core/src/journal.rs`, `python/aegis_reference/journal.py`, `python/aegis_reference/journaled.py`): added opt-in `inspect_lock` and `break_stale_lock` while keeping `create`/`open_existing` strictly fail-closed; on Linux checks `/proc/<pid>`, on non-Linux treats valid PIDs conservatively as live; removes `.lock` only when stale or unreadable (Rust also syncs parent dir). Added tests confirming raw secret tool arguments/values/inputs are omitted from `.aegj` frames, and updated `journaled.py`'s docstring to document `>64`-char `intent_id` rejection before dispatch.
- Phase 6 (`crates/aegis-core/src/orchestrator.rs`, `python/aegis_reference/orchestrator.py`): added `run_batch_journaled` writing `<journal_dir>/<run_id>.aegj` per task via `execute_with_tools_journaled`, validating `journal_dir` even for empty batches, skipping journal creation on pre-cancelled tasks, isolating panics/crashes with `.lock` release, and never overwriting existing `.aegj` files (`run_batch` unchanged).
- Verified results (Ubuntu 24.04.5 WSL2, rustc/cargo 1.75.0, Python 3.12.3):
  * `bash scripts/test.sh`: exit 0; 70 Rust test entries passed (6 unit, 64 integration across 10 binaries; 3 `live_*` sandbox tests return early without `AEGIS_TEST_BWRAP`), 64 Python tests passed (1.291s), 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
  * Live sandbox tests with `AEGIS_TEST_BWRAP`: `sandbox` 9/9 passed (0.95s), `sandbox_tool` 4/4 passed (1.30s); cleanup check found zero `/tmp/aegis-seccomp-*` files and `0 loaded units` for `aegis-sbx-*`.
  * Zero new `unsafe` (only pre-existing `sandbox.rs` `pre_exec` `fcntl`), zero new dependencies, Rust 1.75.0 compatible, Python stdlib only.
- Non-blocking review notes & remaining external/future gates: `inspect_lock` -> `remove_file`/`unlink` is inherently non-atomic (advisory PID-lock TOCTOU; Rust calls `sync_parent_dir`, Python does not); `reap_orphan_scopes` ignores exit status from `systemctl stop` / `reset-failed` and still returns the unit name; on journal errors such as an existing `.aegj`, `run_batch_journaled` maps to `RunStatus::Failed` (with `journal_err.to_string()`) in Rust vs `RunStatus::CRASHED` (with `f"crashed: {type(exc).__name__}"`) in Python (both leave existing files untouched and release `.lock`); in-memory `Failed` events for pre-cancelled/panicked/crashed runs still use `step: 0` (not written to disk). Remaining external/optional future gates: independent security review, IPC fuzzing, real power-loss durability testing, non-`x86_64`/non-systemd coverage, encryption if payloads are ever logged, async/fairness/distributed scheduling, CI run, commit, and publication.

## Pre-Phase-7 checkpoint fixes (2026-12-29)
- `reap_orphan_scopes` (`crates/aegis-core/src/sandbox.rs`, `crates/aegis-core/tests/sandbox.rs`): now checks spawn and exit status of both `systemctl --user stop <unit>` (when active/stopping) and `systemctl --user reset-failed <unit>`, failing closed with `SandboxError::Io("failed to reap <unit>: ...")` and appending `<unit>` to the returned list only after reaping succeeds (covered via temporary fake `systemctl` scripts).
- `run_batch_journaled` (`python/aegis_reference/orchestrator.py`, `python/tests/test_orchestrator.py`): now maps `FileExistsError` to `RunStatus.FAILED` (`"journal already exists"`) and `JournalError` to `RunStatus.FAILED` (`"journal error"`) without leaking paths/details, matching Rust's `RunStatus::Failed`, while keeping unexpected non-journal exceptions as `RunStatus.CRASHED`.
- Verified results (Ubuntu 24.04.5 WSL2, rustc/cargo 1.75.0, Python 3.12.3):
  * `bash scripts/test.sh`: exit 0; 71 Rust test entries passed (6 unit, 65 integration across 10 binaries), 64 Python tests passed (1.379s), 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
  * Live sandbox tests with `AEGIS_TEST_BWRAP`: `sandbox` 10/10 passed (1.14s), `sandbox_tool` 4/4 passed (1.41s); zero `/tmp/aegis-seccomp-*` files, `0 loaded units` for `aegis-sbx-*`, zero stray `*.aegj` files, and no stray `*.lock` files outside `Cargo.lock` and gitignored `target/debug/incremental/*.lock`.

## Phase 7 model-independent provider adapter (2026-12-29)
- Recorded clean local root checkpoint commit `c1c4734` (`checkpoint: Aegis Phases 1-6 prototypes and tests`, 74 files, no push/remote).
- Added Rust `crates/aegis-core/src/provider.rs` (`ProviderConfig`, `ProviderError`, `HttpTransport`, `encode_request`, `decode_response`, `LoopbackHttpTransport`, `HttpModel`; zero new deps, zero `unsafe`, Rust 1.75.0 compatible) and `crates/aegis-core/tests/provider.rs` (6 tests). Exported `pub mod provider;` in `crates/aegis-core/src/lib.rs`.
- Added Python `python/aegis_reference/provider.py` (stdlib only; `ProviderConfig`, `ProviderError`, `HttpTransport`, `encode_request`, `decode_response`, `UrllibHttpTransport` with `ProxyHandler({})` + `_NoRedirectHandler`, `HttpModel`) and `python/tests/test_provider.py` (5 tests).
- Documented the shared `version: 1` contract in `docs/PROVIDER-PROTOCOL.md`.
- Verified results (Ubuntu 24.04.5 WSL2, rustc/cargo 1.75.0, Python 3.12.3):
  * `bash scripts/test.sh`: exit 0; 77 Rust test entries passed (6 unit, 71 integration across 11 binaries), 69 Python tests passed (1.924s), 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
  * Live sandbox tests with `AEGIS_TEST_BWRAP`: `sandbox` 10/10 passed (1.15s), `sandbox_tool` 4/4 passed (1.15s); zero `/tmp/aegis-seccomp-*` files and `0 loaded units` for `aegis-sbx-*`.
  * Zero new dependencies and zero new `unsafe`.
- Minor non-blocking parity notes: in Rust `LoopbackHttpTransport` attaches `Content-Type: application/json` (external Rust `HttpTransport` impls must attach it too), whereas Python's `HttpModel` passes both `Content-Type` and `Accept` in `headers`; content-free error strings use spaces in Rust `Display` (e.g., `"missing credential"`) vs snake_case in Python (e.g., `"missing_credential"`); Python `decode_response` checks `1 <= max_response_bytes <= MAX_BODY_BYTES` while Rust checks only `raw.len() > max_response_bytes`; `serde_json` accepts `-0` as `i64(0)` in Rust `StrictScalar` (matching `wire.rs`) while Python `wire._integer` rejects `-0`; and port validation timing differs (`ProviderConfig::validate` in Python vs `LoopbackHttpTransport` in Rust). No live vendor API calls have been run.

## Phase 8 observability and profiling (2026-12-29)
- Recorded local Phase 7 commit `74510a3` (`phase 7: model-independent provider adapter and protocol spec`, 11 files, no push/remote).
- Added Rust `crates/aegis-core/src/telemetry.rs` (exported in `lib.rs`, zero new deps, zero `unsafe`, Rust 1.75.0 compatible) with `crates/aegis-core/tests/telemetry.rs` (6 tests) and Python `python/aegis_reference/telemetry.py` (stdlib only) with `python/tests/test_telemetry.py` (6 tests). Both implement `TELEMETRY_VERSION = 1`, `MAX_SPANS = 10_000`, `MAX_LABEL_BYTES = 64`, `SpanKind` (`run`, `model_call`, `tool_dispatch`), `SpanRecord`, `RunMetrics`, `DurationSummary`, nearest-rank `summary_stats` (`p50`/`p95`/`p99`, integer mean, overflow-safe `u128` sum in Rust), `TelemetryCollector` (bounded span buffer with `spans_dropped` tracking while keeping aggregates exact), canonical `version: 1` JSONL export, and `execute_with_telemetry` using monotonic timers (`Instant::now` / `time.perf_counter_ns`) with strictly structural secret-free labels (invalid tool names scrubbed to `"invalid_tool_name"`).
- Verified results (Ubuntu 24.04.5 WSL2, rustc/cargo 1.75.0, Python 3.12.3):
  * `bash scripts/test.sh`: exit 0; 83 Rust test entries passed (6 unit, 77 integration across 12 binaries), 75 Python tests passed (2.005s), 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
  * Live sandbox tests with `AEGIS_TEST_BWRAP`: `sandbox` 10/10 passed (1.02s), `sandbox_tool` 4/4 passed (1.22s); zero `/tmp/aegis-seccomp-*` files and `0 loaded units` for `aegis-sbx-*`.
  * Zero new dependencies and zero new `unsafe`.
- Follow-up parity fix: updated `python/aegis_reference/telemetry.py` so `total_duration_ns` accumulates across `RUN` spans (`+= duration_ns`, matching Rust `saturating_add`) and `LimitReached` records `ok=False` on its `RUN` span (matching Rust); `python/tests/test_telemetry.py` re-ran 6/6 passed (0.004s; full Python suite was not re-run after this 2-line fix).
- Remaining minor differences: Python checks `outcome.error is None and outcome.value is not None` for `ToolDispatch` `ok` (stricter than Rust's `outcome.is_ok()`), and Python records a `RUN` span in `finally` on unexpected exceptions (`ok=False, label="exception"`) whereas Rust returns `Result` and does not catch panics. Memory/RSS profiling, OpenTelemetry exporters, and live tracing backends remain future work.

## Phase 9 controlled mock benchmarks (2026-12-29)
- Added `crates/aegis-core/examples/bench_suite.rs` (zero new deps, zero `unsafe`, Rust 1.75.0 compatible), `benchmarks/bench_suite_python.py` (stdlib only), and `scripts/run_benchmarks.py` (stdlib alternating runner with environment metadata and raw sample recording).
- Ran 5 alternating rounds × 5 samples × 10,000 iterations (1,000 warmup; `n = 25` samples per cell; `ToolRegistry` setup outside timed loop) on WSL2 (`AMD Ryzen 3 5300U with Radeon Graphics`, `rustc 1.75.0`, `Python 3.12.3`, `loadavg` `1.1167 -> 1.1567`, `git_head=74510a3`, `git_dirty=true`). Full metadata, raw samples, and limits are in `benchmarks/results/mock_latest.json` and `docs/BENCHMARKS.md`.
- Exact median results (in-process mock microbenchmarks only, not live API projections):
  * `loop_basic`: Rust `293.66 ns/op` (RSD `4.5631%`), Python `8024.95 ns/op` (RSD `2.7355%`), ratio `27.3277`.
  * `loop_tools`: Rust `908.6 ns/op` (RSD `2.4813%`), Python `21141.85 ns/op` (RSD `2.6259%`), ratio `23.2685`.
  * `loop_telemetry`: Rust `1132.69 ns/op` (RSD `2.6154%`), Python `23628.34 ns/op` (RSD `3.3642%`), ratio `20.8603`.
- Post-benchmark full offline test gate (`bash scripts/test.sh`): exit 0; 83 Rust test entries passed (6 unit, 77 integration across 12 binaries), 75 Python tests passed (1.806s; also confirms the Phase 8 #60 parity fix across the entire Python suite), 4,979 wire differential cases, 113,825 recovery differential sequences, and `Journal cross-language parity check passed (Rust <-> Python + 4 corrupt cases)`.
- Limits: mock loops only (no live API latency, RSS/memory, sandbox launch, journal `fsync`, or concurrency); WSL2 without CPU pinning; live benchmarks and Criterion/`pyperf` studies remain separate future work.

## Phase 10 offline C-ABI FFI and Python ctypes SDK (2026-12-29)
- Recorded local Phases 8–9 commit `2897ad4` (`phases 8-9: telemetry profiling and controlled mock benchmarks`, 15 files, no push/remote).
- Added Rust `crates/aegis-ffi` (`cdylib` + `rlib`, `libaegis_ffi.so`, zero new external deps, Rust 1.75.0 compatible; added to `Cargo.toml` and `Cargo.lock` offline) exposing caller-owned-buffer, `64 KiB`-capped, `catch_unwind`-wrapped C ABI v1 (`aegis_abi_version`, `aegis_parse_tool_call_json`, `aegis_execute_mock_json`, `aegis_validate_recovery_json`).
- Added stdlib-only `python/aegis_sdk` (`ctypes` SDK, kept separate from pure-Python `aegis_reference`), `python/tests/test_sdk_ffi.py`, and `docs/PYO3-NOTES.md` (documenting Rust 1.75.0 MSRV / PyO3 `<=0.22` and Maturin wheel packaging deferred until network fetch is approved). Aligned `test_sdk_ffi.py:108` with lowercase snake_case `"overflow"`.
- Verified results (Ubuntu 24.04.5 WSL2, rustc/cargo 1.75.0, Python 3.12.3):
  * `AEGIS_FFI_LIB="$HOME/.cache/aegis-target/release/libaegis_ffi.so" bash scripts/test.sh`: exit 0; 88 Rust passed (83 `aegis-core` + 5 `aegis-ffi`, 0 ignored, 0 doc-tests), 81 Python passed in 1.826s (0 skipped, including all 6 `test_sdk_ffi` tests live against `libaegis_ffi.so`), 4,979 wire differential cases, 113,825 recovery differential sequences, and journal cross-language parity + 4 corrupt cases.
  * Live sandbox tests: `sandbox` 10/10 passed (1.01s), `sandbox_tool` 4/4 passed (1.44s); zero `/tmp/aegis-seccomp-*` files and `0 loaded units` for `aegis-sbx-*`.
  * Safety/dep audit: zero new external deps, `catch_unwind` wraps all `extern "C"` entrypoints, caller-owned buffers only. Note: in-process native SDK code is not a sandbox.


## Phase 11 security and reliability validation baseline (2026-12-29)
- Started from clean commit `21b1604`. Rebuilt the release FFI library with `cargo build -p aegis-ffi --release --locked --offline` and ran `bash scripts/test.sh` with the WSL toolchain exports above and both `AEGIS_FFI_LIB` and `AEGIS_TEST_BWRAP` set.
- WSL2 kernel 6.18.58.1, Rust/Cargo 1.75.0, Python 3.12.3. The suite passed 88 Rust tests and 81 Python tests, including all three live Bubblewrap tests and six SDK tests. It matched 4,979 wire cases and 113,825 recovery sequences, and journal parity passed with four corrupt cases.
- Post-run checks found zero loaded `aegis-sbx-*` units and no `/tmp/aegis-seccomp-*` files.
- Remaining validation includes independent sandbox review, broader IPC parser coverage, power-loss durability, and Linux portability beyond the tested x86_64 systemd WSL2 environment.
- Added a Linux process-exit regression to `scripts/diff_journal.py`. A Rust writer exits without cleanup after acknowledging a synced tool intent. Python recovers the indeterminate intent and confirms the stale lock still fences writers. After explicit lock recovery and UNKNOWN reconciliation, Rust reads the terminal journal. This exercises process exit on WSL2 and leaves real power-loss durability open.
- Reran `bash scripts/test.sh` with both live test variables set. All 88 Rust and 81 Python tests passed, along with wire and recovery parity, the four corruption rejection cases, and the new abrupt-exit case.

## Phase 11 sandbox IPC regression coverage
- Added four Rust tests for aggregate JSON request size and escaping, decoded UTF-8 and response size limits, every incomplete prefix of two sample replies, and concatenated replies. A live Bubblewrap worker exercised exact and excess output, duplicate and incomplete frames, nonzero exit after valid output, stderr-only output, and a successful split write after failures.
- WSL2, Rust/Cargo 1.75.0, Python 3.12.3. Rebuilt aegis-ffi in release mode offline and ran bash scripts/test.sh with AEGIS_FFI_LIB and AEGIS_TEST_BWRAP set. All 92 Rust tests (four live sandbox tests) and 81 Python tests passed. Matched 4,979 wire cases and 113,825 recovery sequences. Abrupt-exit recovery and all four corruption rejection cases passed. Cleanup found zero loaded sandbox scopes and zero seccomp temporary files.
- Deterministic coverage only. IPC fuzzing, independent review, physical power-loss testing and additional platform validation remain open.

## Phase 11 seeded IPC property testing
- Added seeded_ipc_round_trips to the standard Rust suite. A fixed seed generates 4,096 valid mixed-scalar calls and 12,288 typed success replies with JSON escapes, Unicode, signed integers, booleans and optional trailing whitespace. Checks compare decoded values against the original inputs. This covers valid-message generation only. Coverage-guided fuzzing remains open.
- WSL2 with Rust/Cargo 1.75.0 and Python 3.12.3. Rebuilt the release FFI library offline and ran bash scripts/test.sh with AEGIS_FFI_LIB and AEGIS_TEST_BWRAP. Passed 93 Rust tests including four live sandbox tests, 81 Python tests including six SDK tests, 4,979 wire cases, 113,825 recovery sequences, abrupt exit and journal parity with four corruption cases. Zero loaded sandbox scopes or seccomp temporary files remained.

## Phase 11 journal I/O fault injection
- Both writers now require reopening after append I/O failure. Rust exercised a read-only descriptor followed by restoration of write access. Python simulated partial writes, zero progress and fsync failure. A retry preserves the observed bytes. Recovery rejects torn frames and recognizes a complete visible frame after simulated sync failure. Physical power-loss behavior remains unverified.
- WSL2, Rust/Cargo 1.75.0, Python 3.12.3. Rebuilt release aegis-ffi offline and ran bash scripts/test.sh with AEGIS_FFI_LIB and AEGIS_TEST_BWRAP. Passed 94 Rust tests including four live sandbox tests, 82 Python tests, 4,979 wire cases, 113,825 recovery sequences, abrupt-exit recovery and journal parity including four corruption cases. Zero remaining sandbox scopes or seccomp temporary files.

## Phase 11 cross-environment validation
- Ubuntu 24.04.5 x86_64 WSL2 with the documented toolchain exports and both live variables enabled. scripts/test.sh passed 94 Rust tests (four live sandbox tests), 82 Python tests, 4,979 wire cases, 113,825 recovery sequences, abrupt-exit recovery and journal parity with four corruption cases. Zero loaded sandbox scopes and zero seccomp temporary files remained.
- Set TMPDIR separately to fresh directories under /tmp (ext4) and the Windows checkout (9p). Each passed 19 Python journal tests and scripts/diff_journal.py including abrupt process exit and explicit reconciliation. These checks observe recovery on a running host. Physical power-loss durability requires a dedicated test device and independently recorded acknowledgements.
- Debian 12, Python 3.11.18, official python:3.11-slim-bookworm image digest sha256:239247b4474bd06f64928957080b8b3f0e6b889288c1d1c9cbe77ad489628254. All 82 Python tests passed with the WSL release library mounted read-only as AEGIS_FFI_LIB. No container networking, unprivileged user, read-only root and temporary writable /tmp. The container shares a kernel and did not run Bubblewrap.
- Updated SANDBOX-THREAT-MODEL.md for reviewer handoff. Independent review, coverage-guided IPC testing and sandbox results on another native Linux kernel remain outstanding.

## Phase 11 coverage-guided typed IPC round trips
- Installed isolated Rust 1.103.0-nightly (543beefeb 2026-12-28) and cargo-fuzz 0.13.2 under ~/.cache/aegis-fuzz. The separate fuzz workspace locks libfuzzer-sys 0.4.13. See fuzz/README.md for reproduction.
- WSL2 offline run of ipc_roundtrip from an empty corpus with seed 11001 and maximum input length 768 completed 100,000 runs in 41 seconds without a detected failure. libFuzzer reported 860 coverage counters, 1,974 features, 350 retained inputs and peak RSS 427 MiB. Its final length limit was 254 bytes. These counters are specific to this build.
- Each run checks a valid typed call, a success reply and an error reply. Arbitrary malformed frames and live worker execution are outside this target. Independent review, physical power-loss verification and live sandbox portability remain open.
- Original Rust/Cargo 1.75.0 and Python 3.12.3 WSL suite passed with both live variables enabled. 94 Rust tests including four live sandbox checks, 82 Python tests, 4,979 wire cases, 113,825 recovery sequences, abrupt-exit recovery and four journal corruption checks passed. No leftover sandbox scopes or seccomp temporary files.

## Phase 11 separate Linux kernel and abrupt guest loss
- Rust 1.75.0. Targeted cargo test --locked --offline --test sandbox_tool -- --skip live_ passed 8/8. Added 15 invalid response fixtures and two valid signed-integer endpoints. The full WSL suite was skipped for this targeted run.
- Built a disposable QEMU guest with Debian 12 x86_64 kernel 6.1.0-59-cloud-amd64, Bubblewrap 0.12.0, Python 3.11.2, systemd user manager, ext4, two emulated CPUs and 768 MiB RAM. No guest networking. The first pass ran both test binaries as an unprivileged user. sandbox_tool passed 10/10 and sandbox passed 9/10. The memory probe timed out at five seconds. A cold retry timed out at the earlier combined probe.
- Raised the test-only combined and memory probe watchdogs to 20 seconds. A separate fresh boot passed live_bwrap_seccomp_and_cgroup_enforcement in 16.70 seconds. The guest kernel reported the cgroup OOM kill. The dedicated 300 ms timeout assertion passed. Zero sandbox scopes remained. The final result combines the first run and a focused retest.
- The outer runner captured AEGIS_ACK_5 after the Rust journal writer exited without cleanup. It killed the guest process and rebooted from the same ext4 image. The reader returned OK parity-run 5 INDETERMINATE:3 i3. This exercises one post-acknowledgement boundary under virtual machine loss. The physical storage controller stayed powered.
- Independent review and physical power-loss testing remain unverified. The second Linux kernel runs under emulation. No bare-metal or other CPU architecture results are claimed.

## Phase 11 review package verification
A separate AI agent reviewed the prior archive and checkout at base 450b146. See SANDBOX-THREAT-MODEL.md for findings and scope. The scope is trusted local engineering. External human review and evidence for broader isolation claims remain open.

Rebuilt the extracted Rust tests and journal probe offline using Rust 1.75.0. Ran the revised package wrapper with the previously built Debian 12 image (Linux 6.1.0-59-cloud-amd64, systemd 252.39, Bubblewrap 0.12.0). In one run, sandbox passed 10/10 and sandbox_tool passed 10/10. All four live test lines were present, the kernel logged cgroup memory kills and the post-test scope list was empty. After forced guest loss and reboot the journal reported five records and indeterminate intent i3. The cached image path was exercised. A new online Docker build was outside this rerun.
