use quanta_core::journal::{
    break_stale_lock, crc32_ieee, decode_frame, encode_frame, inspect_lock, recover_journal,
    JournalError, JournalPayload, JournalWriter, LockStatus, OutcomeStatus,
};
use quanta_core::recovery::{Record, Status};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_journal(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("quanta-journal-rs-{}-{n}-{name}.aegj", std::process::id()));
    let _ = fs::remove_file(&path);
    let _ = fs::remove_file(format!("{}.lock", path.display()));
    path
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(format!("{}.lock", self.0.display()));
    }
}

#[test]
fn crc32_matches_standard_vector() {
    assert_eq!(crc32_ieee(b"123456789"), 0xcbf4_3926);
}

#[test]
fn full_lifecycle_lock_and_terminal_rejection() {
    let path = temp_journal("lifecycle");
    let _cleanup = Cleanup(path.clone());

    let mut w = JournalWriter::create(&path, "run-01", 3).expect("create");
    assert_eq!(w.status(), Status::AwaitingDecision { next_step: 1 });
    assert_eq!(JournalWriter::open_existing(&path).err(), Some(JournalError::Locked));

    assert_eq!(
        w.append_payload(JournalPayload {
            run_id: "run-01".into(),
            record: Record::Continued { step: 1 },
            intent_id: None,
            tool: None,
            outcome_status: None,
        }),
        Ok(Status::AwaitingDecision { next_step: 2 })
    );
    assert_eq!(
        w.append_payload(JournalPayload {
            run_id: "run-01".into(),
            record: Record::ToolIntent { step: 2 },
            intent_id: Some("i-2".into()),
            tool: Some("add".into()),
            outcome_status: None,
        }),
        Ok(Status::IndeterminateTool { step: 2 })
    );
    // Mismatched intent_id must fail closed without mutating state.
    assert_eq!(
        w.append_payload(JournalPayload {
            run_id: "run-01".into(),
            record: Record::ToolOutcome { step: 2 },
            intent_id: Some("wrong".into()),
            tool: None,
            outcome_status: Some(OutcomeStatus::Ok),
        }),
        Err(JournalError::IntentMismatch)
    );
    assert_eq!(
        w.append_payload(JournalPayload {
            run_id: "run-01".into(),
            record: Record::ToolOutcome { step: 2 },
            intent_id: Some("i-2".into()),
            tool: None,
            outcome_status: Some(OutcomeStatus::Error("overflow".into())),
        }),
        Ok(Status::AwaitingDecision { next_step: 3 })
    );
    assert_eq!(
        w.append_payload(JournalPayload {
            run_id: "run-01".into(),
            record: Record::Completed { step: 3 },
            intent_id: None,
            tool: None,
            outcome_status: None,
        }),
        Ok(Status::Terminal)
    );
    assert_eq!(
        w.append_payload(JournalPayload {
            run_id: "run-01".into(),
            record: Record::Completed { step: 3 },
            intent_id: None,
            tool: None,
            outcome_status: None,
        }),
        Err(JournalError::AlreadyTerminal)
    );
    drop(w);

    let report = recover_journal(&path).expect("recover");
    assert_eq!(report.run_id, "run-01");
    assert_eq!(report.status, Status::Terminal);
    assert_eq!(report.entries.len(), 5);
    assert_eq!(report.pending_intent_id, None);
}

#[test]
fn crash_with_pending_intent_is_indeterminate_until_reconciled() {
    let path = temp_journal("unknown");
    let _cleanup = Cleanup(path.clone());

    {
        let mut w = JournalWriter::create(&path, "run-crash", 2).expect("create");
        w.append_payload(JournalPayload {
            run_id: "run-crash".into(),
            record: Record::ToolIntent { step: 1 },
            intent_id: Some("intent-a".into()),
            tool: Some("echo".into()),
            outcome_status: None,
        })
        .expect("intent committed");
        // Drop simulates crash before ToolOutcome is persisted.
    }

    let report = recover_journal(&path).expect("recover pending");
    assert_eq!(report.status, Status::IndeterminateTool { step: 1 });
    assert_eq!(report.pending_intent_id.as_deref(), Some("intent-a"));

    let mut w = JournalWriter::open_existing(&path).expect("reopen");
    assert_eq!(
        w.reconcile_unknown(1, "wrong-intent"),
        Err(JournalError::IntentMismatch)
    );
    assert_eq!(
        w.reconcile_unknown(1, "intent-a"),
        Ok(Status::AwaitingDecision { next_step: 2 })
    );
    assert_eq!(w.pending_intent_id(), None);
}

#[test]
fn corruption_truncation_version_and_sequence_fail_closed() {
    let path = temp_journal("corrupt");
    let _cleanup = Cleanup(path.clone());

    let p0 = JournalPayload {
        run_id: "run-x".into(),
        record: Record::Started { max_steps: 2 },
        intent_id: None,
        tool: None,
        outcome_status: None,
    };
    let f0 = encode_frame(0, &p0).expect("encode f0");
    assert!(decode_frame(&f0[..f0.len() - 1]).is_err());

    // Flip a byte -> CRC mismatch.
    let mut bad_crc = f0.clone();
    bad_crc[20] ^= 0x01;
    assert_eq!(decode_frame(&bad_crc), Err(JournalError::Corrupt("crc32 mismatch")));

    // Bad version.
    let mut bad_ver = f0.clone();
    bad_ver[4] = 2;
    assert_eq!(decode_frame(&bad_ver), Err(JournalError::UnsupportedVersion(2)));

    // Truncated tail on disk.
    fs::write(&path, &f0[..f0.len() - 3]).expect("write trunc");
    assert_eq!(recover_journal(&path), Err(JournalError::Truncated));

    // Sequence gap on disk.
    let p1 = JournalPayload {
        run_id: "run-x".into(),
        record: Record::Continued { step: 1 },
        intent_id: None,
        tool: None,
        outcome_status: None,
    };
    let f_gap = encode_frame(2, &p1).expect("encode gap");
    let mut out = OpenOptions::new().write(true).create(true).truncate(true).open(&path).unwrap();
    out.write_all(&f0).unwrap();
    out.write_all(&f_gap).unwrap();
    drop(out);
    assert_eq!(
        recover_journal(&path),
        Err(JournalError::Corrupt("non-contiguous sequence id"))
    );

    // Mismatched run_id on disk.
    let p_other = JournalPayload {
        run_id: "other-run".into(),
        record: Record::Continued { step: 1 },
        intent_id: None,
        tool: None,
        outcome_status: None,
    };
    let f_other = encode_frame(1, &p_other).expect("encode other");
    let mut out = OpenOptions::new().write(true).create(true).truncate(true).open(&path).unwrap();
    out.write_all(&f0).unwrap();
    out.write_all(&f_other).unwrap();
    drop(out);
    assert_eq!(
        recover_journal(&path),
        Err(JournalError::Corrupt("mismatched run_id"))
    );
}

#[test]
fn inspect_lock_and_break_stale_lock_unlocked() {
    let path = temp_journal("lock-unlocked");
    let _cleanup = Cleanup(path.clone());

    assert_eq!(inspect_lock(&path), Ok(LockStatus::Unlocked));
    assert_eq!(break_stale_lock(&path), Ok(()));
    assert_eq!(inspect_lock(&path), Ok(LockStatus::Unlocked));
}

#[test]
fn inspect_lock_and_break_stale_lock_live_process() {
    let path = temp_journal("lock-live");
    let _cleanup = Cleanup(path.clone());
    let lock_path = PathBuf::from(format!("{}.lock", path.display()));

    let _w = JournalWriter::create(&path, "run-live", 2).expect("create");
    let my_pid = std::process::id();

    assert_eq!(
        inspect_lock(&path),
        Ok(LockStatus::LockedByLiveProcess { pid: my_pid })
    );
    assert_eq!(break_stale_lock(&path), Err(JournalError::Locked));
    assert!(lock_path.exists(), "live lockfile must be preserved");
    assert_eq!(
        inspect_lock(&path),
        Ok(LockStatus::LockedByLiveProcess { pid: my_pid })
    );
}

#[test]
fn break_stale_lock_removes_dead_pid_and_unreadable_locks_and_allows_reopen() {
    let path = temp_journal("lock-stale");
    let _cleanup = Cleanup(path.clone());
    let lock_path = PathBuf::from(format!("{}.lock", path.display()));

    // Create a valid journal, then release it.
    {
        let _w = JournalWriter::create(&path, "run-stale", 2).expect("create");
    }

    #[cfg(target_os = "linux")]
    {
        // Dead PID: open_existing stays strictly fail-closed until opt-in recovery.
        fs::write(&lock_path, "999999999\n").expect("write dead pid lock");
        assert_eq!(JournalWriter::open_existing(&path).err(), Some(JournalError::Locked));
        assert_eq!(
            inspect_lock(&path),
            Ok(LockStatus::StaleOrUnreadable { pid: Some(999_999_999) })
        );
        assert_eq!(break_stale_lock(&path), Ok(()));
        assert!(!lock_path.exists());
        let w = JournalWriter::open_existing(&path).expect("reopen after stale dead-pid removal");
        assert_eq!(w.run_id(), "run-stale");
        drop(w);
    }

    // Unreadable / malformed lockfiles are classified StaleOrUnreadable { pid: None }.
    for content in ["garbage\n", "", "0\n", "12abc\n"] {
        fs::write(&lock_path, content).expect("write malformed lock");
        assert_eq!(JournalWriter::open_existing(&path).err(), Some(JournalError::Locked));
        assert_eq!(
            inspect_lock(&path),
            Ok(LockStatus::StaleOrUnreadable { pid: None }),
            "content: {content:?}"
        );
        assert_eq!(break_stale_lock(&path), Ok(()));
        assert!(!lock_path.exists());
    }

    let oversized = "1".repeat(200);
    fs::write(&lock_path, oversized).expect("write oversized lock");
    assert_eq!(
        inspect_lock(&path),
        Ok(LockStatus::StaleOrUnreadable { pid: None })
    );
    assert_eq!(break_stale_lock(&path), Ok(()));
    assert!(!lock_path.exists());

    let w = JournalWriter::open_existing(&path).expect("reopen after unreadable lock removal");
    assert_eq!(w.run_id(), "run-stale");
}

#[test]
fn journal_frames_omit_raw_tool_arguments_and_values() {
    use quanta_core::journaled::execute_with_tools_journaled;
    use quanta_core::tools::{ToolCall, ToolDispatcher, ToolError, Value};
    use quanta_core::{Decision, MockModel};
    use std::collections::BTreeMap;

    const SECRET_ARG: &str = "TOP_SECRET_ARG_9f3a";
    const SECRET_OUT: &str = "TOP_SECRET_RESULT_7c1b";
    const SECRET_INPUT: &str = "TOP_SECRET_INPUT_4d8e";

    struct SecretEcho;
    impl ToolDispatcher for SecretEcho {
        fn dispatch(&self, _call: &ToolCall) -> Result<Value, ToolError> {
            Ok(Value::Text(SECRET_OUT.into()))
        }
    }

    let path = temp_journal("privacy");
    let _cleanup = Cleanup(path.clone());

    let mut args = BTreeMap::new();
    args.insert("token".into(), Value::Text(SECRET_ARG.into()));
    let mut model = MockModel::new(vec![
        Ok(Decision::Call(ToolCall {
            name: "secret_echo".into(),
            arguments: args,
        })),
        Ok(Decision::Finish(SECRET_OUT.into())),
    ]);

    execute_with_tools_journaled(&mut model, SECRET_INPUT, 2, &SecretEcho, &path, "run-priv")
        .expect("journaled run succeeds");

    let raw = fs::read(&path).expect("read raw journal bytes");
    let raw_lossy = String::from_utf8_lossy(&raw);
    assert!(!raw_lossy.contains(SECRET_ARG), "secret tool argument leaked into journal");
    assert!(!raw_lossy.contains(SECRET_OUT), "secret tool result/output leaked into journal");
    assert!(!raw_lossy.contains(SECRET_INPUT), "secret input leaked into journal");

    let report = recover_journal(&path).expect("recover");
    assert_eq!(report.status, Status::Terminal);
    assert_eq!(report.entries[1].payload.tool.as_deref(), Some("secret_echo"));
    assert_eq!(report.entries[2].payload.outcome_status, Some(OutcomeStatus::Ok));
}
