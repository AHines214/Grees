//! Helper for cross-language journal parity checks (`scripts/diff_journal.py`).
use quanta_core::journal::{recover_journal, JournalPayload, JournalWriter, OutcomeStatus};
use quanta_core::recovery::{Record, Status};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: journal_probe <write|write-and-exit|read> <path>");
        std::process::exit(2);
    }
    let mode = args[1].as_str();
    let path = Path::new(&args[2]);
    match mode {
        "write" | "write-and-exit" => {
            let mut w = JournalWriter::create(path, "parity-run", 3).expect("create");
            w.append_payload(JournalPayload {
                run_id: "parity-run".into(),
                record: Record::Continued { step: 1 },
                intent_id: None,
                tool: None,
                outcome_status: None,
            })
            .expect("continued");
            w.append_payload(JournalPayload {
                run_id: "parity-run".into(),
                record: Record::ToolIntent { step: 2 },
                intent_id: Some("i2".into()),
                tool: Some("add".into()),
                outcome_status: None,
            })
            .expect("intent");
            w.append_payload(JournalPayload {
                run_id: "parity-run".into(),
                record: Record::ToolOutcome { step: 2 },
                intent_id: Some("i2".into()),
                tool: None,
                outcome_status: Some(OutcomeStatus::Ok),
            })
            .expect("outcome");
            w.append_payload(JournalPayload {
                run_id: "parity-run".into(),
                record: Record::ToolIntent { step: 3 },
                intent_id: Some("i3".into()),
                tool: Some("echo".into()),
                outcome_status: None,
            })
            .expect("pending intent");

            // Exit without running the writer destructor, leaving its lock behind.
            if mode == "write-and-exit" {
                std::process::exit(23);
            }
        }
        "read" => match recover_journal(path) {
            Ok(report) => {
                let status = match report.status {
                    Status::AwaitingDecision { next_step } => format!("AWAITING:{next_step}"),
                    Status::IndeterminateTool { step } => format!("INDETERMINATE:{step}"),
                    Status::NeedsLimitRecord => "NEEDS_LIMIT".into(),
                    Status::Terminal => "TERMINAL".into(),
                };
                println!(
                    "OK {} {} {} {}",
                    report.run_id,
                    report.entries.len(),
                    status,
                    report.pending_intent_id.unwrap_or_else(|| "-".into())
                );
            }
            Err(_) => {
                println!("ERR");
            }
        },
        _ => {
            eprintln!("unknown mode: {mode}");
            std::process::exit(2);
        }
    }
}
