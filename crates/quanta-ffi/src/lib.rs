//! Minimal, caller-owned-buffer, panic-safe C ABI for `quanta-core`.
//!
//! All buffers are allocated and freed by the caller; no Rust heap pointers
//! ever cross the FFI boundary. Every exported function catches Rust panics
//! with `std::panic::catch_unwind` and returns a stable `i32` status code.
//!
//! Status codes:
//! - `0`: OK
//! - `1`: NULL_OR_INVALID_PTR
//! - `2`: BUFFER_TOO_SMALL (required length written to `*out_len`)
//! - `3`: INVALID_INPUT
//! - `4`: INTERNAL_PANIC

use quanta_core::recovery::{self, Record, Status};
use quanta_core::sandbox_tool::encode_tool_call;
use quanta_core::tools::{ToolCall, ToolError, ToolRegistry, Value};
use quanta_core::wire::{parse_tool_call, MAX_WIRE_BYTES};
use quanta_core::{execute_with_tools, Decision, EventKind, MockModel};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::slice;

pub const ABI_VERSION: u32 = 1;
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

pub const STATUS_OK: i32 = 0;
pub const STATUS_NULL_OR_INVALID_PTR: i32 = 1;
pub const STATUS_BUFFER_TOO_SMALL: i32 = 2;
pub const STATUS_INVALID_INPUT: i32 = 3;
pub const STATUS_INTERNAL_PANIC: i32 = 4;

unsafe fn read_input<'a>(in_ptr: *const u8, in_len: usize) -> Result<&'a [u8], i32> {
    if in_len > MAX_INPUT_BYTES {
        return Err(STATUS_INVALID_INPUT);
    }
    if in_len == 0 {
        return Ok(&[]);
    }
    if in_ptr.is_null() {
        return Err(STATUS_NULL_OR_INVALID_PTR);
    }
    Ok(slice::from_raw_parts(in_ptr, in_len))
}

unsafe fn write_output(bytes: &[u8], out_ptr: *mut u8, out_cap: usize, out_len: *mut usize) -> i32 {
    *out_len = bytes.len();
    if out_cap < bytes.len() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if !bytes.is_empty() {
        if out_ptr.is_null() {
            return STATUS_NULL_OR_INVALID_PTR;
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), out_ptr, bytes.len());
    }
    STATUS_OK
}

unsafe fn ffi_call<F>(
    in_ptr: *const u8,
    in_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
    f: F,
) -> i32
where
    F: FnOnce(&[u8]) -> Result<Vec<u8>, i32>,
{
    if out_len.is_null() {
        return STATUS_NULL_OR_INVALID_PTR;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let input = read_input(in_ptr, in_len)?;
        f(input)
    }));
    match outcome {
        Ok(Ok(bytes)) => write_output(&bytes, out_ptr, out_cap, out_len),
        Ok(Err(code)) => {
            *out_len = 0;
            code
        }
        Err(_) => {
            *out_len = 0;
            STATUS_INTERNAL_PANIC
        }
    }
}

fn valid_wire_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    s.len() <= 64
        && matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn encode_scalar(val: &Value) -> serde_json::Value {
    match val {
        Value::Text(s) => serde_json::Value::String(s.clone()),
        Value::Integer(n) => serde_json::Value::Number((*n).into()),
        Value::Boolean(b) => serde_json::Value::Bool(*b),
    }
}

fn tool_error_code(err: &ToolError) -> &'static str {
    match err {
        ToolError::UnknownTool => "unknown_tool",
        ToolError::InvalidArguments => "invalid_arguments",
        ToolError::Overflow => "overflow",
        ToolError::InvalidResult => "invalid_result",
    }
}

struct StrictU32(u32);
impl<'de> Deserialize<'de> for StrictU32 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictU32;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("u32 integer")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                u32::try_from(v)
                    .map(StrictU32)
                    .map_err(|_| E::custom("u32 range"))
            }
        }
        d.deserialize_any(V)
    }
}

struct StrictU64(u64);
impl<'de> Deserialize<'de> for StrictU64 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictU64;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("u64 integer")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictU64(v))
            }
        }
        d.deserialize_any(V)
    }
}

struct StrictString(String);
impl<'de> Deserialize<'de> for StrictString {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictString;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StrictString(v.to_owned()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StrictString(v))
            }
        }
        d.deserialize_any(V)
    }
}

struct StrictScalar(Value);
impl<'de> Deserialize<'de> for StrictScalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictScalar;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("bounded scalar")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(StrictScalar(Value::Boolean(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(StrictScalar(Value::Integer(v)))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(|n| StrictScalar(Value::Integer(n)))
                    .map_err(|_| E::custom("integer range"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v.len() > 4096 {
                    return Err(E::custom("text length"));
                }
                Ok(StrictScalar(Value::Text(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                if v.len() > 4096 {
                    return Err(E::custom("text length"));
                }
                Ok(StrictScalar(Value::Text(v)))
            }
        }
        d.deserialize_any(V)
    }
}

struct StrictArgs(BTreeMap<String, Value>);
impl<'de> Deserialize<'de> for StrictArgs {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictArgs;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("argument object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut args = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if args.len() >= 32 || !valid_wire_name(&key) || args.contains_key(&key) {
                        return Err(de::Error::custom("invalid argument key"));
                    }
                    let val = map.next_value::<StrictScalar>()?.0;
                    args.insert(key, val);
                }
                Ok(StrictArgs(args))
            }
        }
        d.deserialize_map(V)
    }
}

struct StrictToolCall(ToolCall);
impl<'de> Deserialize<'de> for StrictToolCall {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictToolCall;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("tool-call object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (mut version, mut name, mut args) = (None, None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" if version.is_none() => {
                            version = Some(map.next_value::<StrictU64>()?.0)
                        }
                        "name" if name.is_none() => {
                            name = Some(map.next_value::<StrictString>()?.0)
                        }
                        "arguments" if args.is_none() => {
                            args = Some(map.next_value::<StrictArgs>()?.0)
                        }
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                let name = name.ok_or_else(|| de::Error::custom("missing name"))?;
                if version != Some(1) || !valid_wire_name(&name) {
                    return Err(de::Error::custom("invalid envelope"));
                }
                let arguments = args.ok_or_else(|| de::Error::custom("missing arguments"))?;
                let call = ToolCall { name, arguments };
                let encoded = encode_tool_call(&call).map_err(|_| de::Error::custom("call bounds"))?;
                if encoded.len() > MAX_WIRE_BYTES {
                    return Err(de::Error::custom("call too large"));
                }
                Ok(StrictToolCall(call))
            }
        }
        d.deserialize_map(V)
    }
}

struct ScriptItem(Result<Decision, String>);
impl<'de> Deserialize<'de> for ScriptItem {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ScriptItem;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("script action object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (mut action, mut value, mut call) = (None, None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "action" if action.is_none() => {
                            action = Some(map.next_value::<StrictString>()?.0)
                        }
                        "value" if value.is_none() => {
                            value = Some(map.next_value::<StrictString>()?.0)
                        }
                        "call" if call.is_none() => {
                            call = Some(map.next_value::<StrictToolCall>()?.0)
                        }
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                let action = action.ok_or_else(|| de::Error::custom("missing action"))?;
                match (action.as_str(), value, call) {
                    ("continue", Some(v), None) => Ok(ScriptItem(Ok(Decision::Continue(v)))),
                    ("finish", Some(v), None) => Ok(ScriptItem(Ok(Decision::Finish(v)))),
                    ("error", Some(v), None) => Ok(ScriptItem(Err(v))),
                    ("call", None, Some(c)) => Ok(ScriptItem(Ok(Decision::Call(c)))),
                    _ => Err(de::Error::custom("invalid script action")),
                }
            }
        }
        d.deserialize_map(V)
    }
}

struct MockRequest {
    input: String,
    max_steps: u32,
    enabled_tools: Vec<String>,
    script: Vec<Result<Decision, String>>,
}

impl<'de> Deserialize<'de> for MockRequest {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MockRequest;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("mock execution request")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (mut input, mut max_steps, mut enabled_tools, mut script) =
                    (None, None, None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "input" if input.is_none() => {
                            input = Some(map.next_value::<StrictString>()?.0)
                        }
                        "max_steps" if max_steps.is_none() => {
                            max_steps = Some(map.next_value::<StrictU32>()?.0)
                        }
                        "enabled_tools" if enabled_tools.is_none() => {
                            let items: Vec<StrictString> = map.next_value()?;
                            enabled_tools = Some(items.into_iter().map(|s| s.0).collect());
                        }
                        "script" if script.is_none() => {
                            let items: Vec<ScriptItem> = map.next_value()?;
                            script = Some(items.into_iter().map(|s| s.0).collect());
                        }
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                Ok(MockRequest {
                    input: input.ok_or_else(|| de::Error::custom("missing input"))?,
                    max_steps: max_steps.ok_or_else(|| de::Error::custom("missing max_steps"))?,
                    enabled_tools: enabled_tools
                        .ok_or_else(|| de::Error::custom("missing enabled_tools"))?,
                    script: script.ok_or_else(|| de::Error::custom("missing script"))?,
                })
            }
        }
        d.deserialize_map(V)
    }
}

struct RecoveryItem(Record);
impl<'de> Deserialize<'de> for RecoveryItem {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RecoveryItem;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("recovery record object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (mut kind, mut value) = (None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "kind" if kind.is_none() => {
                            kind = Some(map.next_value::<StrictString>()?.0)
                        }
                        "value" if value.is_none() => {
                            value = Some(map.next_value::<StrictU32>()?.0)
                        }
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                let kind = kind.ok_or_else(|| de::Error::custom("missing kind"))?;
                let value = value.ok_or_else(|| de::Error::custom("missing value"))?;
                let record = match kind.as_str() {
                    "started" => Record::Started { max_steps: value },
                    "continued" => Record::Continued { step: value },
                    "tool_intent" => Record::ToolIntent { step: value },
                    "tool_outcome" => Record::ToolOutcome { step: value },
                    "completed" => Record::Completed { step: value },
                    "failed" => Record::Failed { step: value },
                    "limit_reached" => Record::LimitReached { step: value },
                    _ => return Err(de::Error::custom("unknown kind")),
                };
                Ok(RecoveryItem(record))
            }
        }
        d.deserialize_map(V)
    }
}

/// Returns the C ABI contract version (`1`).
#[no_mangle]
pub extern "C" fn quanta_abi_version() -> u32 {
    ABI_VERSION
}

/// Parses a `version: 1` tool-call JSON document and writes canonical JSON into
/// the caller-owned output buffer.
///
/// # Safety
/// - `out_len` must be a valid writable pointer to `usize`.
/// - If `in_len > 0`, `in_ptr` must be valid for reads of `in_len` bytes.
/// - If `out_cap > 0`, `out_ptr` must be valid for writes of `out_cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn quanta_parse_tool_call_json(
    in_ptr: *const u8,
    in_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    ffi_call(in_ptr, in_len, out_ptr, out_cap, out_len, |input| {
        let call = parse_tool_call(input).map_err(|_| STATUS_INVALID_INPUT)?;
        encode_tool_call(&call).map_err(|_| STATUS_INVALID_INPUT)
    })
}

/// Executes a scripted mock run via `quanta_core::execute_with_tools` and writes
/// canonical JSON `{"events":[...]}` into the caller-owned output buffer.
///
/// # Safety
/// - `out_len` must be a valid writable pointer to `usize`.
/// - If `in_len > 0`, `in_ptr` must be valid for reads of `in_len` bytes.
/// - If `out_cap > 0`, `out_ptr` must be valid for writes of `out_cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn quanta_execute_mock_json(
    in_ptr: *const u8,
    in_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    ffi_call(in_ptr, in_len, out_ptr, out_cap, out_len, |input| {
        let req: MockRequest = serde_json::from_slice(input).map_err(|_| STATUS_INVALID_INPUT)?;
        let mut registry = ToolRegistry::default();
        for tool_name in &req.enabled_tools {
            registry
                .enable(tool_name)
                .map_err(|_| STATUS_INVALID_INPUT)?;
        }
        let mut model = MockModel::new(req.script);
        let events = execute_with_tools(&mut model, &req.input, req.max_steps as usize, &registry);

        let mut encoded_events = Vec::with_capacity(events.len());
        for ev in events {
            let mut obj = serde_json::Map::new();
            let kind = match ev.kind {
                EventKind::Started => "Started",
                EventKind::Continued => "Continued",
                EventKind::Completed => "Completed",
                EventKind::Failed => "Failed",
                EventKind::LimitReached => "LimitReached",
                EventKind::ToolResult => "ToolResult",
            };
            obj.insert("kind".into(), serde_json::Value::String(kind.into()));
            obj.insert(
                "step".into(),
                serde_json::Value::Number((ev.step as u64).into()),
            );
            if ev.kind == EventKind::ToolResult {
                let rec = ev.tool.ok_or(STATUS_INVALID_INPUT)?;
                let mut tool_obj = serde_json::Map::new();
                tool_obj.insert("name".into(), serde_json::Value::String(rec.call.name));
                match rec.outcome {
                    Ok(val) => {
                        tool_obj.insert("ok".into(), serde_json::Value::Bool(true));
                        tool_obj.insert("value".into(), encode_scalar(&val));
                    }
                    Err(err) => {
                        tool_obj.insert("ok".into(), serde_json::Value::Bool(false));
                        tool_obj.insert(
                            "error".into(),
                            serde_json::Value::String(tool_error_code(&err).into()),
                        );
                    }
                }
                obj.insert("tool".into(), serde_json::Value::Object(tool_obj));
            } else {
                obj.insert("value".into(), serde_json::Value::String(ev.value));
            }
            encoded_events.push(serde_json::Value::Object(obj));
        }

        let mut root = serde_json::Map::new();
        root.insert("events".into(), serde_json::Value::Array(encoded_events));
        serde_json::to_vec(&serde_json::Value::Object(root)).map_err(|_| STATUS_INVALID_INPUT)
    })
}

/// Validates a JSON array of recovery records via `quanta_core::recovery::validate`
/// and writes canonical status JSON into the caller-owned output buffer.
///
/// # Safety
/// - `out_len` must be a valid writable pointer to `usize`.
/// - If `in_len > 0`, `in_ptr` must be valid for reads of `in_len` bytes.
/// - If `out_cap > 0`, `out_ptr` must be valid for writes of `out_cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn quanta_validate_recovery_json(
    in_ptr: *const u8,
    in_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    ffi_call(in_ptr, in_len, out_ptr, out_cap, out_len, |input| {
        let items: Vec<RecoveryItem> =
            serde_json::from_slice(input).map_err(|_| STATUS_INVALID_INPUT)?;
        let records: Vec<Record> = items.into_iter().map(|i| i.0).collect();
        let status = recovery::validate(&records).map_err(|_| STATUS_INVALID_INPUT)?;
        let mut obj = serde_json::Map::new();
        match status {
            Status::AwaitingDecision { next_step } => {
                obj.insert(
                    "status".into(),
                    serde_json::Value::String("awaiting_decision".into()),
                );
                obj.insert(
                    "step".into(),
                    serde_json::Value::Number(u64::from(next_step).into()),
                );
            }
            Status::IndeterminateTool { step } => {
                obj.insert(
                    "status".into(),
                    serde_json::Value::String("indeterminate_tool".into()),
                );
                obj.insert(
                    "step".into(),
                    serde_json::Value::Number(u64::from(step).into()),
                );
            }
            Status::NeedsLimitRecord => {
                obj.insert(
                    "status".into(),
                    serde_json::Value::String("needs_limit_record".into()),
                );
            }
            Status::Terminal => {
                obj.insert("status".into(), serde_json::Value::String("terminal".into()));
            }
        }
        serde_json::to_vec(&serde_json::Value::Object(obj)).map_err(|_| STATUS_INVALID_INPUT)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_version_is_one() {
        assert_eq!(quanta_abi_version(), 1);
    }

    #[test]
    fn null_ptr_and_oversized_input_fail_closed() {
        let mut out = [0u8; 64];
        let mut out_len = 99usize;
        unsafe {
            assert_eq!(
                quanta_parse_tool_call_json(b"{}".as_ptr(), 2, out.as_mut_ptr(), 64, ptr::null_mut()),
                STATUS_NULL_OR_INVALID_PTR
            );
            assert_eq!(
                quanta_parse_tool_call_json(ptr::null(), 5, out.as_mut_ptr(), 64, &mut out_len),
                STATUS_NULL_OR_INVALID_PTR
            );
            assert_eq!(out_len, 0);
            assert_eq!(
                quanta_parse_tool_call_json(
                    ptr::null(),
                    MAX_INPUT_BYTES + 1,
                    out.as_mut_ptr(),
                    64,
                    &mut out_len
                ),
                STATUS_INVALID_INPUT
            );
            // Valid input but null out_ptr with large out_cap -> NULL_OR_INVALID_PTR.
            let valid = br#"{"version":1,"name":"echo","arguments":{"text":"hi"}}"#;
            assert_eq!(
                quanta_parse_tool_call_json(valid.as_ptr(), valid.len(), ptr::null_mut(), 1024, &mut out_len),
                STATUS_NULL_OR_INVALID_PTR
            );
        }
    }

    #[test]
    fn parse_tool_call_round_trip_and_buffer_retry() {
        let input = br#"{ "version": 1, "name": "add", "arguments": { "b": 2, "a": 1 } }"#;
        let mut tiny = [0u8; 4];
        let mut out_len = 0usize;
        let rc = unsafe {
            quanta_parse_tool_call_json(input.as_ptr(), input.len(), tiny.as_mut_ptr(), tiny.len(), &mut out_len)
        };
        assert_eq!(rc, STATUS_BUFFER_TOO_SMALL);
        assert!(out_len > tiny.len());

        let mut buf = vec![0u8; out_len];
        let rc2 = unsafe {
            quanta_parse_tool_call_json(input.as_ptr(), input.len(), buf.as_mut_ptr(), buf.len(), &mut out_len)
        };
        assert_eq!(rc2, STATUS_OK);
        assert_eq!(
            &buf[..out_len],
            br#"{"arguments":{"a":1,"b":2},"name":"add","version":1}"#
        );

        let bad = br#"{"version":1,"name":"add","arguments":{"a":1.5}}"#;
        let rc_bad = unsafe {
            quanta_parse_tool_call_json(bad.as_ptr(), bad.len(), buf.as_mut_ptr(), buf.len(), &mut out_len)
        };
        assert_eq!(rc_bad, STATUS_INVALID_INPUT);
    }

    #[test]
    fn execute_mock_json_round_trip_and_rejections() {
        let req = br#"{
            "input": "task",
            "max_steps": 4,
            "enabled_tools": ["add"],
            "script": [
                {"action": "continue", "value": "think"},
                {"action": "call", "call": {"version": 1, "name": "add", "arguments": {"a": 2, "b": 3}}},
                {"action": "finish", "value": "5"}
            ]
        }"#;
        let mut buf = vec![0u8; 4096];
        let mut out_len = 0usize;
        let rc = unsafe {
            quanta_execute_mock_json(req.as_ptr(), req.len(), buf.as_mut_ptr(), buf.len(), &mut out_len)
        };
        assert_eq!(rc, STATUS_OK);
        let parsed: serde_json::Value = serde_json::from_slice(&buf[..out_len]).unwrap();
        assert_eq!(parsed["events"].as_array().unwrap().len(), 4);
        assert_eq!(parsed["events"][0]["kind"], "Started");
        assert_eq!(parsed["events"][1]["kind"], "Continued");
        assert_eq!(parsed["events"][2]["tool"]["ok"], true);
        assert_eq!(parsed["events"][2]["tool"]["value"], 5);
        assert_eq!(parsed["events"][3]["kind"], "Completed");
        assert_eq!(parsed["events"][3]["value"], "5");

        let bad_tool = br#"{"input":"t","max_steps":1,"enabled_tools":["rm"],"script":[]}"#;
        assert_eq!(
            unsafe {
                quanta_execute_mock_json(bad_tool.as_ptr(), bad_tool.len(), buf.as_mut_ptr(), buf.len(), &mut out_len)
            },
            STATUS_INVALID_INPUT
        );

        let bad_dup = br#"{"input":"t","input":"t","max_steps":1,"enabled_tools":[],"script":[]}"#;
        assert_eq!(
            unsafe {
                quanta_execute_mock_json(bad_dup.as_ptr(), bad_dup.len(), buf.as_mut_ptr(), buf.len(), &mut out_len)
            },
            STATUS_INVALID_INPUT
        );
    }

    #[test]
    fn validate_recovery_json_all_statuses_and_invalid() {
        let mut buf = vec![0u8; 512];
        let mut out_len = 0usize;
        let cases: &[(&[u8], &str)] = &[
            (
                br#"[{"kind":"started","value":2}]"#,
                r#"{"status":"awaiting_decision","step":1}"#,
            ),
            (
                br#"[{"kind":"started","value":2},{"kind":"tool_intent","value":1}]"#,
                r#"{"status":"indeterminate_tool","step":1}"#,
            ),
            (
                br#"[{"kind":"started","value":0}]"#,
                r#"{"status":"needs_limit_record"}"#,
            ),
            (
                br#"[{"kind":"started","value":1},{"kind":"completed","value":1}]"#,
                r#"{"status":"terminal"}"#,
            ),
        ];
        for (input, expected) in cases {
            let rc = unsafe {
                quanta_validate_recovery_json(
                    input.as_ptr(),
                    input.len(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut out_len,
                )
            };
            assert_eq!(rc, STATUS_OK);
            assert_eq!(&buf[..out_len], expected.as_bytes());
        }

        let invalid = br#"[{"kind":"completed","value":1}]"#;
        assert_eq!(
            unsafe {
                quanta_validate_recovery_json(
                    invalid.as_ptr(),
                    invalid.len(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut out_len,
                )
            },
            STATUS_INVALID_INPUT
        );
    }
}
