use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tern_bot_proto::{HostTransportKind, RpcResponse, UiCommandOp};

use crate::paths::base64_encode;

use super::HostTransport;

pub const RPC_BEGIN_MARKER: &str = "__TERN_BOT_RPC_BEGIN__";
pub const RPC_END_MARKER: &str = "__TERN_BOT_RPC_END__";

pub type RelayExecFn = Arc<dyn Fn(UiCommandOp, Duration) -> Result<Option<String>, String> + Send + Sync>;

pub struct TernRelayTransport {
    host_name: String,
    remote_bin: Option<String>,
    allow_pane_fallback: bool,
    exec: RelayExecFn,
}

impl TernRelayTransport {
    pub fn new(host_name: String, exec: RelayExecFn) -> Self {
        Self::with_remote_bin_and_fallback(host_name, None, true, exec)
    }

    pub fn with_remote_bin(
        host_name: String,
        remote_bin: Option<String>,
        exec: RelayExecFn,
    ) -> Self {
        Self::with_remote_bin_and_fallback(host_name, remote_bin, true, exec)
    }

    pub fn with_remote_bin_and_fallback(
        host_name: String,
        remote_bin: Option<String>,
        allow_pane_fallback: bool,
        exec: RelayExecFn,
    ) -> Self {
        Self {
            host_name,
            remote_bin: remote_bin.filter(|s| !s.trim().is_empty()),
            allow_pane_fallback,
            exec,
        }
    }
}

pub fn build_relay_rpc_command(method: &str, params: &Value) -> Result<String, String> {
    build_relay_rpc_command_with_bin(method, params, None)
}

pub fn build_relay_rpc_command_with_bin(
    method: &str,
    params: &Value,
    remote_bin: Option<&str>,
) -> Result<String, String> {
    let raw_params = serde_json::to_vec(params).map_err(|e| format!("encode params: {e}"))?;
    let b64 = base64_encode(&raw_params);
    let bin = remote_bin
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tern-bot");
    let quoted_bin = if bin == "tern-bot" {
        "tern-bot".to_string()
    } else if bin.contains('\\') || bin.to_ascii_lowercase().ends_with(".exe") {
        format!("\"{}\"", bin.replace('"', ""))
    } else {
        format!("'{}'", bin.replace('\'', "'\\''"))
    };
    Ok(format!(
        "{quoted_bin} rpc --framed --method '{method}' --params-b64 '{b64}'"
    ))
}

pub fn extract_framed_rpc_response(raw_output: &str) -> Result<RpcResponse, String> {
    for line in raw_output.lines() {
        if let Some(start) = line.find(RPC_BEGIN_MARKER) {
            let rest = &line[start + RPC_BEGIN_MARKER.len()..];
            if let Some(end) = rest.find(RPC_END_MARKER) {
                let json_slice = rest[..end].trim();
                return serde_json::from_str::<RpcResponse>(json_slice)
                    .map_err(|e| format!("decode relay rpc response: {e}"));
            }
        }
    }
    // Fallback: try parsing the last valid JSON line matching RpcResponse.
    for line in raw_output.lines().rev() {
        let t = line.trim();
        if t.starts_with('{')
            && let Ok(resp) = serde_json::from_str::<RpcResponse>(t)
        {
            return Ok(resp);
        }
    }
    Err("relay_no_rpc_frame: remote pane did not return a framed tern-bot response".into())
}

impl HostTransport for TernRelayTransport {
    fn transport_kind(&self) -> HostTransportKind {
        HostTransportKind::TernRelay
    }

    fn is_online(&self) -> bool {
        true
    }

    fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let raw_params = serde_json::to_vec(&params).map_err(|e| format!("encode params: {e}"))?;
        let params_b64 = base64_encode(&raw_params);

        // Prefer native Tern `cx.hosts:send` -> host `tern.on("message", ...)` RPC without spawning a pane.
        let native_op = UiCommandOp::RemoteRpcViaHostSend {
            host: self.host_name.clone(),
            method: method.to_string(),
            params_b64,
            remote_bin: self.remote_bin.clone(),
            timeout_ms: Some(timeout.as_millis() as u64),
        };
        if let Ok(Some(text)) = (self.exec)(native_op, timeout)
            && let Ok(resp) = extract_framed_rpc_response(&text)
        {
            return unwrap_rpc_response(resp);
        }

        if !self.allow_pane_fallback {
            return Err("relay_native_rpc_unavailable: host_send RPC did not answer".into());
        }

        // Seamless fallback to legacy pane-based relay exec when remote plugin/host doesn't answer.
        let cmd =
            build_relay_rpc_command_with_bin(method, &params, self.remote_bin.as_deref())?;
        let raw = (self.exec)(
            UiCommandOp::RemoteExecViaTernPane {
                host: self.host_name.clone(),
                command: cmd,
                cwd: None,
                timeout_ms: Some(timeout.as_millis() as u64),
            },
            timeout,
        )?;
        let text = raw.unwrap_or_default();
        let resp = extract_framed_rpc_response(&text)?;
        unwrap_rpc_response(resp)
    }
}

fn unwrap_rpc_response(resp: RpcResponse) -> Result<Value, String> {
    if resp.ok {
        Ok(resp.result.unwrap_or(Value::Null))
    } else {
        let err = resp.error.unwrap_or(tern_bot_proto::RpcError {
            code: "relay_remote_error".into(),
            message: "unknown relay error".into(),
        });
        Err(format!("{}: {}", err.code, err.message))
    }
}
