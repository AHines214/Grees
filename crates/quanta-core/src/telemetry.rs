//! Bounded, content-free observability and profiling (`version: 1`).
//!
//! Collects structural execution spans and aggregate run metrics using
//! monotonic wall-clock timing (`std::time::Instant`). Only bounded ASCII
//! structural labels are stored — never raw inputs, model outputs, tool
//! arguments, tool result values, error text, or credentials.
//!
//! Keeps [`crate::execute`] and [`crate::execute_with_tools`] unchanged;
//! [`execute_with_telemetry`] is opt-in.

use crate::tools::{ToolDispatcher, ToolRecord};
use crate::{Decision, Event, EventKind, Model};
use std::fmt;
use std::time::Instant;

pub const TELEMETRY_VERSION: u16 = 1;
pub const MAX_SPANS: usize = 10_000;
pub const MAX_LABEL_BYTES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TelemetryError {
    InvalidRunId,
    InvalidLabel,
    InvalidMaxSteps,
    EncodeError,
}

impl fmt::Display for TelemetryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TelemetryError::InvalidRunId => write!(f, "invalid telemetry run_id"),
            TelemetryError::InvalidLabel => write!(f, "invalid telemetry label"),
            TelemetryError::InvalidMaxSteps => write!(f, "max_steps exceeds u32::MAX"),
            TelemetryError::EncodeError => write!(f, "telemetry encode failed"),
        }
    }
}

impl std::error::Error for TelemetryError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanKind {
    Run,
    ModelCall,
    ToolDispatch,
}

impl SpanKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SpanKind::Run => "run",
            SpanKind::ModelCall => "model_call",
            SpanKind::ToolDispatch => "tool_dispatch",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanRecord {
    pub run_id: String,
    pub kind: SpanKind,
    pub step: u32,
    pub duration_ns: u64,
    pub ok: bool,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunMetrics {
    pub run_id: String,
    pub total_duration_ns: u64,
    pub model_calls: u64,
    pub model_duration_ns: u64,
    pub tool_calls: u64,
    pub tool_duration_ns: u64,
    pub tool_errors: u64,
    pub events_recorded: u64,
    pub terminal_kind: String,
    pub spans_dropped: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DurationSummary {
    pub count: usize,
    pub min_ns: u64,
    pub max_ns: u64,
    pub mean_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
}

fn nearest_rank_percentile(sorted: &[u64], pct: u128) -> u64 {
    let n = sorted.len() as u128;
    let rank = (pct * n + 99) / 100;
    let idx = rank.saturating_sub(1).min(n - 1) as usize;
    sorted[idx]
}

/// Computes exact min/max, overflow-safe integer mean, and nearest-rank
/// p50/p95/p99 percentiles over nanosecond duration samples.
pub fn summary_stats(samples_ns: &[u64]) -> Option<DurationSummary> {
    if samples_ns.is_empty() {
        return None;
    }
    let mut sorted = samples_ns.to_vec();
    sorted.sort_unstable();
    let count = sorted.len();
    let sum: u128 = sorted.iter().map(|&v| u128::from(v)).sum();
    let mean_ns = (sum / (count as u128)) as u64;
    Some(DurationSummary {
        count,
        min_ns: sorted[0],
        max_ns: sorted[count - 1],
        mean_ns,
        p50_ns: nearest_rank_percentile(&sorted, 50),
        p95_ns: nearest_rank_percentile(&sorted, 95),
        p99_ns: nearest_rank_percentile(&sorted, 99),
    })
}

fn valid_run_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_LABEL_BYTES
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn valid_tool_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    s.len() <= MAX_LABEL_BYTES
        && matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Bounded in-memory telemetry collector preserving exact aggregate metrics even
/// when stored spans hit `max_spans` (capped at [`MAX_SPANS`]).
pub struct TelemetryCollector {
    run_id: String,
    max_spans: usize,
    spans: Vec<SpanRecord>,
    total_duration_ns: u64,
    model_calls: u64,
    model_duration_ns: u64,
    tool_calls: u64,
    tool_duration_ns: u64,
    tool_errors: u64,
    events_recorded: u64,
    terminal_kind: String,
    spans_dropped: u64,
}

impl TelemetryCollector {
    /// Creates a collector for `run_id`, capping `max_spans` at [`MAX_SPANS`].
    pub fn new(run_id: &str, max_spans: usize) -> Result<Self, TelemetryError> {
        if !valid_run_id(run_id) {
            return Err(TelemetryError::InvalidRunId);
        }
        Ok(Self {
            run_id: run_id.into(),
            max_spans: max_spans.min(MAX_SPANS),
            spans: Vec::new(),
            total_duration_ns: 0,
            model_calls: 0,
            model_duration_ns: 0,
            tool_calls: 0,
            tool_duration_ns: 0,
            tool_errors: 0,
            events_recorded: 0,
            terminal_kind: String::new(),
            spans_dropped: 0,
        })
    }

    /// Records a span. Always updates aggregate counters/durations, even when
    /// the span buffer is full (in which case `spans_dropped` is incremented
    /// and `Ok(false)` is returned).
    pub fn record(
        &mut self,
        kind: SpanKind,
        step: u32,
        duration_ns: u64,
        ok: bool,
        label: &str,
    ) -> Result<bool, TelemetryError> {
        if !valid_label(label) {
            return Err(TelemetryError::InvalidLabel);
        }
        match kind {
            SpanKind::Run => {
                self.total_duration_ns = self.total_duration_ns.saturating_add(duration_ns);
            }
            SpanKind::ModelCall => {
                self.model_calls = self.model_calls.saturating_add(1);
                self.model_duration_ns = self.model_duration_ns.saturating_add(duration_ns);
            }
            SpanKind::ToolDispatch => {
                self.tool_calls = self.tool_calls.saturating_add(1);
                self.tool_duration_ns = self.tool_duration_ns.saturating_add(duration_ns);
                if !ok {
                    self.tool_errors = self.tool_errors.saturating_add(1);
                }
            }
        }
        if self.spans.len() < self.max_spans {
            self.spans.push(SpanRecord {
                run_id: self.run_id.clone(),
                kind,
                step,
                duration_ns,
                ok,
                label: label.into(),
            });
            Ok(true)
        } else {
            self.spans_dropped = self.spans_dropped.saturating_add(1);
            Ok(false)
        }
    }

    pub fn spans(&self) -> &[SpanRecord] {
        &self.spans
    }

    pub fn summary(&self) -> RunMetrics {
        RunMetrics {
            run_id: self.run_id.clone(),
            total_duration_ns: self.total_duration_ns,
            model_calls: self.model_calls,
            model_duration_ns: self.model_duration_ns,
            tool_calls: self.tool_calls,
            tool_duration_ns: self.tool_duration_ns,
            tool_errors: self.tool_errors,
            events_recorded: self.events_recorded,
            terminal_kind: self.terminal_kind.clone(),
            spans_dropped: self.spans_dropped,
        }
    }

    /// Serializes stored spans as canonical `version: 1` JSONL.
    pub fn to_jsonl(&self) -> Result<String, TelemetryError> {
        let mut out = String::new();
        for span in &self.spans {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "version".into(),
                serde_json::Value::Number(u64::from(TELEMETRY_VERSION).into()),
            );
            obj.insert("run_id".into(), serde_json::Value::String(span.run_id.clone()));
            obj.insert(
                "kind".into(),
                serde_json::Value::String(span.kind.as_str().into()),
            );
            obj.insert("step".into(), serde_json::Value::Number(u64::from(span.step).into()));
            obj.insert(
                "duration_ns".into(),
                serde_json::Value::Number(span.duration_ns.into()),
            );
            obj.insert("ok".into(), serde_json::Value::Bool(span.ok));
            obj.insert("label".into(), serde_json::Value::String(span.label.clone()));
            let line = serde_json::to_string(&serde_json::Value::Object(obj))
                .map_err(|_| TelemetryError::EncodeError)?;
            out.push_str(&line);
            out.push('\n');
        }
        Ok(out)
    }
}

fn event(kind: EventKind, step: usize, value: impl Into<String>) -> Event {
    Event {
        kind,
        step,
        value: value.into(),
        tool: None,
    }
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Runs the bounded synchronous agent loop while recording content-free timing
/// spans and aggregate metrics into `collector`.
pub fn execute_with_telemetry<M: Model>(
    model: &mut M,
    input: &str,
    max_steps: usize,
    registry: &dyn ToolDispatcher,
    collector: &mut TelemetryCollector,
) -> Result<Vec<Event>, TelemetryError> {
    let max_steps_u32 = u32::try_from(max_steps).map_err(|_| TelemetryError::InvalidMaxSteps)?;
    let run_start = Instant::now();
    let mut events = vec![event(EventKind::Started, 0, input)];
    for step in 1..=max_steps {
        let step_u32 = step as u32;
        let model_start = Instant::now();
        let decision = model.decide(input, &events);
        let model_ns = elapsed_ns(model_start);
        match decision {
            Ok(Decision::Continue(value)) => {
                collector.record(SpanKind::ModelCall, step_u32, model_ns, true, "continue")?;
                events.push(event(EventKind::Continued, step, value));
            }
            Ok(Decision::Call(call)) => {
                collector.record(SpanKind::ModelCall, step_u32, model_ns, true, "call")?;
                let tool_start = Instant::now();
                let outcome = registry.dispatch(&call);
                let tool_ns = elapsed_ns(tool_start);
                let tool_ok = outcome.is_ok();
                let label = if valid_tool_name(&call.name) {
                    call.name.as_str()
                } else {
                    "invalid_tool_name"
                };
                collector.record(SpanKind::ToolDispatch, step_u32, tool_ns, tool_ok, label)?;
                events.push(Event {
                    kind: EventKind::ToolResult,
                    step,
                    value: String::new(),
                    tool: Some(ToolRecord { call, outcome }),
                });
            }
            Ok(Decision::Finish(value)) => {
                collector.record(SpanKind::ModelCall, step_u32, model_ns, true, "finish")?;
                events.push(event(EventKind::Completed, step, value));
                collector.events_recorded = events.len() as u64;
                collector.terminal_kind = "Completed".into();
                collector.record(
                    SpanKind::Run,
                    step_u32,
                    elapsed_ns(run_start),
                    true,
                    "completed",
                )?;
                return Ok(events);
            }
            Err(error) => {
                collector.record(SpanKind::ModelCall, step_u32, model_ns, false, "error")?;
                events.push(event(EventKind::Failed, step, error));
                collector.events_recorded = events.len() as u64;
                collector.terminal_kind = "Failed".into();
                collector.record(
                    SpanKind::Run,
                    step_u32,
                    elapsed_ns(run_start),
                    false,
                    "failed",
                )?;
                return Ok(events);
            }
        }
    }
    events.push(event(EventKind::LimitReached, max_steps, ""));
    collector.events_recorded = events.len() as u64;
    collector.terminal_kind = "LimitReached".into();
    collector.record(
        SpanKind::Run,
        max_steps_u32,
        elapsed_ns(run_start),
        false,
        "limit_reached",
    )?;
    Ok(events)
}
