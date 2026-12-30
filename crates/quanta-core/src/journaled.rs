//! Journaled wrapper around the bounded synchronous agent loop.
//!
//! Mirrors [`crate::execute`] and [`crate::execute_with_tools`] event ordering
//! while durably persisting lifecycle and tool-dispatch records via
//! [`JournalWriter`] (`fsync` before acknowledgement).
//!
//! Fail-closed invariants:
//! - `max_steps > u32::MAX` is rejected with [`JournalError::InvalidInput`]
//!   before creating the journal or invoking the model.
//! - `Started` is persisted and `fsync`ed before any call to `model.decide`.
//! - `ToolIntent` is validated, persisted, and `fsync`ed before calling
//!   `registry.dispatch`. Consequently, any `ToolCall::name` rejected by the
//!   journal's tool-name rules (must match `[a-z][a-z0-9_]*`, max 64 bytes) or
//!   any `intent_id` (`"{run_id}-step-{step}"`) exceeding 64 bytes fails closed
//!   with `Err(JournalError::InvalidInput(_))` **before** dispatch is invoked.
//! - `ToolOutcome` is persisted and `fsync`ed after `registry.dispatch` returns.
//! - Any journal error is returned immediately without continuing or dropping
//!   events.
//!
//! Note: this wrapper does not automatically resume or retry interrupted runs,
//! and does not change the trust boundary of `ToolDispatcher`.

use crate::journal::{JournalError, JournalPayload, JournalWriter, OutcomeStatus};
use crate::recovery::Record;
use crate::tools::{ToolDispatcher, ToolError, ToolRecord, ToolRegistry, Value};
use crate::{Decision, Event, EventKind, Model};
use std::path::Path;

fn event(kind: EventKind, step: usize, value: impl Into<String>) -> Event {
    Event {
        kind,
        step,
        value: value.into(),
        tool: None,
    }
}

fn record_payload(run_id: &str, record: Record) -> JournalPayload {
    JournalPayload {
        run_id: run_id.into(),
        record,
        intent_id: None,
        tool: None,
        outcome_status: None,
    }
}

fn map_outcome_status(outcome: &Result<Value, ToolError>) -> OutcomeStatus {
    match outcome {
        Ok(_) => OutcomeStatus::Ok,
        Err(ToolError::UnknownTool) => OutcomeStatus::Error("unknown_tool".into()),
        Err(ToolError::InvalidArguments) => OutcomeStatus::Error("invalid_arguments".into()),
        Err(ToolError::Overflow) => OutcomeStatus::Error("overflow".into()),
        Err(ToolError::InvalidResult) => OutcomeStatus::Error("invalid_result".into()),
    }
}

/// Runs the bounded synchronous agent loop with an empty tool registry,
/// persisting every transition to a new journal file at `journal_path`.
pub fn execute_journaled<M: Model>(
    model: &mut M,
    input: &str,
    max_steps: usize,
    journal_path: &Path,
    run_id: &str,
) -> Result<Vec<Event>, JournalError> {
    execute_with_tools_journaled(
        model,
        input,
        max_steps,
        &ToolRegistry::default(),
        journal_path,
        run_id,
    )
}

/// Runs the bounded synchronous agent loop with `registry`, persisting every
/// lifecycle record plus write-ahead `ToolIntent` / `ToolOutcome` records to a
/// new journal file at `journal_path`.
///
/// If a `Decision::Call` carries a `ToolCall::name` that does not satisfy the
/// journal's tool-name rules (`[a-z][a-z0-9_]*`, max 64 bytes), or produces an
/// `intent_id` (`"{run_id}-step-{step}"`) exceeding 64 bytes, this function
/// fails closed with `Err(JournalError::InvalidInput(_))` without calling
/// `registry.dispatch`.
pub fn execute_with_tools_journaled<M: Model>(
    model: &mut M,
    input: &str,
    max_steps: usize,
    registry: &dyn ToolDispatcher,
    journal_path: &Path,
    run_id: &str,
) -> Result<Vec<Event>, JournalError> {
    let max_steps_u32 = u32::try_from(max_steps)
        .map_err(|_| JournalError::InvalidInput("max_steps exceeds u32::MAX"))?;
    let mut writer = JournalWriter::create(journal_path, run_id, max_steps_u32)?;
    let mut events = vec![event(EventKind::Started, 0, input)];
    for step in 1..=max_steps {
        let step_u32 = step as u32;
        match model.decide(input, &events) {
            Ok(Decision::Continue(value)) => {
                writer.append_payload(record_payload(
                    run_id,
                    Record::Continued { step: step_u32 },
                ))?;
                events.push(event(EventKind::Continued, step, value));
            }
            Ok(Decision::Call(call)) => {
                let intent_id = format!("{run_id}-step-{step}");
                writer.append_payload(JournalPayload {
                    run_id: run_id.into(),
                    record: Record::ToolIntent { step: step_u32 },
                    intent_id: Some(intent_id.clone()),
                    tool: Some(call.name.clone()),
                    outcome_status: None,
                })?;
                let outcome = registry.dispatch(&call);
                writer.append_payload(JournalPayload {
                    run_id: run_id.into(),
                    record: Record::ToolOutcome { step: step_u32 },
                    intent_id: Some(intent_id),
                    tool: None,
                    outcome_status: Some(map_outcome_status(&outcome)),
                })?;
                events.push(Event {
                    kind: EventKind::ToolResult,
                    step,
                    value: String::new(),
                    tool: Some(ToolRecord { call, outcome }),
                });
            }
            Ok(Decision::Finish(value)) => {
                writer.append_payload(record_payload(
                    run_id,
                    Record::Completed { step: step_u32 },
                ))?;
                events.push(event(EventKind::Completed, step, value));
                return Ok(events);
            }
            Err(error) => {
                writer.append_payload(record_payload(
                    run_id,
                    Record::Failed { step: step_u32 },
                ))?;
                events.push(event(EventKind::Failed, step, error));
                return Ok(events);
            }
        }
    }
    writer.append_payload(record_payload(
        run_id,
        Record::LimitReached {
            step: max_steps_u32,
        },
    ))?;
    events.push(event(EventKind::LimitReached, max_steps, ""));
    Ok(events)
}
