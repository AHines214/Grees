# Linux sandbox review scope
The default loop and registered callbacks run trusted code in process. The experimental Rust SandboxedToolDispatcher opts into Linux Bubblewrap and seccomp. The host chooses resource limits and whether to configure a systemd scope. Review the exact deployment policy before accepting untrusted workloads.
## Boundary and goals
Treat model output, tool arguments, worker output and worker code as untrusted; the host orchestrator and explicit operator policy are trusted. Protect host secrets, filesystem, network and other workloads from the worker. Default deny tools and resources. A failure to establish every required control must prevent launch, never fall back to in-process execution.
## Isolation goals
A supervised Linux worker process could combine isolated user, mount, PID and network namespaces with privilege reduction, syscall filtering and resource controls. Each protects a different surface; none alone suffices. Close inherited descriptors, provide only explicitly granted resources and bounded IPC, verify setup before executing worker code, and kill/reap the whole process tree on timeout or cancellation. Linux facilities and configuration differ; unsupported controls must fail closed.
Namespaces share the host kernel and do not defend against kernel vulnerabilities or all side channels. Containers still share the kernel; microVMs offer a stronger boundary at higher operational cost. Choose after defining supported kernels, workload needs and deployment threat assumptions.
## Gate before claiming isolation
Specify policy and resource ownership, probe required features without changing host settings, implement a race-safe launch handshake and cleanup, and test deny paths, inherited descriptors, filesystem and network access, process descendants, output flooding, memory/CPU/time limits, cancellation and host crash recovery on each supported platform. Have the boundary independently reviewed and fuzz IPC. Tests cannot prove absence of escapes. Unsupported platforms must return an explicit error.

## Evidence for independent review
Review crates/quanta-core/src/sandbox.rs and sandbox_tool.rs alongside the corresponding integration tests. Record the reviewed Git revision, host kernel and architecture, Bubblewrap version, systemd delegation, policy settings and which live tests actually ran. Check these questions against the implementation and document findings with their disposition and retest evidence.

- Who authorizes each executable, bind mount, environment entry and tool schema?
- Which controls are mandatory for the proposed deployment, and how does launch respond when each is unavailable?
- Which inherited resources and worker outputs can reach the host or the caller?
- How are processes, descriptors and scopes accounted for after cancellation, timeout and host exit?

The recorded Debian container run covers the reference and FFI only. Live sandbox evidence includes Ubuntu 24.04 on x86_64 WSL2 and the Debian QEMU guest described below. Independent review is pending.

## Review record for the Phase 11 candidate
Independent disposition is pending. The included tests and author observations provide starting evidence. The reviewer should identify the revision or source manifest, host configuration, required controls, residual risks and retest results. Record each finding with a source location, observed behavior, impact, owner and resolution.

| Review area | Implementation to inspect | Evidence to reproduce |
|---|---|---|
| Registration and dispatch | sandbox_tool.rs, SandboxedToolDispatcher::register and dispatch | registration_and_prelaunch_validation_fail_closed and live_sandboxed_tool_dispatch_end_to_end |
| Protocol and failure handling | encode_tool_call, parse_tool_result | result_envelopes_require_complete_unambiguous_fields and live_worker_response_framing_and_exit_status |
| Process and resource policy | sandbox.rs, build_bwrap_args_with_seccomp_fd, build_seccomp_bpf, build_systemd_scope_args, run_bwrap | live_bwrap_isolation_and_bounds and live_bwrap_seccomp_and_cgroup_enforcement |
| Cleanup and recovery | reap_orphan_scopes, journal.rs and journaled.rs | scope reaper tests and guest reboot evidence |

The QEMU guest exercises a separate Debian kernel with emulated x86_64 hardware. A physical power-loss assessment needs a dedicated device and independent acknowledgement capture. Compare every externally acknowledged sequence and intent against post-restart recovery, and record the exact filesystem, controller, device cache settings and interruption point. Preserve failed samples for inspection.

## Separate AI evidence assessment

A second AI agent reviewed the source, test assertions, documentation and prior archive on base 450b146. It checked all 57 listed file hashes and compared packaged material with the checkout. It performed a read-only evidence review. Its recommendation covers opt-in local engineering with trusted workloads on tested x86_64 Linux configurations only. A human audit remains outstanding.

| Priority | Finding | Disposition |
| --- | --- | --- |
| High | The probe in crates/quanta-core/tests/sandbox.rs checks selected descriptor names and a memory kill. Configuration alone gives insufficient evidence of CPU and task enforcement. | Open. Require direct measurements of those limits, descriptor ownership, and descendant cleanup after cancellation and host exit before relying on isolation for untrusted workloads. |
| High | Conditional test returns and aggregate passing counts in the original VM package could conceal skipped live checks. | The revised VM harness checks executable prerequisites, the active user bus, four named live results, both suite totals, the empty scope list and reboot markers. See the fresh logs in the review archive. |
| Medium | Architecture notes gave conflicting reaper and fuzzing information. | Updated the opt-in cleanup description and recorded the valid-message scope of the campaign. The manifest supports consistency checks. It provides no third-party attestation. |

The assessment predates the packaging follow-up. The implementation author verified the follow-up separately. Keep untrusted workloads outside the supported scope until the outstanding controls have been independently assessed.
