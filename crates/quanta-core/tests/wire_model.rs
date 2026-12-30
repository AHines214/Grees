use quanta_core::{execute_with_tools, Event, EventKind};
use quanta_core::tools::{ToolCall, ToolDispatcher, ToolError, ToolRegistry, Value};
use quanta_core::wire_model::{WireDecision, WireModel, WireSource};
use std::{cell::Cell, collections::VecDeque};
struct Source(VecDeque<WireDecision>);
impl WireSource for Source {
    fn decide(&mut self, _: &str, _: &[Event]) -> Result<WireDecision, String> {
        self.0.pop_front().ok_or_else(|| "exhausted".into())
    }
}
struct Counter(Cell<usize>);
impl ToolDispatcher for Counter {
    fn dispatch(&self, _: &ToolCall) -> Result<Value, ToolError> {
        self.0.set(self.0.get() + 1);
        Ok(Value::Boolean(true))
    }
}
fn model(items: Vec<WireDecision>) -> WireModel<Source> {
    WireModel { source: Source(items.into()) }
}
fn call(raw: &[u8]) -> WireDecision { WireDecision::Call(raw.to_vec()) }
const VALID: &[u8] = br#"{"version":1,"name":"echo","arguments":{"text":"hi"}}"#;
#[test]
fn malformed_and_oversized_fail_before_dispatch() {
    for raw in [b"secret invalid".to_vec(), vec![b' '; 16385]] {
        let counter = Counter(Cell::new(0));
        let events = execute_with_tools(&mut model(vec![call(&raw)]), "x", 2, &counter);
        assert_eq!(counter.0.get(), 0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].kind, EventKind::Failed);
        assert_eq!(events[1].value, "invalid tool call");
    }
}
#[test]
fn valid_call_still_needs_explicit_dispatch_policy() {
    let events = execute_with_tools(&mut model(vec![call(VALID)]), "x", 1, &ToolRegistry::default());
    assert_eq!(events[1].tool.as_ref().unwrap().outcome, Err(ToolError::UnknownTool));
    let counter = Counter(Cell::new(0));
    let script = vec![WireDecision::Continue("next".into()), call(VALID), WireDecision::Finish("ok".into())];
    let events = execute_with_tools(&mut model(script), "x", 3, &counter);
    assert_eq!(counter.0.get(), 1);
    assert_eq!(events[1].kind, EventKind::Continued);
    assert_eq!(events[2].kind, EventKind::ToolResult);
    assert_eq!(events[3].kind, EventKind::Completed);
    assert_eq!(events[3].value, "ok");
}
