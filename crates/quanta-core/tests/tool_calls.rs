use std::collections::BTreeMap;
use quanta_core::{execute, execute_with_tools, Decision, Event, EventKind, MockModel, Model};
use quanta_core::tools::{ToolCall, ToolError, ToolRegistry, Value};
fn value(spec: &str) -> Value {
    let (kind, raw) = spec.split_once(':').unwrap();
    match kind {
        "s" => Value::Text(raw.into()),
        "i" => Value::Integer(raw.parse().unwrap()),
        "b" => Value::Boolean(raw.parse().unwrap()),
        _ => panic!("bad fixture value"),
    }
}
fn call(name: &str, spec: &str) -> ToolCall {
    let mut arguments = BTreeMap::new();
    if !spec.is_empty() {
        for item in spec.split(',') {
            let (key, rest) = item.split_once(':').unwrap();
            assert!(arguments.insert(key.into(), value(rest)).is_none());
        }
    }
    ToolCall { name: name.into(), arguments }
}
#[test]
fn shared_tool_contract() {
    let mut count = 0;
    for line in include_str!("tools_contract.txt").lines().filter(|l| !l.starts_with('#')) {
        let fields: Vec<_> = line.split('|').collect();
        assert_eq!(fields.len(), 4);
        let mut registry = ToolRegistry::default();
        if fields[0] != "-" { registry.enable(fields[0]).unwrap(); }
        let expected = match fields[3] {
            "e:UnknownTool" => Err(ToolError::UnknownTool),
            "e:InvalidArguments" => Err(ToolError::InvalidArguments),
            "e:Overflow" => Err(ToolError::Overflow),
            other => Ok(value(other)),
        };
        assert_eq!(registry.dispatch(&call(fields[1], fields[2])), expected, "{line}");
        count += 1;
    }
    assert_eq!(count, 17);
}
#[test]
fn echo_limit_is_utf8_bytes() {
    let mut registry = ToolRegistry::default();
    registry.enable("echo").unwrap();
    for (n, valid) in [(2048, true), (2049, false)] {
        let text = "é".repeat(n);
        let c = ToolCall { name: "echo".into(), arguments: BTreeMap::from([("text".into(), Value::Text(text.clone()))]) };
        assert_eq!(registry.dispatch(&c), if valid { Ok(Value::Text(text)) } else { Err(ToolError::InvalidArguments) });
    }
}
struct Observer(bool);
impl Model for Observer {
    fn decide(&mut self, _: &str, history: &[Event]) -> Result<Decision, String> {
        if !self.0 { self.0 = true; return Ok(Decision::Call(call("echo", "text:s:hi"))); }
        assert_eq!(history.last().unwrap().tool.as_ref().unwrap().outcome, Ok(Value::Text("hi".into())));
        Ok(Decision::Finish("done".into()))
    }
}
#[test]
fn result_is_visible_and_call_consumes_a_step() {
    let mut registry = ToolRegistry::default();
    registry.enable("echo").unwrap();
    let events = execute_with_tools(&mut Observer(false), "task", 2, &registry);
    assert_eq!(events.iter().map(|e| &e.kind).collect::<Vec<_>>(), vec![&EventKind::Started, &EventKind::ToolResult, &EventKind::Completed]);
    let mut mock = MockModel::new(vec![Ok(Decision::Call(call("echo", "text:s:hi"))), Ok(Decision::Finish("later".into()))]);
    let limited = execute(&mut mock, "task", 1);
    assert_eq!(limited[1].tool.as_ref().unwrap().outcome, Err(ToolError::UnknownTool));
    assert_eq!(limited.last().unwrap().kind, EventKind::LimitReached);
    assert_eq!(execute(&mut mock, "next", 1).last().unwrap().value, "later");
}

struct StubDispatcher(std::cell::Cell<usize>);
impl quanta_core::tools::ToolDispatcher for StubDispatcher {
    fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
        assert_eq!(call.name, "custom");
        self.0.set(self.0.get() + 1);
        Ok(Value::Text("stub".into()))
    }
}
#[test]
fn trusted_dispatcher_is_pluggable_and_respects_step_budget() {
    let stub = StubDispatcher(std::cell::Cell::new(0));
    let mut model = MockModel::new(vec![Ok(Decision::Call(call("custom", ""))), Ok(Decision::Finish("done".into()))]);
    execute_with_tools(&mut model, "task", 0, &stub);
    assert_eq!(stub.0.get(), 0);
    let events = execute_with_tools(&mut model, "task", 2, &stub);
    assert_eq!(stub.0.get(), 1);
    assert_eq!(events[1].tool.as_ref().unwrap().outcome, Ok(Value::Text("stub".into())));
    assert_eq!(events.last().unwrap().kind, EventKind::Completed);
}
