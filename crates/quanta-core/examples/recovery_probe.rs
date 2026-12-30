use quanta_core::recovery::{validate, Record::*, Status};
use std::io::{self, BufRead, Write};
fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut output = io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        let records: Vec<_> = line.split_whitespace().map(|token| {
            let (kind, number) = token.split_at(1);
            let step: u32 = number.parse().unwrap();
            match kind {
                "s" => Started { max_steps: step },
                "c" => Continued { step },
                "i" => ToolIntent { step },
                "o" => ToolOutcome { step },
                "d" => Completed { step },
                "f" => Failed { step },
                "l" => LimitReached { step },
                _ => panic!("bad test token"),
            }
        }).collect();
        let status = match validate(&records) {
            Err(_) => "x".to_string(),
            Ok(Status::Terminal) => "t".to_string(),
            Ok(Status::NeedsLimitRecord) => "n".to_string(),
            Ok(Status::AwaitingDecision { next_step }) => format!("a{next_step}"),
            Ok(Status::IndeterminateTool { step }) => format!("i{step}"),
        };
        writeln!(output, "{status}").unwrap();
    }
}
