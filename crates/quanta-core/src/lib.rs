//! Bounded, synchronous agent loop. Model output is data, never a command.
pub mod wire;
pub mod tools;
use tools::{ToolCall, ToolRecord, ToolRegistry, ToolDispatcher};
use std::collections::VecDeque;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision { Continue(String), Finish(String), Call(ToolCall) }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind { Started, Continued, Completed, Failed, LimitReached, ToolResult }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event { pub kind: EventKind, pub step: usize, pub value: String, pub tool: Option<ToolRecord> }
pub trait Model {
    fn decide(&mut self, input: &str, history: &[Event]) -> Result<Decision, String>;
}
fn event(kind: EventKind, step: usize, value: impl Into<String>) -> Event {
    Event { kind, step, value: value.into(), tool: None }
}
/// A run always starts with Started and ends with one terminal event.
pub fn execute<M: Model>(model: &mut M, input: &str, max_steps: usize) -> Vec<Event> {
    execute_with_tools(model, input, max_steps, &ToolRegistry::default())
}
pub fn execute_with_tools<M: Model>(model: &mut M, input: &str, max_steps: usize, registry: &dyn ToolDispatcher) -> Vec<Event> {
    let mut events = vec![event(EventKind::Started, 0, input)];
    for step in 1..=max_steps {
        match model.decide(input, &events) {
            Ok(Decision::Continue(value)) => events.push(event(EventKind::Continued, step, value)),
            Ok(Decision::Call(call)) => {
                let outcome = registry.dispatch(&call);
                events.push(Event { kind: EventKind::ToolResult, step, value: String::new(), tool: Some(ToolRecord { call, outcome }) });
            }
            Ok(Decision::Finish(value)) => {
                events.push(event(EventKind::Completed, step, value));
                return events;
            }
            Err(error) => {
                events.push(event(EventKind::Failed, step, error));
                return events;
            }
        }
    }
    events.push(event(EventKind::LimitReached, max_steps, ""));
    events
}
/// Consumes a predetermined script. Exhaustion is an explicit model error.
pub struct MockModel { script: VecDeque<Result<Decision, String>> }
impl MockModel {
    pub fn new(script: Vec<Result<Decision, String>>) -> Self { Self { script: script.into() } }
}
impl Model for MockModel {
    fn decide(&mut self, _input: &str, _history: &[Event]) -> Result<Decision, String> {
        self.script.pop_front().unwrap_or_else(|| Err("mock script exhausted".into()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scripted_run_preserves_event_order_and_values() {
        let mut model = MockModel::new(vec![Ok(Decision::Continue("thinking".into())), Ok(Decision::Finish("answer".into()))]);
        assert_eq!(execute(&mut model, "task", 3), vec![
            event(EventKind::Started, 0, "task"), event(EventKind::Continued, 1, "thinking"),
            event(EventKind::Completed, 2, "answer")]);
    }
    #[test]
    fn limit_stops_without_consuming_later_decisions() {
        let mut model = MockModel::new(vec![Ok(Decision::Continue("one".into())), Ok(Decision::Finish("two".into()))]);
        assert_eq!(execute(&mut model, "task", 1), vec![
            event(EventKind::Started, 0, "task"), event(EventKind::Continued, 1, "one"),
            event(EventKind::LimitReached, 1, "")]);
        assert_eq!(execute(&mut model, "next", 1).last().unwrap().value, "two");
    }
    #[test]
    fn zero_limit_does_not_call_model() {
        let mut model = MockModel::new(vec![Ok(Decision::Finish("answer".into()))]);
        assert_eq!(execute(&mut model, "task", 0), vec![event(EventKind::Started, 0, "task"), event(EventKind::LimitReached, 0, "")]);
        assert_eq!(execute(&mut model, "task", 1).last().unwrap().value, "answer");
    }
    #[test]
    fn errors_and_exhaustion_are_terminal() {
        let mut model = MockModel::new(vec![Err("offline".into())]);
        assert_eq!(execute(&mut model, "task", 4).last(), Some(&event(EventKind::Failed, 1, "offline")));
        assert_eq!(execute(&mut model, "task", 4).last(), Some(&event(EventKind::Failed, 1, "mock script exhausted")));
    }
    struct HistoryModel;
    impl Model for HistoryModel {
        fn decide(&mut self, input: &str, history: &[Event]) -> Result<Decision, String> {
            assert_eq!(input, "task");
            if history.len() == 1 { Ok(Decision::Continue("first".into())) }
            else { assert_eq!(history[1], event(EventKind::Continued, 1, "first")); Ok(Decision::Finish("done".into())) }
        }
    }
    #[test]
    fn model_receives_prior_events() {
        assert_eq!(execute(&mut HistoryModel, "task", 2).last(), Some(&event(EventKind::Completed, 2, "done")));
    }
}
#[cfg(test)]
mod contract_tests {
    use super::*;
    #[test]
    fn shared_fixture() {
        for line in include_str!("../tests/contract.txt").lines() {
            if line.is_empty() || line.starts_with('#') { continue; }
            let fields: Vec<_> = line.split('|').collect();
            assert_eq!(fields.len(), 4);
            let script = if fields[2] == "-" { vec![] } else {
                fields[2].split(';').map(|item| {
                    let (tag, value) = item.split_once('/').expect("fixture action");
                    match tag {
                        "C" => Ok(Decision::Continue(value.into())),
                        "F" => Ok(Decision::Finish(value.into())),
                        "E" => Err(value.into()),
                        _ => panic!("unknown fixture action"),
                    }
                }).collect()
            };
            let mut model = MockModel::new(script);
            let events = execute(&mut model, fields[0], fields[1].parse().unwrap());
            let actual = events.iter().map(|e| format!("{:?}/{}/{}", e.kind, e.step, e.value)).collect::<Vec<_>>().join(";");
            assert_eq!(actual, fields[3], "fixture: {line}");
        }
    }
}

pub mod wire_model;

pub mod recovery;

pub mod sandbox;

pub mod sandbox_tool;

pub mod journal;

pub mod journaled;

pub mod orchestrator;

pub mod provider;

pub mod telemetry;
