// Test-only line protocol: hex input, JSON tagged result. Not a model adapter.
use quanta_core::tools::Value;
use quanta_core::wire::parse_tool_call;
use serde_json::{json, Map};
use std::io::{self, BufRead};
fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || s.len() % 2 != 0 { return None; }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i+2], 16).ok()).collect()
}
fn main() {
    for line in io::stdin().lock().lines() {
        let result = line.ok().and_then(|s| unhex(&s)).and_then(|b| parse_tool_call(&b).ok());
        match result {
            None => println!("{}", json!({"error": true})),
            Some(call) => {
                let mut args = Map::new();
                for (key, value) in call.arguments {
                    let tagged = match value {
                        Value::Text(s) => json!(["s", s]),
                        Value::Integer(i) => json!(["i", i]),
                        Value::Boolean(b) => json!(["b", b]),
                    };
                    args.insert(key, tagged);
                }
                println!("{}", json!({"name": call.name, "arguments": args}));
            }
        }
    }
}
