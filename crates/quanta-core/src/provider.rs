//! Model-independent HTTP provider adapter (protocol `version: 1`).
//!
//! Defines bounded request encoding, strict response decoding, credential-hygienic
//! configuration (`api_key_env` holds an environment variable *name*, never an
//! inline secret), a pluggable [`HttpTransport`] trait, a pure-stdlib
//! loopback-only [`LoopbackHttpTransport`], and [`HttpModel`] implementing
//! [`crate::Model`].
//!
//! Security and scope boundaries:
//! - [`LoopbackHttpTransport`] intentionally supports only plain `http://` to
//!   `127.0.0.1` or `localhost` (zero TLS dependencies). Live HTTPS providers
//!   must supply an external [`HttpTransport`] implementation.
//! - `Transfer-Encoding: chunked` is rejected with
//!   [`ProviderError::InvalidResponse`] by [`LoopbackHttpTransport`].
//! - Errors are content-free: API keys, headers, and raw HTTP bodies are never
//!   included in [`ProviderError`] formatting or [`HttpModel::decide`] errors.
//! - Automated tests use fakes and local loopback sockets only (no live API calls).

use crate::tools::{ToolCall, ToolError, Value};
use crate::wire::MAX_WIRE_BYTES;
use crate::{Decision, Event, EventKind, Model};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub const PROVIDER_PROTOCOL_VERSION: u32 = 1;
pub const MAX_TIMEOUT_MS: u64 = 60_000;
pub const MAX_BODY_BYTES: usize = 64 * 1024;
pub const MAX_HISTORY_EVENTS: usize = 256;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;

const MAX_RESPONSE_HEADER_BYTES: usize = 16 * 1024;

/// Content-free provider errors. Never contain API keys, headers, or raw bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    InvalidConfig(&'static str),
    MissingCredential,
    UnsupportedScheme,
    RequestTooLarge,
    ResponseTooLarge,
    Timeout,
    TransportError,
    HttpStatus(u16),
    InvalidResponse,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::InvalidConfig(msg) => write!(f, "invalid provider config: {msg}"),
            ProviderError::MissingCredential => write!(f, "missing credential"),
            ProviderError::UnsupportedScheme => write!(f, "unsupported scheme"),
            ProviderError::RequestTooLarge => write!(f, "request too large"),
            ProviderError::ResponseTooLarge => write!(f, "response too large"),
            ProviderError::Timeout => write!(f, "timeout"),
            ProviderError::TransportError => write!(f, "transport error"),
            ProviderError::HttpStatus(code) => write!(f, "http status {code}"),
            ProviderError::InvalidResponse => write!(f, "invalid response"),
        }
    }
}

impl std::error::Error for ProviderError {}

/// Configuration for a model-independent HTTP provider endpoint.
///
/// `api_key_env` holds only the *name* of an environment variable read at call
/// time, never an inline credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderConfig {
    pub endpoint_url: String,
    pub model_name: String,
    pub timeout_ms: u64,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub max_history_events: usize,
    pub api_key_env: Option<String>,
}

fn has_ctl_or_ws(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn valid_model_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

fn valid_env_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    s.len() <= 64
        && matches!(bytes.next(), Some(b'A'..=b'Z' | b'_'))
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_wire_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    s.len() <= 64
        && matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn split_url_authority(url: &str) -> Result<(&str, &str, &str), ProviderError> {
    if has_ctl_or_ws(url) {
        return Err(ProviderError::InvalidConfig(
            "endpoint_url contains whitespace or control characters",
        ));
    }
    let (scheme, rest) = if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else {
        return Err(ProviderError::UnsupportedScheme);
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let tail = &rest[end..];
    if authority.is_empty() {
        return Err(ProviderError::InvalidConfig("endpoint_url missing host"));
    }
    if authority.contains('@') {
        return Err(ProviderError::InvalidConfig(
            "endpoint_url must not contain credentials",
        ));
    }
    let host_part = authority.split(':').next().unwrap_or("");
    if host_part.is_empty() {
        return Err(ProviderError::InvalidConfig("endpoint_url missing host"));
    }
    Ok((scheme, authority, tail))
}

impl ProviderConfig {
    pub fn validate(&self) -> Result<(), ProviderError> {
        let _ = split_url_authority(&self.endpoint_url)?;
        if !valid_model_name(&self.model_name) {
            return Err(ProviderError::InvalidConfig("invalid model_name"));
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_TIMEOUT_MS {
            return Err(ProviderError::InvalidConfig("timeout_ms out of bounds"));
        }
        if self.max_request_bytes == 0 || self.max_request_bytes > MAX_BODY_BYTES {
            return Err(ProviderError::InvalidConfig(
                "max_request_bytes out of bounds",
            ));
        }
        if self.max_response_bytes == 0 || self.max_response_bytes > MAX_BODY_BYTES {
            return Err(ProviderError::InvalidConfig(
                "max_response_bytes out of bounds",
            ));
        }
        if self.max_history_events > MAX_HISTORY_EVENTS {
            return Err(ProviderError::InvalidConfig(
                "max_history_events out of bounds",
            ));
        }
        if let Some(ref env_name) = self.api_key_env {
            if !valid_env_name(env_name) {
                return Err(ProviderError::InvalidConfig("invalid api_key_env name"));
            }
        }
        Ok(())
    }
}

/// Pluggable HTTP JSON transport abstraction.
pub trait HttpTransport {
    fn post_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        timeout_ms: u64,
        max_response_bytes: usize,
    ) -> Result<(u16, Vec<u8>), ProviderError>;
}

fn tool_error_code(err: &ToolError) -> &'static str {
    match err {
        ToolError::UnknownTool => "unknown_tool",
        ToolError::InvalidArguments => "invalid_arguments",
        ToolError::Overflow => "overflow",
        ToolError::InvalidResult => "invalid_result",
    }
}

fn encode_scalar(val: &Value) -> serde_json::Value {
    match val {
        Value::Text(s) => serde_json::Value::String(s.clone()),
        Value::Integer(n) => serde_json::Value::Number((*n).into()),
        Value::Boolean(b) => serde_json::Value::Bool(*b),
    }
}

/// Encodes a `version: 1` provider request as canonical bounded UTF-8 JSON.
pub fn encode_request(
    config: &ProviderConfig,
    input: &str,
    history: &[Event],
) -> Result<Vec<u8>, ProviderError> {
    config.validate()?;
    if history.len() > config.max_history_events {
        return Err(ProviderError::RequestTooLarge);
    }

    let mut encoded_history = Vec::with_capacity(history.len());
    for event in history {
        let mut obj = serde_json::Map::new();
        let kind = match event.kind {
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
            serde_json::Value::Number((event.step as u64).into()),
        );
        if event.kind == EventKind::ToolResult {
            let rec = event.tool.as_ref().ok_or(ProviderError::InvalidConfig(
                "ToolResult event missing tool record",
            ))?;
            let mut tool_obj = serde_json::Map::new();
            tool_obj.insert("name".into(), serde_json::Value::String(rec.call.name.clone()));
            match &rec.outcome {
                Ok(val) => {
                    tool_obj.insert("ok".into(), serde_json::Value::Bool(true));
                    tool_obj.insert("value".into(), encode_scalar(val));
                }
                Err(err) => {
                    tool_obj.insert("ok".into(), serde_json::Value::Bool(false));
                    tool_obj.insert(
                        "error".into(),
                        serde_json::Value::String(tool_error_code(err).into()),
                    );
                }
            }
            obj.insert("tool".into(), serde_json::Value::Object(tool_obj));
        } else {
            obj.insert(
                "value".into(),
                serde_json::Value::String(event.value.clone()),
            );
        }
        encoded_history.push(serde_json::Value::Object(obj));
    }

    let mut root = serde_json::Map::new();
    root.insert(
        "version".into(),
        serde_json::Value::Number(u64::from(PROVIDER_PROTOCOL_VERSION).into()),
    );
    root.insert(
        "model".into(),
        serde_json::Value::String(config.model_name.clone()),
    );
    root.insert("input".into(), serde_json::Value::String(input.into()));
    root.insert("history".into(), serde_json::Value::Array(encoded_history));

    let bytes = serde_json::to_vec(&serde_json::Value::Object(root))
        .map_err(|_| ProviderError::InvalidConfig("request encode failed"))?;
    if bytes.len() > config.max_request_bytes {
        return Err(ProviderError::RequestTooLarge);
    }
    Ok(bytes)
}

struct StrictU64(u64);
impl<'de> Deserialize<'de> for StrictU64 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StrictU64;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("unsigned integer")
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
                    return Err(de::Error::custom("invalid tool-call envelope"));
                }
                let arguments = args.ok_or_else(|| de::Error::custom("missing arguments"))?;
                Ok(StrictToolCall(ToolCall { name, arguments }))
            }
        }
        d.deserialize_map(V)
    }
}

struct ResponseWire(Result<Decision, String>);
impl<'de> Deserialize<'de> for ResponseWire {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ResponseWire;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("provider response object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut version: Option<u64> = None;
                let mut action: Option<String> = None;
                let mut value: Option<String> = None;
                let mut call: Option<ToolCall> = None;
                let mut code: Option<String> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" if version.is_none() => {
                            version = Some(map.next_value::<StrictU64>()?.0)
                        }
                        "action" if action.is_none() => {
                            action = Some(map.next_value::<StrictString>()?.0)
                        }
                        "value" if value.is_none() => {
                            value = Some(map.next_value::<StrictString>()?.0)
                        }
                        "call" if call.is_none() => {
                            call = Some(map.next_value::<StrictToolCall>()?.0)
                        }
                        "code" if code.is_none() => {
                            code = Some(map.next_value::<StrictString>()?.0)
                        }
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                if version != Some(u64::from(PROVIDER_PROTOCOL_VERSION)) {
                    return Err(de::Error::custom("unsupported version"));
                }
                let action = action.ok_or_else(|| de::Error::custom("missing action"))?;
                match action.as_str() {
                    "continue" => match (value, call, code) {
                        (Some(v), None, None) if v.len() <= MAX_TEXT_BYTES => {
                            Ok(ResponseWire(Ok(Decision::Continue(v))))
                        }
                        _ => Err(de::Error::custom("invalid continue payload")),
                    },
                    "finish" => match (value, call, code) {
                        (Some(v), None, None) if v.len() <= MAX_TEXT_BYTES => {
                            Ok(ResponseWire(Ok(Decision::Finish(v))))
                        }
                        _ => Err(de::Error::custom("invalid finish payload")),
                    },
                    "call" => match (value, call, code) {
                        (None, Some(c), None) => Ok(ResponseWire(Ok(Decision::Call(c)))),
                        _ => Err(de::Error::custom("invalid call payload")),
                    },
                    "error" => match (value, call, code) {
                        (None, None, Some(c))
                            if matches!(
                                c.as_str(),
                                "rate_limited" | "unavailable" | "invalid_request"
                            ) =>
                        {
                            Ok(ResponseWire(Err(c)))
                        }
                        _ => Err(de::Error::custom("invalid error payload")),
                    },
                    _ => Err(de::Error::custom("unknown action")),
                }
            }
        }
        d.deserialize_map(V)
    }
}

fn check_encoded_call_size(call: &ToolCall) -> Result<(), ProviderError> {
    let mut args = serde_json::Map::new();
    for (k, v) in &call.arguments {
        args.insert(k.clone(), encode_scalar(v));
    }
    let mut env = serde_json::Map::new();
    env.insert("version".into(), serde_json::Value::Number(1u64.into()));
    env.insert("name".into(), serde_json::Value::String(call.name.clone()));
    env.insert("arguments".into(), serde_json::Value::Object(args));
    let bytes = serde_json::to_vec(&serde_json::Value::Object(env))
        .map_err(|_| ProviderError::InvalidResponse)?;
    if bytes.len() > MAX_WIRE_BYTES {
        return Err(ProviderError::InvalidResponse);
    }
    Ok(())
}

/// Strictly decodes a `version: 1` provider response document.
///
/// Returns:
/// - `Ok(Ok(Decision))` for valid `continue`, `finish`, or `call` responses.
/// - `Ok(Err(code))` for valid `error` responses with a fixed safe code
///   (`rate_limited`, `unavailable`, or `invalid_request`).
/// - `Err(ProviderError::ResponseTooLarge)` when `raw.len() > max_response_bytes`.
/// - `Err(ProviderError::InvalidResponse)` for malformed, duplicate-key, wrong-version,
///   or oversized-field documents (never echoing raw input).
pub fn decode_response(
    raw: &[u8],
    max_response_bytes: usize,
) -> Result<Result<Decision, String>, ProviderError> {
    if raw.len() > max_response_bytes {
        return Err(ProviderError::ResponseTooLarge);
    }
    let decoded = serde_json::from_slice::<ResponseWire>(raw)
        .map_err(|_| ProviderError::InvalidResponse)?
        .0;
    if let Ok(Decision::Call(ref call)) = decoded {
        check_encoded_call_size(call)?;
    }
    Ok(decoded)
}

/// Pure-stdlib HTTP/1.1 transport restricted to plain `http://` loopback URLs
/// (`127.0.0.1` or `localhost`).
///
/// Rejects `https://` and non-loopback hosts cleanly with
/// [`ProviderError::UnsupportedScheme`] / [`ProviderError::InvalidConfig`].
/// Rejects `Transfer-Encoding: chunked` with [`ProviderError::InvalidResponse`].
/// Supply a separate [`HttpTransport`] implementation for live HTTPS providers.
#[derive(Clone, Debug, Default)]
pub struct LoopbackHttpTransport;

fn parse_loopback_url(url: &str) -> Result<(String, u16, String), ProviderError> {
    let (scheme, authority, tail) = split_url_authority(url)?;
    if scheme != "http" {
        return Err(ProviderError::UnsupportedScheme);
    }
    let (host, port) = match authority.split_once(':') {
        None => (authority, 80u16),
        Some((h, p)) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ProviderError::InvalidConfig("invalid loopback port"));
            }
            let port = p
                .parse::<u16>()
                .map_err(|_| ProviderError::InvalidConfig("invalid loopback port"))?;
            if port == 0 {
                return Err(ProviderError::InvalidConfig("invalid loopback port"));
            }
            (h, port)
        }
    };
    if host != "127.0.0.1" && host != "localhost" {
        return Err(ProviderError::InvalidConfig(
            "LoopbackHttpTransport permits only 127.0.0.1 or localhost",
        ));
    }
    let without_frag = tail.split('#').next().unwrap_or("");
    let target = if without_frag.is_empty() {
        "/".to_string()
    } else if without_frag.starts_with('/') {
        without_frag.to_string()
    } else {
        format!("/{without_frag}")
    };
    Ok((authority.to_string(), port, target))
}

fn valid_header_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b > 0x20 && b < 0x7f && b != b':')
}

fn valid_header_value(s: &str) -> bool {
    !s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn map_io_error(err: &std::io::Error) -> ProviderError {
    match err.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => ProviderError::Timeout,
        _ => ProviderError::TransportError,
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_status_and_headers(
    header_bytes: &[u8],
) -> Result<(u16, Option<usize>), ProviderError> {
    let text = std::str::from_utf8(header_bytes).map_err(|_| ProviderError::InvalidResponse)?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().ok_or(ProviderError::InvalidResponse)?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().ok_or(ProviderError::InvalidResponse)?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ProviderError::InvalidResponse);
    }
    let code_str = parts.next().ok_or(ProviderError::InvalidResponse)?;
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ProviderError::InvalidResponse);
    }
    let status_code = code_str
        .parse::<u16>()
        .map_err(|_| ProviderError::InvalidResponse)?;

    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or(ProviderError::InvalidResponse)?;
        let name_lower = name.trim().to_ascii_lowercase();
        let val_trimmed = value.trim();
        if name_lower == "transfer-encoding" {
            return Err(ProviderError::InvalidResponse);
        }
        if name_lower == "content-length" {
            if val_trimmed.is_empty() || !val_trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ProviderError::InvalidResponse);
            }
            let parsed = val_trimmed
                .parse::<usize>()
                .map_err(|_| ProviderError::InvalidResponse)?;
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(ProviderError::InvalidResponse);
                }
            }
            content_length = Some(parsed);
        }
    }
    Ok((status_code, content_length))
}

impl HttpTransport for LoopbackHttpTransport {
    fn post_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        timeout_ms: u64,
        max_response_bytes: usize,
    ) -> Result<(u16, Vec<u8>), ProviderError> {
        if timeout_ms == 0 || timeout_ms > MAX_TIMEOUT_MS {
            return Err(ProviderError::InvalidConfig("timeout_ms out of bounds"));
        }
        if max_response_bytes == 0 || max_response_bytes > MAX_BODY_BYTES {
            return Err(ProviderError::InvalidConfig(
                "max_response_bytes out of bounds",
            ));
        }
        let (authority, port, target) = parse_loopback_url(url)?;
        for (k, v) in headers {
            if !valid_header_token(k) || !valid_header_value(v) {
                return Err(ProviderError::InvalidConfig("invalid header"));
            }
        }

        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let timeout = Duration::from_millis(timeout_ms);
        let mut stream =
            TcpStream::connect_timeout(&addr, timeout).map_err(|e| map_io_error(&e))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| map_io_error(&e))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| map_io_error(&e))?;

        let mut req = Vec::with_capacity(256 + body.len());
        req.extend_from_slice(format!("POST {target} HTTP/1.1\r\n").as_bytes());
        req.extend_from_slice(format!("Host: {authority}\r\n").as_bytes());
        req.extend_from_slice(b"Content-Type: application/json\r\n");
        req.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
        req.extend_from_slice(b"Connection: close\r\n");
        for (k, v) in headers {
            req.extend_from_slice(k.as_bytes());
            req.extend_from_slice(b": ");
            req.extend_from_slice(v.as_bytes());
            req.extend_from_slice(b"\r\n");
        }
        req.extend_from_slice(b"\r\n");
        req.extend_from_slice(body);

        stream.write_all(&req).map_err(|e| map_io_error(&e))?;
        stream.flush().map_err(|e| map_io_error(&e))?;

        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            if buf.len() > MAX_RESPONSE_HEADER_BYTES {
                return Err(ProviderError::InvalidResponse);
            }
            let n = stream.read(&mut chunk).map_err(|e| map_io_error(&e))?;
            if n == 0 {
                return Err(ProviderError::InvalidResponse);
            }
            buf.extend_from_slice(&chunk[..n]);
        };

        let (status_code, content_length) = parse_status_and_headers(&buf[..header_end])?;
        let mut resp_body = buf[header_end + 4..].to_vec();

        match content_length {
            Some(expected) => {
                if expected > max_response_bytes {
                    return Err(ProviderError::ResponseTooLarge);
                }
                if resp_body.len() > expected {
                    resp_body.truncate(expected);
                }
                while resp_body.len() < expected {
                    let remaining = expected - resp_body.len();
                    let to_read = remaining.min(chunk.len());
                    let n = stream
                        .read(&mut chunk[..to_read])
                        .map_err(|e| map_io_error(&e))?;
                    if n == 0 {
                        return Err(ProviderError::InvalidResponse);
                    }
                    resp_body.extend_from_slice(&chunk[..n]);
                }
            }
            None => {
                if resp_body.len() > max_response_bytes {
                    return Err(ProviderError::ResponseTooLarge);
                }
                loop {
                    let n = stream.read(&mut chunk).map_err(|e| map_io_error(&e))?;
                    if n == 0 {
                        break;
                    }
                    if resp_body.len() + n > max_response_bytes {
                        return Err(ProviderError::ResponseTooLarge);
                    }
                    resp_body.extend_from_slice(&chunk[..n]);
                }
            }
        }

        Ok((status_code, resp_body))
    }
}

/// [`Model`] adapter backed by a validated [`ProviderConfig`] and pluggable
/// [`HttpTransport`].
pub struct HttpModel<T: HttpTransport> {
    config: ProviderConfig,
    transport: T,
}

impl<T: HttpTransport> HttpModel<T> {
    pub fn new(config: ProviderConfig, transport: T) -> Result<Self, ProviderError> {
        config.validate()?;
        Ok(Self { config, transport })
    }

    pub fn config(&self) -> &ProviderConfig {
        &self.config
    }
}

impl<T: HttpTransport> Model for HttpModel<T> {
    fn decide(&mut self, input: &str, history: &[Event]) -> Result<Decision, String> {
        self.config.validate().map_err(|e| e.to_string())?;
        let mut headers = vec![("Accept", "application/json".to_string())];
        if let Some(ref env_name) = self.config.api_key_env {
            let token = env::var(env_name).map_err(|_| ProviderError::MissingCredential.to_string())?;
            if token.is_empty() || !valid_header_value(&token) {
                return Err(ProviderError::MissingCredential.to_string());
            }
            headers.push(("Authorization", format!("Bearer {token}")));
        }

        let body = encode_request(&self.config, input, history).map_err(|e| e.to_string())?;
        let result = self.transport.post_json(
            &self.config.endpoint_url,
            &headers,
            &body,
            self.config.timeout_ms,
            self.config.max_response_bytes,
        );
        drop(headers);

        let (status, resp_body) = result.map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(ProviderError::HttpStatus(status).to_string());
        }
        match decode_response(&resp_body, self.config.max_response_bytes) {
            Ok(Ok(decision)) => Ok(decision),
            Ok(Err(code)) => Err(code),
            Err(err) => Err(err.to_string()),
        }
    }
}
