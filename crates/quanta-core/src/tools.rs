//! Structured, in-process mock tools. This is not a sandbox.
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value { Text(String), Integer(i64), Boolean(bool) }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolCall { pub name: String, pub arguments: BTreeMap<String, Value> }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolError { UnknownTool, InvalidArguments, Overflow, InvalidResult }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRecord { pub call: ToolCall, pub outcome: Result<Value, ToolError> }
/// Empty by default. Only explicitly enabled built-in mock tools may run.
#[derive(Default)]
pub struct ToolRegistry { enabled: BTreeSet<String> }
impl ToolRegistry {
    pub fn enable(&mut self, name: &str) -> Result<(), ToolError> {
        match name {
            "echo" | "add" => { self.enabled.insert(name.into()); Ok(()) }
            _ => Err(ToolError::UnknownTool),
        }
    }
    pub fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
        if !self.enabled.contains(&call.name) { return Err(ToolError::UnknownTool); }
        match call.name.as_str() {
            "echo" => match (call.arguments.len(), call.arguments.get("text")) {
                (1, Some(Value::Text(s))) if s.len() <= 4096 => Ok(Value::Text(s.clone())),
                _ => Err(ToolError::InvalidArguments),
            },
            "add" => match (call.arguments.len(), call.arguments.get("a"), call.arguments.get("b")) {
                (2, Some(Value::Integer(a)), Some(Value::Integer(b))) =>
                    a.checked_add(*b).map(Value::Integer).ok_or(ToolError::Overflow),
                _ => Err(ToolError::InvalidArguments),
            },
            _ => Err(ToolError::UnknownTool),
        }
    }
}

/// A trusted host-provided dispatcher. This interface is not an isolation boundary.
pub trait ToolDispatcher {
    fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError>;
}
impl ToolDispatcher for ToolRegistry {
    fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
        ToolRegistry::dispatch(self, call)
    }
}
/// A small in-memory schema, not a wire format or sandbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field { Text { max_bytes: usize }, Integer, Boolean }
#[derive(Debug, PartialEq, Eq)]
pub enum RegistrationError { InvalidName, InvalidSchema, Duplicate }
type Handler = Box<dyn Fn(&ToolCall) -> Result<Value, ToolError>>;
#[derive(Default)]
pub struct RegisteredTools { entries: BTreeMap<String, (BTreeMap<String, Field>, Field, Handler)> }
fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64 && matches!(bytes.next(), Some(b'a'..=b'z')) &&
        bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
impl RegisteredTools {
    /// Registration is explicit and never replaces an existing handler.
    pub fn register(&mut self, name: &str, schema: BTreeMap<String, Field>, result_field: Field, handler: Handler) -> Result<(), RegistrationError> {
        if !valid_name(name) { return Err(RegistrationError::InvalidName); }
        if self.entries.contains_key(name) { return Err(RegistrationError::Duplicate); }
        if matches!(result_field, Field::Text { max_bytes } if max_bytes > 4096) || schema.len() > 32 || schema.iter().any(|(k, v)| !valid_name(k) || matches!(v, Field::Text { max_bytes } if *max_bytes > 4096)) {
            return Err(RegistrationError::InvalidSchema);
        }
        self.entries.insert(name.into(), (schema, result_field, handler));
        Ok(())
    }
}
impl ToolDispatcher for RegisteredTools {
    fn dispatch(&self, call: &ToolCall) -> Result<Value, ToolError> {
        let (schema, result_field, handler) = self.entries.get(&call.name).ok_or(ToolError::UnknownTool)?;
        if call.arguments.len() != schema.len() || schema.iter().any(|(key, field)| {
            match (field, call.arguments.get(key)) {
                (Field::Text { max_bytes }, Some(Value::Text(s))) => s.len() > *max_bytes,
                (Field::Integer, Some(Value::Integer(_))) | (Field::Boolean, Some(Value::Boolean(_))) => false,
                _ => true,
            }
        }) { return Err(ToolError::InvalidArguments); }
        match handler(call) {
            Ok(value) => match (result_field, &value) {
                (Field::Text { max_bytes }, Value::Text(s)) if s.len() <= *max_bytes => Ok(value),
                (Field::Integer, Value::Integer(_)) | (Field::Boolean, Value::Boolean(_)) => Ok(value),
                _ => Err(ToolError::InvalidResult),
            },
            Err(e) => Err(e),
        }
    }
}
