//! Bounded, versioned tool-call decoding. This is not an authorization or isolation boundary.
use crate::tools::{ToolCall, Value};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::{collections::BTreeMap, fmt};
pub const MAX_WIRE_BYTES: usize = 16_384;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireError;
fn valid_name(s: &str) -> bool {
    let mut b = s.bytes();
    s.len() <= 64 && matches!(b.next(), Some(b'a'..=b'z')) &&
        b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}
struct Scalar(Value);
impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ScalarVisitor;
        impl<'de> Visitor<'de> for ScalarVisitor {
            type Value = Scalar;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("bounded scalar") }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Scalar, E> { Ok(Scalar(Value::Boolean(v))) }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Scalar, E> { Ok(Scalar(Value::Integer(v))) }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Scalar, E> {
                i64::try_from(v).map(|n| Scalar(Value::Integer(n))).map_err(|_| E::custom("integer range"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Scalar, E> {
                if v.len() > 4096 { return Err(E::custom("text length")); }
                Ok(Scalar(Value::Text(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Scalar, E> {
                if v.len() > 4096 { return Err(E::custom("text length")); }
                Ok(Scalar(Value::Text(v)))
            }
        }
        d.deserialize_any(ScalarVisitor)
    }
}
struct Args(BTreeMap<String, Value>);
impl<'de> Deserialize<'de> for Args {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ArgsVisitor;
        impl<'de> Visitor<'de> for ArgsVisitor {
            type Value = Args;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("argument object") }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Args, M::Error> {
                let mut args = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if args.len() >= 32 || !valid_name(&key) || args.contains_key(&key) {
                        return Err(de::Error::custom("invalid argument key"));
                    }
                    let value = map.next_value::<Scalar>()?;
                    args.insert(key, value.0);
                }
                Ok(Args(args))
            }
        }
        d.deserialize_map(ArgsVisitor)
    }
}
struct Envelope(ToolCall);
impl<'de> Deserialize<'de> for Envelope {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct EnvelopeVisitor;
        impl<'de> Visitor<'de> for EnvelopeVisitor {
            type Value = Envelope;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("tool-call object") }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Envelope, M::Error> {
                let (mut version, mut name, mut args) = (None, None, None);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" if version.is_none() => version = Some(map.next_value::<u64>()?),
                        "name" if name.is_none() => name = Some(map.next_value::<String>()?),
                        "arguments" if args.is_none() => args = Some(map.next_value::<Args>()?.0),
                        _ => return Err(de::Error::custom("unknown or duplicate field")),
                    }
                }
                let name = name.ok_or_else(|| de::Error::custom("missing name"))?;
                if version != Some(1) || !valid_name(&name) { return Err(de::Error::custom("invalid envelope")); }
                let arguments = args.ok_or_else(|| de::Error::custom("missing arguments"))?;
                Ok(Envelope(ToolCall { name, arguments }))
            }
        }
        d.deserialize_map(EnvelopeVisitor)
    }
}
/// Parse one complete UTF-8 JSON document; errors never include the raw input.
pub fn parse_tool_call(raw: &[u8]) -> Result<ToolCall, WireError> {
    if raw.len() > MAX_WIRE_BYTES { return Err(WireError); }
    serde_json::from_slice::<Envelope>(raw).map(|e| e.0).map_err(|_| WireError)
}
