use std::io::{BufRead, Write};

use tern_bot_proto::{RpcRequest, RpcResponse};

use crate::engine::LocalEngine;

pub fn run_serve_stdio(engine: &LocalEngine) -> Result<(), String> {
    let _ = crate::home::sync_builtin_global_skill();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<RpcRequest>(trimmed) {
            Ok(req) => engine.handle_rpc(req),
            Err(err) => RpcResponse::err("", "invalid_request", format!("decode error: {err}")),
        };
        let encoded = serde_json::to_string(&resp)
            .map_err(|e| format!("encode response failed: {e}"))?;
        out.write_all(encoded.as_bytes())
            .map_err(|e| format!("stdout write failed: {e}"))?;
        out.write_all(b"\n")
            .map_err(|e| format!("stdout write failed: {e}"))?;
        out.flush()
            .map_err(|e| format!("stdout flush failed: {e}"))?;
    }
    Ok(())
}
