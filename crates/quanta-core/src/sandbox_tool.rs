//! Experimental opt-in bounded JSON IPC bridge for sandboxed tool dispatch.
//!
//! Connects `ToolCall` / `ToolDispatcher` to `quanta_core::sandbox::run_bwrap`.
//! Requests are sent over stdin (never argv); responses are strictly decoded
//! with a versioned byte-bounded schema. Any sandbox, timeout, OOM, output-cap,
//! or decoding failure returns `Err(ToolError::InvalidResult)` without leaking
//! raw worker output or falling back to in-process execution.
//!
//! Not wired into `execute()`. Do not treat this prototype as production-ready
//! until it undergoes fuzzing and independent security review.
use crate::sandbox::{build_bwrap_args_with_seccomp_fd, build_seccomp_bpf, run_bwrap, SandboxPolicy, SeccompPolicy};
use crate::tools::{Field, RegistrationError, ToolCall, ToolDispatcher, ToolError, Value};
use crate::wire::{WireError, MAX_WIRE_BYTES};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt;

pub const MAX_RESULT_BYTES: usize = 8_192;

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64
        && matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn check_arguments(schema: &BTreeMap<String, Field>, call: &ToolCall) -> bool {
    call.arguments.len() == schema.len()
        && schema.iter().all(|(key, field)| match (field, call.arguments.get(key)) {
            (Field::Text { max_bytes }, Some(Value::Text(s))) => s.len() <= *max_bytes,
            (Field::Integer, Some(Value::Integer(_)))
            | (Field::Boolean, Some(Value::Boolean(_))) => true,
            _ => false,
        })
}

fn check_result_value(expected: Field, value: &Value) -> bool {
    match (expected, value) {
        (Field::Text { max_bytes }, Value::Text(s)) => s.len() <= max_bytes && s.len() <= 4096,
        (Field::Integer, Value::Integer(_)) | (Field::Boolean, Value::Boolean(_)) => true,
        _ => false,
    }
}

/// Encodes a validated `ToolCall` as version-1 canonical JSON bounded by `MAX_WIRE_BYTES`.
pub fn encode_tool_call(call: &ToolCall) -> Result<Vec<u8>, WireError> {
    if !valid_name(&call.name) || call.arguments.len() > 32 {
        return Err(WireError);
    }
    let mut args = serde_json::Map::with_capacity(call.arguments.len());
    for (k, v) in &call.arguments {
        if !valid_name(k) {
            return Err(WireError);
        }
        let json_val = match v {
            Value::Text(s) => {
                if s.len() > 4096 {
                    return Err(WireError);
                }
                serde_json::Value::String(s.clone())
            }
            Value::Integer(n) => serde_json::Value::Number((*n).into()),
            Value::Boolean(b) => serde_json::Value::Bool(*b),
        };
        args.insert(k.clone(), json_val);
    }
    let mut root = serde_json::Map::with_capacity(3);
    root.insert("version".into(), serde_json::Value::Number(1u64.into()));
    root.insert("name".into(), serde_json::Value::String(call.name.clone()));
    root.insert("arguments".into(), serde_json::Value::Object(args));
    let bytes = serde_json::to_vec(&serde_json::Value::Object(root)).map_err(|_| WireError)?;
    if bytes.len() > MAX_WIRE_BYTES {
        return Err(WireError);
    }
    Ok(bytes)
}

struct ResultScalar(Value);
impl<'de> Deserialize<'de> for ResultScalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ResultScalar;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("bounded scalar")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(ResultScalar(Value::Boolean(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(ResultScalar(Value::Integer(v)))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                i64::try_from(v)
                    .map(|n| ResultScalar(Value::Integer(n)))
                    .map_err(|_| E::custom("integer range"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                if v.len() > 4096 {
                    return Err(E::custom("text length"));
                }
                Ok(ResultScalar(Value::Text(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                if v.len() > 4096 {
                    return Err(E::custom("text length"));
                }
                Ok(ResultScalar(Value::Text(v)))
            }
        }
        d.deserialize_any(V)
    }
}

struct StrictBool(bool);
impl<'de> Deserialize<'de> for StrictBool {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictBool;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("boolean")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(StrictBool(v))
            }
        }
        d.deserialize_any(V)
    }
}

struct StrictVersion(u64);
impl<'de> Deserialize<'de> for StrictVersion {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictVersion;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("integer version")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictVersion(v))
            }
        }
        d.deserialize_any(V)
    }
}

struct ResultEnvelope(Result<Value, ToolError>);
impl<'de> Deserialize<'de> for ResultEnvelope {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ResultEnvelope;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("tool-result object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut version = None;
                let mut ok = None;
                let mut value = None;
                let mut error = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" if version.is_none() => {
                            version = Some(map.next_value::<StrictVersion>()?.0)
                        }
                        "ok" if ok.is_none() => ok = Some(map.next_value::<StrictBool>()?.0),
                        "value" if value.is_none() => {
                            value = Some(map.next_value::<ResultScalar>()?.0)
                        }
                        "error" if error.is_none() => error = Some(map.next_value::<String>()?),
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                if version != Some(1) {
                    return Err(de::Error::custom("unsupported version"));
                }
                match (ok, value, error) {
                    (Some(true), Some(v), None) => Ok(ResultEnvelope(Ok(v))),
                    (Some(false), None, Some(code)) => {
                        let err = match code.as_str() {
                            "unknown_tool" => ToolError::UnknownTool,
                            "invalid_arguments" => ToolError::InvalidArguments,
                            "overflow" => ToolError::Overflow,
                            "invalid_result" => ToolError::InvalidResult,
                            _ => return Err(de::Error::custom("unknown error code")),
                        };
                        Ok(ResultEnvelope(Err(err)))
                    }
                    _ => Err(de::Error::custom("invalid result envelope")),
                }
            }
        }
        d.deserialize_map(V)
    }
}

/// Decodes one bounded version-1 worker result envelope and validates success
/// values against `expected`. Errors never echo raw bytes.
pub fn parse_tool_result(raw: &[u8], expected: Field) -> Result<Result<Value, ToolError>, WireError> {
    if raw.len() > MAX_RESULT_BYTES {
        return Err(WireError);
    }
    let decoded = serde_json::from_slice::<ResultEnvelope>(raw)
        .map_err(|_| WireError)?
        .0;
    match decoded {
        Ok(ref v) if !check_result_value(expected, v) => Err(WireError),
        other => Ok(other),
    }
}

struct SandboxedEntry {
    schema: BTreeMap<String, Field>,
    result_field: Field,
    policy: SandboxPolicy,
}

#[derive(Default)]
pub struct SandboxedToolDispatcher {
    entries: BTreeMap<String, SandboxedEntry>,
}

impl SandboxedToolDispatcher {
    /// Registers an explicitly authorized sandboxed tool.
    /// Rejects `SeccompPolicy::Disabled`, invalid schemas/names, duplicate names,
    /// and invalid sandbox policies at registration time.
    pub fn register(
        &mut self,
        name: &str,
        schema: BTreeMap<String, Field>,
        result_field: Field,
        mut policy: SandboxPolicy,
    ) -> Result<(), RegistrationError> {
        if !valid_name(name) {
            return Err(RegistrationError::InvalidName);
        }
        if self.entries.contains_key(name) {
            return Err(RegistrationError::Duplicate);
        }
        if matches!(result_field, Field::Text { max_bytes } if max_bytes > 4096)
            || schema.len() > 32
            || schema.iter().any(|(k, v)| {
                !valid_name(k) || matches!(v, Field::Text { max_bytes } if *max_bytes > 4096)
            })
        {
            return Err(RegistrationError::InvalidSchema);
        }
        // Fail closed: sandboxed tool registration requires active seccomp filtering.
        if matches!(policy.seccomp, SeccompPolicy::Disabled) {
            return Err(RegistrationError::InvalidSchema);
        }
        if policy.max_stdout_bytes > MAX_RESULT_BYTES {
            policy.max_stdout_bytes = MAX_RESULT_BYTES;
        }
        // Validate BPF compilation and bwrap flags up front without spawning.
        if build_seccomp_bpf(&policy.seccomp).is_err() {
            return Err(RegistrationError::InvalidSchema);
        }
        if build_bwrap_args_with_seccomp_fd(&policy, Some(3)).is_err() {
            return Err(RegistrationError::InvalidSchema);
        }
        self.entries.insert(
            name.into(),
            SandboxedEntry {
                schema,
                result_field,
                policy,
            },
        );
        Ok(())
    }
}

impl ToolDispatcher for SandboxedToolDispatcher {
    fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
        let entry = self
            .entries
            .get(&call.name)
            .ok_or(ToolError::UnknownTool)?;
        if !check_arguments(&entry.schema, call) {
            return Err(ToolError::InvalidArguments);
        }
        let req = encode_tool_call(call).map_err(|_| ToolError::InvalidArguments)?;
        let mut policy = entry.policy.clone();
        policy.stdin_bytes = Some(req);
        if policy.max_stdout_bytes > MAX_RESULT_BYTES {
            policy.max_stdout_bytes = MAX_RESULT_BYTES;
        }
        let out = run_bwrap(&policy).map_err(|_| ToolError::InvalidResult)?;
        if out.exit_code != Some(0) {
            return Err(ToolError::InvalidResult);
        }
        parse_tool_result(&out.stdout, entry.result_field)
            .map_err(|_| ToolError::InvalidResult)?
    }
}
