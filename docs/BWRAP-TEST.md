# Bubblewrap feasibility probes

These opt-in tests run only fixed trusted probes. They are not a sandbox or proof of isolation.
They assume Linux, a trusted Bubblewrap executable, merged /usr paths, Python 3, and libseccomp.so.2.
Supply an absolute BWRAP path; the scripts do not download software.

    BWRAP=/absolute/path/to/bwrap bash scripts/bwrap-smoke.sh
    BWRAP=/absolute/path/to/bwrap python3 scripts/seccomp-bwrap-smoke.py
The namespace probe checks selected namespace, mount, network, capability, and nested-userns observations.
The seccomp probe checks filter transport and fail-closed handling of malformed BPF; its default-allow filter is not a policy.
Passing either probe does not establish containment. No untrusted workloads should be run with these scripts.
Phase 4 still needs an integrated launcher, a scoped syscall policy, race-free resource limits, bounded IPC and output, lifecycle cleanup, and adversarial validation.
