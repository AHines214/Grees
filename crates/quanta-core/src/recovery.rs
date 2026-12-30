//! Experimental transition validation only: no persistence, dispatch or resume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Started { max_steps: u32 },
    Continued { step: u32 },
    ToolIntent { step: u32 },
    ToolOutcome { step: u32 },
    Completed { step: u32 },
    Failed { step: u32 },
    LimitReached { step: u32 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    AwaitingDecision { next_step: u32 },
    IndeterminateTool { step: u32 },
    NeedsLimitRecord,
    Terminal,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidJournal;
/// Validates order and budget for a trusted, already decoded sequence.
/// A status is not authorization to resume; payloads and durability are not checked.
pub fn validate(records: &[Record]) -> Result<Status, InvalidJournal> {
    let (max_steps, rest) = match records.split_first() {
        Some((Record::Started { max_steps }, rest)) => (*max_steps, rest),
        _ => return Err(InvalidJournal),
    };
    let mut next = 1_u64;
    let mut pending: Option<u32> = None;
    let mut terminal = false;
    for record in rest {
        if terminal { return Err(InvalidJournal); }
        if let Some(step) = pending {
            match *record {
                Record::ToolOutcome { step: s } if s == step => {
                    pending = None;
                    next += 1;
                    continue;
                }
                _ => return Err(InvalidJournal),
            }
        }
        let in_budget = next <= u64::from(max_steps);
        match *record {
            Record::Continued { step } if in_budget && u64::from(step) == next => next += 1,
            Record::ToolIntent { step } if in_budget && u64::from(step) == next => pending = Some(step),
            Record::Completed { step } | Record::Failed { step }
                if in_budget && u64::from(step) == next => terminal = true,
            Record::LimitReached { step } if next == u64::from(max_steps) + 1 && step == max_steps => terminal = true,
            _ => return Err(InvalidJournal),
        }
    }
    if terminal { Ok(Status::Terminal) }
    else if let Some(step) = pending { Ok(Status::IndeterminateTool { step }) }
    else if next > u64::from(max_steps) { Ok(Status::NeedsLimitRecord) }
    else { Ok(Status::AwaitingDecision { next_step: next as u32 }) }
}
