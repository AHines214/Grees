use quanta_core::wire::{parse_tool_call, MAX_WIRE_BYTES};
use quanta_core::tools::Value;
#[test]
fn shared_cases() {
    for (i, line) in include_str!("wire_cases.txt").lines().enumerate() {
        assert_eq!(parse_tool_call(line[1..].as_bytes()).is_ok(), line.starts_with('+'), "case {}", i + 1);
    }
}
#[test]
fn translated_values() {
    let call = parse_tool_call(br#"{"version":1,"name":"echo","arguments":{"x":-12,"s":"\u00e9","b":true}}"#).unwrap();
    assert_eq!(call.name, "echo");
    assert_eq!(call.arguments["x"], Value::Integer(-12));
    assert_eq!(call.arguments["s"], Value::Text("\u{00e9}".into()));
    assert_eq!(call.arguments["b"], Value::Boolean(true));
}
#[test]
fn bounds_and_invalid_utf8() {
    let base = br#"{"version":1,"name":"a","arguments":{}}"#;
    let mut padded = base.to_vec();
    padded.resize(MAX_WIRE_BYTES, b' ');
    assert!(parse_tool_call(&padded).is_ok());
    padded.push(b' ');
    assert!(parse_tool_call(&padded).is_err());
    assert!(parse_tool_call(b"\xff").is_err());
    let string_call = |n| format!(r#"{{"version":1,"name":"a","arguments":{{"x":"{}"}}}}"#, "\u{00e9}".repeat(n));
    assert!(parse_tool_call(string_call(2048).as_bytes()).is_ok());
    assert!(parse_tool_call(string_call(2049).as_bytes()).is_err());
    let args_call = |n| {
        let args = (0..n).map(|i| format!(r#""a{}":true"#, i)).collect::<Vec<_>>().join(",");
        format!(r#"{{"version":1,"name":"a","arguments":{{{}}}}}"#, args)
    };
    assert!(parse_tool_call(args_call(32).as_bytes()).is_ok());
    assert!(parse_tool_call(args_call(33).as_bytes()).is_err());
}
#[test]
fn decode_does_not_enable_or_authorize() {
    use quanta_core::tools::{ToolRegistry, ToolError};
    let call = parse_tool_call(br#"{"version":1,"name":"echo","arguments":{"text":"hi"}}"#).unwrap();
    let mut registry = ToolRegistry::default();
    assert_eq!(registry.dispatch(&call), Err(ToolError::UnknownTool));
    registry.enable("echo").unwrap();
    assert_eq!(registry.dispatch(&call), Ok(Value::Text("hi".into())));
    let invalid = parse_tool_call(br#"{"version":1,"name":"echo","arguments":{"text":true}}"#).unwrap();
    assert_eq!(registry.dispatch(&invalid), Err(ToolError::InvalidArguments));
}
