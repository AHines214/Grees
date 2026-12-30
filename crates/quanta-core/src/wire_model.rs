//! Opt-in bridge; decoding is not authorization or isolation.
use crate::{wire::parse_tool_call, Decision, Event, Model};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireDecision { Continue(String), Finish(String), Call(Vec<u8>) }
/// Source code is trusted; only Call bytes are parsed as untrusted data.
pub trait WireSource {
    fn decide(&mut self, input: &str, history: &[Event]) -> Result<WireDecision, String>;
}
pub struct WireModel<M> { pub source: M }
impl<M: WireSource> Model for WireModel<M> {
    fn decide(&mut self, input: &str, history: &[Event]) -> Result<Decision, String> {
        match self.source.decide(input, history)? {
            WireDecision::Continue(v) => Ok(Decision::Continue(v)),
            WireDecision::Finish(v) => Ok(Decision::Finish(v)),
            WireDecision::Call(raw) => parse_tool_call(&raw).map(Decision::Call)
                .map_err(|_| "invalid tool call".to_owned()),
        }
    }
}
