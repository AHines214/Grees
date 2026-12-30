use quanta_core::tools::{Field, RegisteredTools, RegistrationError, ToolCall, ToolDispatcher, ToolError, Value};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
fn call(args: BTreeMap<String, Value>) -> ToolCall { ToolCall { name: "demo".into(), arguments: args } }
fn valid() -> BTreeMap<String, Value> {
    BTreeMap::from([("text".into(), Value::Text("éé".into())), ("n".into(), Value::Integer(1)), ("flag".into(), Value::Boolean(true))])
}
#[test]
fn registration_and_validation_are_fail_closed() {
    let mut registry = RegisteredTools::default();
    assert_eq!(registry.dispatch(&call(valid())), Err(ToolError::UnknownTool));
    let noop = || Box::new(|_: &ToolCall| Ok(Value::Boolean(false))) as Box<dyn Fn(&ToolCall) -> Result<Value, ToolError>>;
    assert_eq!(registry.register("Bad", BTreeMap::new(), Field::Integer, noop()), Err(RegistrationError::InvalidName));
    assert_eq!(registry.register("bad", BTreeMap::from([("text".into(), Field::Text { max_bytes: 4097 })]), Field::Integer, noop()), Err(RegistrationError::InvalidSchema));
    assert_eq!(registry.register("bad", (0..33).map(|i| (format!("a{i}"), Field::Integer)).collect(), Field::Integer, noop()), Err(RegistrationError::InvalidSchema));
    let schema = BTreeMap::from([("text".into(), Field::Text { max_bytes: 4 }), ("n".into(), Field::Integer), ("flag".into(), Field::Boolean)]);
    let count = Rc::new(Cell::new(0)); let captured = count.clone();
    registry.register("demo", schema, Field::Integer, Box::new(move |_| { captured.set(captured.get() + 1); Ok(Value::Integer(7)) })).unwrap();
    assert_eq!(registry.register("demo", BTreeMap::new(), Field::Integer, noop()), Err(RegistrationError::Duplicate));
    let mut missing = valid(); missing.remove("n");
    let mut extra = valid(); extra.insert("other".into(), Value::Integer(0));
    let mut wrong = valid(); wrong.insert("n".into(), Value::Boolean(true));
    let mut long = valid(); long.insert("text".into(), Value::Text("ééa".into()));
    for args in [missing, extra, wrong, long] { assert_eq!(registry.dispatch(&call(args)), Err(ToolError::InvalidArguments)); }
    assert_eq!(count.get(), 0);
    assert_eq!(registry.dispatch(&call(valid())), Ok(Value::Integer(7)));
    assert_eq!(count.get(), 1);
}
#[test]
fn registered_output_is_checked_after_handler_returns() {
    let mut registry = RegisteredTools::default();
    registry.register("small", BTreeMap::new(), Field::Text { max_bytes: 4096 }, Box::new(|_| Ok(Value::Text("é".repeat(2048))))).unwrap();
    registry.register("large", BTreeMap::new(), Field::Text { max_bytes: 4096 }, Box::new(|_| Ok(Value::Text("é".repeat(2049))))).unwrap();
    registry.register("error", BTreeMap::new(), Field::Integer, Box::new(|_| Err(ToolError::Overflow))).unwrap();
    let make = |name: &str| ToolCall { name: name.into(), arguments: BTreeMap::new() };
    assert_eq!(registry.dispatch(&make("small")), Ok(Value::Text("é".repeat(2048))));
    assert_eq!(registry.dispatch(&make("large")), Err(ToolError::InvalidResult));
    assert_eq!(registry.dispatch(&make("error")), Err(ToolError::Overflow));
}
#[test]
fn result_schema_is_per_tool() {
    let mut r = RegisteredTools::default();
    let cases = [
        ("text_ok", Field::Text { max_bytes: 2 }, Value::Text("é".into()), true),
        ("text_long", Field::Text { max_bytes: 2 }, Value::Text("éa".into()), false),
        ("wrong", Field::Integer, Value::Boolean(true), false),
        ("integer", Field::Integer, Value::Integer(i64::MIN), true),
        ("bool", Field::Boolean, Value::Boolean(false), true),
        ("empty", Field::Text { max_bytes: 0 }, Value::Text("".into()), true),
    ];
    for (name, field, value, valid) in cases {
        let returned = value.clone();
        r.register(name, BTreeMap::new(), field, Box::new(move |_| Ok(returned.clone()))).unwrap();
        let call = ToolCall { name: name.into(), arguments: BTreeMap::new() };
        assert_eq!(r.dispatch(&call), if valid { Ok(value) } else { Err(ToolError::InvalidResult) });
    }
    assert_eq!(r.register("bad_result", BTreeMap::new(), Field::Text { max_bytes: 4097 }, Box::new(|_| Ok(Value::Boolean(true)))), Err(RegistrationError::InvalidSchema));
}
