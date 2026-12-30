# Phase 5 persistence and recovery — design draft
No persistence or recovery is implemented. The current loops keep events in memory and append a ToolResult only after dispatch returns. A crash between an external effect and recording its result makes the effect indeterminate; replaying the call may duplicate it.
## Proposed contract
A single fenced writer per run records bounded, versioned, ordered transitions with run and sequence IDs. A durable commit must succeed before acknowledging progress or invoking a tool. Reject unknown versions, invalid transitions, gaps and corruption; never silently reinterpret or truncate a committed record.
Persist a decision and a unique tool intent before dispatch, then persist its outcome before advancing. A committed intent without a committed outcome is UNKNOWN after recovery, even if dispatch might not have started. Stop for explicit reconciliation; never auto-retry by default. Exactly-once effects require a cooperating external idempotency protocol, not just a journal.
A durable terminal record prevents resuming finished runs. Replay rebuilds state without invoking a model or tool. Include budgets and configuration identity in the run record; reject incompatible recovery. A snapshot is only an optimization anchored to verified journal state, not an authority to skip validation.
## Storage and trade-offs
A transactional local database is a candidate: atomic records and locking are preferable to inventing a log protocol, but durability settings, filesystem semantics and single-writer fencing need verification. A framed append-only file avoids a database dependency but requires careful sync, torn-write recovery, locking and directory durability. No backend is selected.
Logs may contain prompts, arguments and results. Define opt-in retention, access control, redaction and deletion policies before persisting data; checksums alone do not provide confidentiality or tamper resistance. Do not log secrets by default.
## Validation gate
Test crashes around each commit and dispatch boundary, failed writes and syncs, partial or corrupt records, duplicate and out-of-order sequences, incompatible versions, concurrent writers and completed runs. Include restart tests on each supported filesystem and explicit UNKNOWN reconciliation. Simulated failures are not proof of power-loss durability.

## Prototype boundary
Experimental order/budget validators in Rust and Python operate only on trusted decoded records. They do not detect truncation or authorize replay; no persistence backend exists. See PROGRESS.md.
