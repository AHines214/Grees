//! Bounded synchronous concurrent orchestration for agent runs.
//!
//! Runs a validated batch of [`TaskSpec`] items on a bounded pool of OS threads
//! (`std::thread::scope`), pulling tasks from a shared queue and returning
//! [`TaskOutcome`] records sorted by submission index.
//!
//! # Security & Scope Boundaries
//! - Worker threads share the host process memory and credentials. Run trusted
//!   code only unless the caller supplies an isolated/sandboxed
//!   [`ToolDispatcher`] implementation.
//! - Not an async runtime, not a fairness/priority scheduler, and not
//!   distributed execution.
//! - Cancellation is cooperative: the shared [`AtomicBool`] is checked before
//!   starting each task and before each `model.decide()` call, so an already
//!   executing `model.decide()` or tool call cannot be preempted mid-call.
//! - Panic isolation uses [`std::panic::catch_unwind`], which catches unwinding
//!   panics only (not `panic = "abort"`, signals, or non-terminating loops).
use crate::journaled::execute_with_tools_journaled;
use crate::tools::ToolDispatcher;
use crate::{execute_with_tools, Decision, Event, EventKind, Model};
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const MAX_CONCURRENCY: usize = 64;
pub const MAX_TASKS: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrchestratorError {
    InvalidConfig(&'static str),
    DuplicateRunId,
}

impl fmt::Display for OrchestratorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OrchestratorError::InvalidConfig(msg) => write!(f, "invalid orchestrator config: {msg}"),
            OrchestratorError::DuplicateRunId => write!(f, "duplicate run_id in batch"),
        }
    }
}

impl std::error::Error for OrchestratorError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Completed,
    Failed,
    LimitReached,
    Cancelled,
    Panicked,
}

pub struct TaskSpec {
    pub run_id: String,
    pub input: String,
    pub max_steps: usize,
    pub model: Box<dyn Model + Send>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskOutcome {
    pub index: usize,
    pub run_id: String,
    pub status: RunStatus,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug)]
pub struct OrchestratorConfig {
    pub max_concurrency: usize,
    pub cancel: Arc<AtomicBool>,
}

fn valid_run_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn terminal_failed_events(input: String, message: &str) -> Vec<Event> {
    vec![
        Event {
            kind: EventKind::Started,
            step: 0,
            value: input,
            tool: None,
        },
        Event {
            kind: EventKind::Failed,
            step: 0,
            value: message.into(),
            tool: None,
        },
    ]
}

struct CancellingModel<'a> {
    inner: &'a mut (dyn Model + Send),
    cancel: &'a AtomicBool,
    cancelled: bool,
}

impl<'a> Model for CancellingModel<'a> {
    fn decide(&mut self, input: &str, history: &[Event]) -> Result<Decision, String> {
        if self.cancel.load(Ordering::SeqCst) {
            self.cancelled = true;
            return Err("cancelled".into());
        }
        self.inner.decide(input, history)
    }
}

fn validate_batch(
    tasks: &[TaskSpec],
    config: &OrchestratorConfig,
) -> Result<(), OrchestratorError> {
    if config.max_concurrency == 0 || config.max_concurrency > MAX_CONCURRENCY {
        return Err(OrchestratorError::InvalidConfig(
            "max_concurrency must be in 1..=MAX_CONCURRENCY",
        ));
    }
    if tasks.len() > MAX_TASKS {
        return Err(OrchestratorError::InvalidConfig(
            "tasks length exceeds MAX_TASKS",
        ));
    }
    let mut seen: HashSet<&str> = HashSet::with_capacity(tasks.len());
    for task in tasks {
        if !valid_run_id(&task.run_id) {
            return Err(OrchestratorError::InvalidConfig("invalid run_id"));
        }
        if !seen.insert(task.run_id.as_str()) {
            return Err(OrchestratorError::DuplicateRunId);
        }
    }
    Ok(())
}

fn outcome_from_result(
    index: usize,
    run_id: String,
    input: String,
    result: Result<(Vec<Event>, bool), Box<dyn std::any::Any + Send>>,
) -> TaskOutcome {
    match result {
        Ok((events, cancelled)) => {
            let status = if cancelled {
                RunStatus::Cancelled
            } else {
                match events.last().map(|e| &e.kind) {
                    Some(EventKind::Completed) => RunStatus::Completed,
                    Some(EventKind::Failed) => RunStatus::Failed,
                    Some(EventKind::LimitReached) => RunStatus::LimitReached,
                    _ => RunStatus::Failed,
                }
            };
            TaskOutcome {
                index,
                run_id,
                status,
                events,
            }
        }
        Err(_) => TaskOutcome {
            index,
            run_id,
            status: RunStatus::Panicked,
            events: terminal_failed_events(input, "task panicked"),
        },
    }
}

fn run_one_task(
    index: usize,
    task: TaskSpec,
    dispatcher: &(dyn ToolDispatcher + Send + Sync),
    config: &OrchestratorConfig,
) -> TaskOutcome {
    let run_id = task.run_id;
    let input = task.input;
    let max_steps = task.max_steps;
    let model = task.model;

    if config.cancel.load(Ordering::SeqCst) {
        return TaskOutcome {
            index,
            run_id,
            status: RunStatus::Cancelled,
            events: terminal_failed_events(input, "cancelled"),
        };
    }

    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let mut model = model;
        let mut wrapper = CancellingModel {
            inner: &mut *model,
            cancel: &config.cancel,
            cancelled: false,
        };
        let events = execute_with_tools(&mut wrapper, &input, max_steps, dispatcher);
        let cancelled = wrapper.cancelled;
        drop(wrapper);
        drop(model);
        (events, cancelled)
    }));

    outcome_from_result(index, run_id, input, result)
}

fn run_one_task_journaled(
    index: usize,
    task: TaskSpec,
    dispatcher: &(dyn ToolDispatcher + Send + Sync),
    config: &OrchestratorConfig,
    journal_dir: &Path,
) -> TaskOutcome {
    let run_id = task.run_id;
    let input = task.input;
    let max_steps = task.max_steps;
    let model = task.model;

    if config.cancel.load(Ordering::SeqCst) {
        return TaskOutcome {
            index,
            run_id,
            status: RunStatus::Cancelled,
            events: terminal_failed_events(input, "cancelled"),
        };
    }

    let journal_path = journal_dir.join(format!("{run_id}.aegj"));
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let mut model = model;
        let mut wrapper = CancellingModel {
            inner: &mut *model,
            cancel: &config.cancel,
            cancelled: false,
        };
        let exec_res = execute_with_tools_journaled(
            &mut wrapper,
            &input,
            max_steps,
            dispatcher,
            &journal_path,
            &run_id,
        );
        let cancelled = wrapper.cancelled;
        drop(wrapper);
        drop(model);
        (exec_res, cancelled)
    }));

    match result {
        Ok((Ok(events), cancelled)) => outcome_from_result(index, run_id, input, Ok((events, cancelled))),
        Ok((Err(journal_err), _)) => TaskOutcome {
            index,
            run_id,
            status: RunStatus::Failed,
            events: terminal_failed_events(input, &journal_err.to_string()),
        },
        Err(_) => TaskOutcome {
            index,
            run_id,
            status: RunStatus::Panicked,
            events: terminal_failed_events(input, "task panicked"),
        },
    }
}

fn execute_pool<F>(
    tasks: Vec<TaskSpec>,
    dispatcher: Arc<dyn ToolDispatcher + Send + Sync>,
    config: &OrchestratorConfig,
    run_task: F,
) -> Vec<TaskOutcome>
where
    F: Fn(usize, TaskSpec, &(dyn ToolDispatcher + Send + Sync), &OrchestratorConfig) -> TaskOutcome
        + Sync,
{
    let task_count = tasks.len();
    let worker_count = config.max_concurrency.min(task_count);
    let queue: Mutex<VecDeque<(usize, TaskSpec)>> =
        Mutex::new(tasks.into_iter().enumerate().collect());
    let outcomes: Mutex<Vec<TaskOutcome>> = Mutex::new(Vec::with_capacity(task_count));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue_ref = &queue;
            let outcomes_ref = &outcomes;
            let dispatcher_ref = dispatcher.as_ref();
            let run_task_ref = &run_task;
            scope.spawn(move || loop {
                let next = {
                    let mut guard = match queue_ref.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    guard.pop_front()
                };
                let (index, task) = match next {
                    Some(item) => item,
                    None => break,
                };
                let outcome = run_task_ref(index, task, dispatcher_ref, config);
                let mut guard = match outcomes_ref.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.push(outcome);
            });
        }
    });

    let mut results = match outcomes.into_inner() {
        Ok(v) => v,
        Err(poisoned) => poisoned.into_inner(),
    };
    results.sort_by_key(|outcome| outcome.index);
    results
}

/// Validates and executes a bounded batch of tasks concurrently, returning
/// outcomes ordered by submission index.
pub fn run_batch(
    tasks: Vec<TaskSpec>,
    dispatcher: Arc<dyn ToolDispatcher + Send + Sync>,
    config: &OrchestratorConfig,
) -> Result<Vec<TaskOutcome>, OrchestratorError> {
    validate_batch(&tasks, config)?;
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    Ok(execute_pool(tasks, dispatcher, config, run_one_task))
}

/// Validates and executes a bounded batch of tasks concurrently, persisting
/// each started task's journal to `<journal_dir>/<run_id>.aegj` via
/// [`execute_with_tools_journaled`].
///
/// Design notes:
/// - `journal_dir` must already exist and be a directory. Because each `run_id`
///   is restricted to ASCII `[a-zA-Z0-9_-]{1,64}`, `<run_id>.aegj` cannot
///   escape `journal_dir`.
/// - Pre-cancelled tasks return [`RunStatus::Cancelled`] **without** creating a
///   journal file (so every `.aegj` file written to disk remains valid under
///   `recovery::validate`). Mid-run cancelled tasks persist `Failed` at
///   `step >= 1`.
/// - Existing `<run_id>.aegj` files are never overwritten: journal creation
///   errors fail closed for that task as [`RunStatus::Failed`] without
///   affecting sibling tasks.
/// - Panicking tasks are isolated as [`RunStatus::Panicked`]; stack unwinding
///   drops `JournalWriter` so its `.lock` file is released and any in-flight
///   `ToolIntent` remains recoverable as `IndeterminateTool`.
pub fn run_batch_journaled(
    tasks: Vec<TaskSpec>,
    dispatcher: Arc<dyn ToolDispatcher + Send + Sync>,
    config: &OrchestratorConfig,
    journal_dir: &Path,
) -> Result<Vec<TaskOutcome>, OrchestratorError> {
    if !journal_dir.is_dir() {
        return Err(OrchestratorError::InvalidConfig(
            "journal_dir must be an existing directory",
        ));
    }
    validate_batch(&tasks, config)?;
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    Ok(execute_pool(
        tasks,
        dispatcher,
        config,
        |index, task, dispatcher, cfg| {
            run_one_task_journaled(index, task, dispatcher, cfg, journal_dir)
        },
    ))
}
