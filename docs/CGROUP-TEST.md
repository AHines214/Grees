# Cgroup v2 feasibility environment
This is a local resource-control smoke test, not a sandbox or a security certification. Do not run untrusted handlers in Quanta; Phase 4 is not implemented.
## Run
From the repository in a Linux session with systemd's user manager running, cgroup v2, delegated cpu/memory/pids controllers, Bash, Python 3, systemd, util-linux, coreutils, grep and awk:
    bash scripts/cgroup-smoke.sh
The script uses a unique transient user scope with Delegate=yes; no sudo, package install, or persistent system setting is required. It checks for the scope and controllers before modifying only its own subtree. It creates a supervisor and a probe child, limits the child, runs trusted probes with 20-second timeouts and attempts cleanup. The script returns nonzero if a check fails.
The memory probe deliberately exceeds a 64 MiB limit with swap disabled. A "Killed" line and probe command exit 137 are expected when the OOM kill is observed. CPU is capped at 10 ms per 100 ms; pids.max is 1. Test values are not production policies.
## Observation on this machine
On 2026-12-29, Ubuntu 24.04.5 under WSL2 kernel 6.18.58.1 had a running user manager. The normal shell was in /non-systemd and could not write the cgroup root, but a transient user scope had a writable directory and cpu, memory and pids available.
The smoke script exited 0: a fork returned EAGAIN and pids.events max increased; cpu.stat nr_throttled rose 0 to 12; the memory probe command exited 137 and memory.events oom_kill rose 0 to 1. The scope was inactive and its directory absent after the run. These are observations from one run, not a portability or security guarantee.
## Trade-offs and remaining gates
Systemd delegation avoids modifying host configuration and lets the test be repeated when the user manager is available. A separately provisioned Linux VM or CI runner is an alternative for isolated and reproducible kernel testing; it must be configured and validated independently. Availability may differ by host.
Cgroups alone do not isolate files, network, syscalls or privileges. The probe does not validate launch races, escape resistance, descendant cleanup, crash recovery, namespaces or syscall filtering. Phase 4 still needs a designed fail-closed backend and adversarial validation per SANDBOX-THREAT-MODEL.md.
