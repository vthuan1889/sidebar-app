pub mod detect;
pub mod gateway;
pub mod relay;
pub mod ssh;

use std::time::Duration;

use serde_json::Value;
use tern_bot_proto::HostTransportKind;

pub trait HostTransport: Send + Sync {
    fn transport_kind(&self) -> HostTransportKind;
    fn is_online(&self) -> bool;
    fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String>;
}
