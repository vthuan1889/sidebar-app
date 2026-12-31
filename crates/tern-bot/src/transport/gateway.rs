use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{
    ChatTurnStreamEvent, ChatTurnStreamRequest, HostTransportKind, RpcRequest, RpcResponse,
};

use crate::paths::{Paths, atomic_write_text};

use super::HostTransport;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayHostConfig {
    pub name: String,
    pub url: String,
    pub token: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct GatewayHostsFile {
    #[serde(default)]
    hosts: Vec<GatewayHostConfig>,
}

pub fn gateway_hosts_path(paths: &Paths) -> PathBuf {
    paths.root.join("gateway_hosts.json")
}

pub fn sanitize_gateway_url(raw_url: &str) -> String {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.to_string()
}

pub fn load_gateway_hosts(paths: &Paths) -> Vec<GatewayHostConfig> {
    let p = gateway_hosts_path(paths);
    let Ok(raw) = fs::read_to_string(p) else {
        return Vec::new();
    };
    serde_json::from_str::<GatewayHostsFile>(&raw)
        .map(|f| f.hosts)
        .unwrap_or_default()
}

pub fn find_gateway_host(paths: &Paths, name: &str) -> Option<GatewayHostConfig> {
    let clean = name.trim();
    if clean.is_empty() {
        return None;
    }
    load_gateway_hosts(paths)
        .into_iter()
        .find(|h| h.name.eq_ignore_ascii_case(clean))
}

pub fn save_gateway_host(paths: &Paths, cfg: GatewayHostConfig) -> Result<GatewayHostConfig, String> {
    let clean_name = cfg.name.trim().to_string();
    let clean_url = sanitize_gateway_url(&cfg.url);
    let clean_tok = cfg.token.trim().to_string();
    if clean_name.is_empty() {
        return Err("missing_name: gateway host name cannot be empty".into());
    }
    if clean_url.is_empty()
        || (!clean_url.starts_with("https://") && !clean_url.starts_with("http://"))
    {
        return Err(format!("invalid_url: '{clean_url}' must start with http:// or https://"));
    }
    if clean_tok.is_empty() {
        return Err("missing_token: scoped bot token cannot be empty".into());
    }

    let mut list = load_gateway_hosts(paths);
    let next = GatewayHostConfig {
        name: clean_name.clone(),
        url: clean_url,
        token: clean_tok,
    };
    if let Some(slot) = list
        .iter_mut()
        .find(|h| h.name.eq_ignore_ascii_case(&clean_name))
    {
        *slot = next.clone();
    } else {
        list.push(next.clone());
    }
    list.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));

    let encoded = serde_json::to_string_pretty(&GatewayHostsFile { hosts: list })
        .map_err(|e| format!("encode gateway_hosts.json: {e}"))?;
    atomic_write_text(&gateway_hosts_path(paths), &encoded, true)
        .map_err(|e| format!("write gateway_hosts.json failed: {e}"))?;
    Ok(next)
}

pub fn remove_gateway_host(paths: &Paths, name: &str) -> Result<bool, String> {
    let clean = name.trim();
    let mut list = load_gateway_hosts(paths);
    let before = list.len();
    list.retain(|h| !h.name.eq_ignore_ascii_case(clean));
    let removed = list.len() != before;
    if removed {
        let encoded = serde_json::to_string_pretty(&GatewayHostsFile { hosts: list })
            .map_err(|e| format!("encode gateway_hosts.json: {e}"))?;
        atomic_write_text(&gateway_hosts_path(paths), &encoded, true)
            .map_err(|e| format!("write gateway_hosts.json failed: {e}"))?;
    }
    Ok(removed)
}

pub struct ScopedGatewayTransport {
    host_name: String,
    base_url: String,
    token: String,
    online: AtomicBool,
}

impl ScopedGatewayTransport {
    pub fn new(host_name: impl Into<String>, base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            host_name: host_name.into(),
            base_url: sanitize_gateway_url(&base_url.into()),
            token: token.into().trim().to_string(),
            online: AtomicBool::new(true),
        }
    }

    pub fn from_config(cfg: &GatewayHostConfig) -> Self {
        Self::new(cfg.name.clone(), cfg.url.clone(), cfg.token.clone())
    }

    pub fn host_name(&self) -> &str {
        &self.host_name
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn healthz(&self, timeout: Duration) -> Result<Value, String> {
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let url = format!("{}/healthz", self.base_url);
        let resp = agent
            .get(&url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .call()
            .map_err(|e| format!("gateway_healthz_failed: {e}"))?;
        resp.into_json::<Value>()
            .map_err(|e| format!("decode gateway healthz json failed: {e}"))
    }

    pub fn chat_turn_stream(
        &self,
        req: &ChatTurnStreamRequest,
        timeout: Duration,
        mut on_event: impl FnMut(ChatTurnStreamEvent),
    ) -> Result<(), String> {
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let url = format!("{}/chat/stream", self.base_url);
        let payload = serde_json::to_value(req).map_err(|e| format!("encode request: {e}"))?;
        let resp = match agent
            .post(&url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Content-Type", "application/json")
            .send_json(payload)
        {
            Ok(r) => r,
            Err(ureq::Error::Status(status, r)) => {
                if status == 401 {
                    self.online.store(false, Ordering::SeqCst);
                }
                let body = r.into_string().unwrap_or_default();
                return Err(extract_gateway_http_error(status, &body));
            }
            Err(ureq::Error::Transport(t)) => {
                self.online.store(false, Ordering::SeqCst);
                return Err(format!("transport_offline: {t}"));
            }
        };
        self.online.store(true, Ordering::SeqCst);

        let reader = BufReader::new(resp.into_reader());
        for line_res in reader.lines() {
            let Ok(line) = line_res else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<ChatTurnStreamEvent>(trimmed) {
                on_event(ev);
            }
        }
        Ok(())
    }
}

fn extract_gateway_http_error(status: u16, body: &str) -> String {
    if let Ok(resp) = serde_json::from_str::<RpcResponse>(body)
        && let Some(err) = resp.error
    {
        return format!("{}: {}", err.code, err.message);
    }
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let code = val
            .get("code")
            .or_else(|| val.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("gateway_error");
        let msg = val
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(body.trim());
        if !msg.is_empty() {
            return format!("{code}: {msg}");
        }
        return format!("{code}: http {status}");
    }
    let clean = body.trim();
    if status == 401 {
        format!("unauthorized: {}", if clean.is_empty() { "unauthorized" } else { clean })
    } else if status == 403 {
        format!("forbidden: {}", if clean.is_empty() { "forbidden" } else { clean })
    } else {
        format!("gateway_http_{status}: {clean}")
    }
}

impl HostTransport for ScopedGatewayTransport {
    fn transport_kind(&self) -> HostTransportKind {
        HostTransportKind::ScopedGateway
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }

    fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = uuid::Uuid::new_v4().to_string();
        let req = RpcRequest {
            id,
            method: method.to_string(),
            params,
        };
        let payload = serde_json::to_value(&req).map_err(|e| format!("encode rpc: {e}"))?;
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let url = format!("{}/rpc", self.base_url);

        let resp_body = match agent
            .post(&url)
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("Content-Type", "application/json")
            .send_json(payload)
        {
            Ok(r) => {
                self.online.store(true, Ordering::SeqCst);
                r.into_string()
                    .map_err(|e| format!("read gateway response failed: {e}"))?
            }
            Err(ureq::Error::Status(status, r)) => {
                if status == 401 {
                    self.online.store(false, Ordering::SeqCst);
                }
                let body = r.into_string().unwrap_or_default();
                return Err(extract_gateway_http_error(status, &body));
            }
            Err(ureq::Error::Transport(t)) => {
                self.online.store(false, Ordering::SeqCst);
                return Err(format!("transport_offline: {t}"));
            }
        };

        let rpc_resp: RpcResponse = serde_json::from_str(resp_body.trim())
            .map_err(|e| format!("decode gateway rpc response failed: {e}"))?;
        if rpc_resp.ok {
            Ok(rpc_resp.result.unwrap_or(json!(null)))
        } else {
            let err = rpc_resp.error.unwrap_or(tern_bot_proto::RpcError {
                code: "gateway_error".into(),
                message: "unknown gateway error".into(),
            });
            Err(format!("{}: {}", err.code, err.message))
        }
    }
}
