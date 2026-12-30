#![no_main]

use quanta_core::sandbox_tool::{encode_tool_call, parse_tool_result};
use quanta_core::tools::{Field, ToolCall, ToolError, Value};
use quanta_core::wire::parse_tool_call;
use libfuzzer_sys::fuzz_target;
use serde_json::json;
use std::collections::BTreeMap;

// The generator supplies typed values. Only serialized protocol messages reach the codecs.
fuzz_target!(|data: &[u8]| {
    let mut bytes = [0; 8];
    let count = data.len().min(bytes.len());
    bytes[..count].copy_from_slice(&data[..count]);
    let number = i64::from_le_bytes(bytes);
    let flag = number & 1 != 0;
    // Each escaped control byte can add five bytes. With 768 input bytes
    // and plain padding, even 4096 decoded bytes fit the 8192-byte envelope.
    let mut text = String::from_utf8_lossy(&data[..data.len().min(768)]).into_owned();
    if number & 2 != 0 {
        let remaining = 4096 - text.len();
        let padding = (number as usize >> 2) % (1 + remaining);
        text.push_str(&"x".repeat(padding));
    }

    let call = ToolCall {
        name: "sample".into(),
        arguments: BTreeMap::from([
            ("message".into(), Value::Text(text.clone())),
            ("count".into(), Value::Integer(number)),
            ("enabled".into(), Value::Boolean(flag)),
        ]),
    };
    let request = encode_tool_call(&call).unwrap();
    assert_eq!(parse_tool_call(&request).unwrap(), call);

    let (field, scalar, expected) = match number.rem_euclid(3) {
        0 => (Field::Integer, json!(number), Value::Integer(number)),
        1 => (Field::Boolean, json!(flag), Value::Boolean(flag)),
        _ => (Field::Text { max_bytes: 4096 }, json!(text), Value::Text(text)),
    };
    let reply = json!({"version": 1, "ok": true, "value": scalar});
    let encoded = serde_json::to_vec(&reply).unwrap();
    assert_eq!(parse_tool_result(&encoded, field), Ok(Ok(expected)));

    let errors = [
        ("overflow", ToolError::Overflow),
        ("invalid_arguments", ToolError::InvalidArguments),
        ("invalid_result", ToolError::InvalidResult),
        ("unknown_tool", ToolError::UnknownTool),
    ];
    let (code, error) = &errors[bytes[7] as usize % errors.len()];
    let reply = json!({"version": 1, "ok": false, "error": code});
    let encoded = serde_json::to_vec(&reply).unwrap();
    assert_eq!(parse_tool_result(&encoded, field), Ok(Err(error.clone())));
});
