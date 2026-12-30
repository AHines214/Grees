# Working on Quanta
Follow the development plan and verify each phase before advancing. Preserve the same observable loop semantics and fixtures in the Rust core and Python reference.
Never execute unrestricted model-generated commands. Do not represent an in-process callback as a sandbox. Design authorization, isolation and resource limits before adding tool execution.
Add tests for behavior and failure boundaries. Keep docs/ROADMAP.md, ARCHITECTURE.md, DECISIONS.md and PROGRESS.md current. State what was actually run, versions, results and limitations; never invent measurements.
Keep mock and live benchmarks separate, use equivalent workloads and report raw samples and environment. Do not infer a Rust advantage without measurement.
