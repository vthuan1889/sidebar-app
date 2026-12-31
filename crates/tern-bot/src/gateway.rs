use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tern_bot_proto::{
    BotAgent, BotRunStatus, BotSummary, ChatTurnStreamEvent, ChatTurnStreamRequest,
    GatewayPrincipal, RpcRequest, RpcResponse, WorkItemSummary,
};
use tungstenite::Message;
use tungstenite::handshake::server::{ErrorResponse, Request as WsRequest, Response as WsResponse};
use tungstenite::http::{HeaderMap, StatusCode};

use crate::adapters::{LaunchOverrides, build_headless_launch_spec};
use crate::engine::LocalEngine;
use crate::headless::{
    HeadlessExecFn, HeadlessExecOutput, extract_assistant_preview, extract_provider_session_id,
    headless_timeout,
};
use crate::preamble::materialize_preamble;
use crate::staff_sandbox::{
    append_staff_audit_log, audit_now_entry, evaluate_command_policy,
    force_staff_thread_key, is_bot_allowed_for_principal, is_staff_owned_chat,
    materialize_omp_sandbox_extension, verify_principal_headers, wrap_untrusted_staff_envelope,
};

pub const DEFAULT_GATEWAY_PORT: u16 = 55895;
const MAX_HTTP_BODY_BYTES: usize = 2 * 1024 * 1024;
const PEEK_BUF_BYTES: usize = 8192;

#[derive(Clone)]
pub struct GatewayConfig {
    pub listen: String,
    pub secret: String,
    pub node_id: String,
    pub custom_exec: Option<HeadlessExecFn>,
}

pub struct GatewayHandle {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl GatewayHandle {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for GatewayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn spawn_gateway_server(
    engine: Arc<LocalEngine>,
    cfg: GatewayConfig,
) -> Result<GatewayHandle, String> {
    if cfg.secret.trim().is_empty() {
        return Err("gateway_secret_required: NODE_SECRET cannot be empty".into());
    }
    let listener = TcpListener::bind(&cfg.listen)
        .map_err(|e| format!("bind gateway on '{}' failed: {e}", cfg.listen))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("read gateway local_addr failed: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("set gateway listener nonblocking failed: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("tern-bot-gateway".into())
        .spawn(move || {
            let shared_cfg = Arc::new(cfg);
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _peer)) => {
                        if stop_bg.load(Ordering::Relaxed) {
                            break;
                        }
                        let eng = Arc::clone(&engine);
                        let c = Arc::clone(&shared_cfg);
                        std::thread::Builder::new()
                            .name("tern-bot-gw-conn".into())
                            .spawn(move || {
                                handle_connection(stream, &eng, &c);
                            })
                            .ok();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        })
        .map_err(|e| format!("spawn gateway accept loop failed: {e}"))?;

    Ok(GatewayHandle {
        addr,
        stop,
        thread: Some(thread),
    })
}

pub fn run_gateway_server(engine: Arc<LocalEngine>, cfg: GatewayConfig) -> Result<(), String> {
    if cfg.secret.trim().is_empty() {
        return Err("gateway_secret_required: NODE_SECRET cannot be empty".into());
    }
    let listener = TcpListener::bind(&cfg.listen)
        .map_err(|e| format!("bind gateway on '{}' failed: {e}", cfg.listen))?;
    let shared_cfg = Arc::new(cfg);
    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let eng = Arc::clone(&engine);
        let c = Arc::clone(&shared_cfg);
        std::thread::Builder::new()
            .name("tern-bot-gw-conn".into())
            .spawn(move || {
                handle_connection(stream, &eng, &c);
            })
            .ok();
    }
    Ok(())
}

fn header_ci(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.as_str().eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn build_ws_err_response(status: StatusCode, msg: &str) -> ErrorResponse {
    tungstenite::http::Response::builder()
        .status(status)
        .body(Some(msg.to_string()))
        .unwrap_or_else(|_| tungstenite::http::Response::new(Some(msg.to_string())))
}

fn is_websocket_upgrade_peek(peek_text: &str) -> bool {
    let head = peek_text.split("\r\n\r\n").next().unwrap_or(peek_text);
    head.lines().any(|line| {
        if let Some((k, v)) = line.split_once(':') {
            k.trim().eq_ignore_ascii_case("upgrade")
                && v.to_ascii_lowercase().contains("websocket")
        } else {
            false
        }
    })
}

fn handle_connection(stream: TcpStream, engine: &Arc<LocalEngine>, cfg: &GatewayConfig) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));

    let mut peek_buf = [0u8; PEEK_BUF_BYTES];
    let n = match stream.peek(&mut peek_buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let peek_text = String::from_utf8_lossy(&peek_buf[..n]);
    if is_websocket_upgrade_peek(&peek_text) {
        handle_websocket_connection(stream, engine, cfg);
    } else {
        handle_http_connection(stream, engine, cfg);
    }
}

fn handle_websocket_connection(stream: TcpStream, engine: &Arc<LocalEngine>, cfg: &GatewayConfig) {
    let mut verified_principal: Option<GatewayPrincipal> = None;
    let secret = cfg.secret.as_str();
    let now_sec = unix_now_secs();

    let ws_res = tungstenite::accept_hdr(
        stream,
        |req: &WsRequest, resp: WsResponse| -> Result<WsResponse, ErrorResponse> {
            let p_hdr = header_ci(req.headers(), "x-studio-principal").unwrap_or_default();
            let sig_hdr = header_ci(req.headers(), "x-studio-principal-sig").unwrap_or_default();
            match verify_principal_headers(&p_hdr, &sig_hdr, secret, now_sec) {
                Ok(principal) => {
                    if principal.is_external_mcp_only() {
                        return Err(build_ws_err_response(
                            StatusCode::FORBIDDEN,
                            "external_zero_execution",
                        ));
                    }
                    verified_principal = Some(principal);
                    Ok(resp)
                }
                Err(code) => Err(build_ws_err_response(StatusCode::UNAUTHORIZED, &code)),
            }
        },
    );

    let Ok(mut ws) = ws_res else {
        return;
    };
    let Some(principal) = verified_principal else {
        return;
    };
    let _ = ws.get_mut().set_read_timeout(None);

    loop {
        match ws.read() {
            Ok(Message::Text(txt)) => {
                let req = match serde_json::from_str::<RpcRequest>(txt.as_str()) {
                    Ok(r) => r,
                    Err(e) => {
                        let err = RpcResponse::err("", "invalid_request", format!("decode error: {e}"));
                        if let Ok(line) = serde_json::to_string(&err) {
                            let _ = ws.send(Message::Text(line.into()));
                        }
                        continue;
                    }
                };
                if req.method == "bots.chat_turn_stream" {
                    let req_id = req.id.clone();
                    let resp = dispatch_gateway_rpc_with_stream(
                        engine,
                        &cfg.node_id,
                        &principal,
                        req,
                        cfg.custom_exec.as_ref(),
                        &mut |ev| {
                            let frame = json!({
                                "id": req_id,
                                "stream": true,
                                "data": ev,
                            });
                            if let Ok(s) = serde_json::to_string(&frame) {
                                let _ = ws.send(Message::Text(s.into()));
                            }
                        },
                    );
                    if let Ok(line) = serde_json::to_string(&resp)
                        && ws.send(Message::Text(line.into())).is_err()
                    {
                        break;
                    }
                } else {
                    let resp = dispatch_gateway_rpc(
                        engine,
                        &cfg.node_id,
                        &principal,
                        req,
                        cfg.custom_exec.as_ref(),
                    );
                    if let Ok(line) = serde_json::to_string(&resp)
                        && ws.send(Message::Text(line.into())).is_err()
                    {
                        break;
                    }
                }
            }
            Ok(Message::Ping(payload)) => {
                if ws.send(Message::Pong(payload)).is_err() {
                    break;
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> Result<ParsedHttpRequest, String> {
    let cloned = stream
        .try_clone()
        .map_err(|e| format!("clone tcp stream failed: {e}"))?;
    let mut reader = BufReader::new(cloned);

    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|e| format!("read request line failed: {e}"))?;
    if n == 0 {
        return Err("eof".into());
    }
    let parts: Vec<&str> = request_line.trim_end_matches(['\r', '\n']).split_whitespace().collect();
    if parts.len() < 2 {
        return Err("malformed request line".into());
    }
    let method = parts[0].to_ascii_uppercase();
    let raw_target = parts[1];
    let path = raw_target.split('?').next().unwrap_or(raw_target).to_string();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|e| format!("read header line failed: {e}"))?;
        if bytes == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.trim_end_matches(['\r', '\n']).split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        return Err("payload_too_large".into());
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("read request body failed: {e}"))?;
    }

    Ok(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_json_response(stream: &mut TcpStream, status: u16, reason: &str, body: &Value) {
    let encoded = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        encoded.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&encoded);
    let _ = stream.flush();
}

fn authenticate_http_principal(
    headers: &HashMap<String, String>,
    secret: &str,
) -> Result<GatewayPrincipal, (u16, &'static str, String)> {
    let p_hdr = headers
        .get("x-studio-principal")
        .map(String::as_str)
        .unwrap_or("");
    let sig_hdr = headers
        .get("x-studio-principal-sig")
        .map(String::as_str)
        .unwrap_or("");
    let principal = verify_principal_headers(p_hdr, sig_hdr, secret, unix_now_secs())
        .map_err(|e| (401, "Unauthorized", e))?;
    if principal.is_external_mcp_only() {
        return Err((
            403,
            "Forbidden",
            "external_zero_execution: external MCP-only collaborators cannot use node gateway".into(),
        ));
    }
    Ok(principal)
}

fn handle_http_connection(mut stream: TcpStream, engine: &Arc<LocalEngine>, cfg: &GatewayConfig) {
    let req = match read_http_request(&mut stream) {
        Ok(r) => r,
        Err(e) if e == "payload_too_large" => {
            write_json_response(&mut stream, 413, "Payload Too Large", &json!({ "error": e }));
            return;
        }
        Err(_) => return,
    };

    if req.method == "GET" && req.path == "/healthz" {
        if req.headers.contains_key("x-studio-principal")
            || req.headers.contains_key("x-studio-principal-sig")
        {
            if let Err((st, reason, code)) = authenticate_http_principal(&req.headers, &cfg.secret) {
                write_json_response(&mut stream, st, reason, &json!({ "ok": false, "error": code }));
                return;
            }
        }
        write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({
                "ok": true,
                "service": "tern-bot-gateway",
                "node_id": cfg.node_id,
                "host_name": engine.local_host_name(),
                "version": crate::version::PKG_VERSION,
                "build_id": crate::version::BUILD_ID,
            }),
        );
        return;
    }

    if req.method == "POST" && req.path == "/rpc" {
        let principal = match authenticate_http_principal(&req.headers, &cfg.secret) {
            Ok(p) => p,
            Err((st, reason, code)) => {
                write_json_response(&mut stream, st, reason, &json!({ "ok": false, "error": code }));
                return;
            }
        };
        let rpc_req = match serde_json::from_slice::<RpcRequest>(&req.body) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = RpcResponse::err("", "invalid_request", format!("decode error: {e}"));
                write_json_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    &serde_json::to_value(err_resp).unwrap_or_default(),
                );
                return;
            }
        };
        let resp = dispatch_gateway_rpc(
            engine,
            &cfg.node_id,
            &principal,
            rpc_req,
            cfg.custom_exec.as_ref(),
        );
        let (status, reason) = match &resp.error {
            Some(e) if e.code == "forbidden" => (403, "Forbidden"),
            Some(e) if e.code == "unauthorized" => (401, "Unauthorized"),
            _ => (200, "OK"),
        };
        write_json_response(
            &mut stream,
            status,
            reason,
            &serde_json::to_value(resp).unwrap_or_default(),
        );
        return;
    }

    if req.method == "POST" && req.path == "/chat/stream" {
        let principal = match authenticate_http_principal(&req.headers, &cfg.secret) {
            Ok(p) => p,
            Err((st, reason, code)) => {
                write_json_response(&mut stream, st, reason, &json!({ "ok": false, "error": code }));
                return;
            }
        };
        let body_val = match serde_json::from_slice::<Value>(&req.body) {
            Ok(v) => v,
            Err(e) => {
                write_json_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": format!("invalid_json: {e}") }),
                );
                return;
            }
        };
        let turn_req: ChatTurnStreamRequest = if let Some(p) = body_val.get("params") {
            match serde_json::from_value(p.clone()) {
                Ok(r) => r,
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": format!("invalid_params: {e}") }),
                    );
                    return;
                }
            }
        } else {
            match serde_json::from_value(body_val) {
                Ok(r) => r,
                Err(e) => {
                    write_json_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": format!("invalid_params: {e}") }),
                    );
                    return;
                }
            }
        };

        // Pre-authorize before opening NDJSON stream so denied requests return crisp HTTP 403.
        if let Err(err) = authorize_chat_turn(engine, &cfg.node_id, &principal, &turn_req.slug) {
            let _ = append_staff_audit_log(
                &engine.paths,
                &audit_now_entry(
                    &cfg.node_id,
                    &principal,
                    &turn_req.slug,
                    "chat_turn_denied",
                    false,
                    &err,
                ),
            );
            write_json_response(
                &mut stream,
                403,
                "Forbidden",
                &json!({ "ok": false, "error": "forbidden", "message": err }),
            );
            return;
        }

        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
        if stream.write_all(head.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        let mut emit = |ev: ChatTurnStreamEvent| {
            if let Ok(line) = serde_json::to_string(&ev) {
                let _ = writeln!(stream, "{line}");
                let _ = stream.flush();
            }
        };
        let _ = execute_gateway_chat_turn(
            engine,
            &cfg.node_id,
            &principal,
            turn_req,
            cfg.custom_exec.as_ref(),
            &mut emit,
        );
        return;
    }

    write_json_response(
        &mut stream,
        404,
        "Not Found",
        &json!({ "ok": false, "error": "not_found" }),
    );
}

fn filter_bot_for_staff(
    bot: &BotSummary,
    principal: &GatewayPrincipal,
    host_name: &str,
) -> Option<BotSummary> {
    if !is_bot_allowed_for_principal(principal, host_name, &bot.slug) {
        return None;
    }
    let chats = bot
        .chats
        .iter()
        .filter(|c| is_staff_owned_chat(&principal.user_id, c))
        .cloned()
        .collect::<Vec<_>>();
    let status = if bot.paused {
        BotRunStatus::Paused
    } else if chats.iter().any(|c| c.status == "working") {
        BotRunStatus::Working
    } else {
        BotRunStatus::Idle
    };
    Some(BotSummary {
        id: bot.id.clone(),
        slug: bot.slug.clone(),
        name: bot.name.clone(),
        host_name: host_name.to_string(),
        agent: bot.agent.clone(),
        model: bot.model.clone(),
        effort: bot.effort.clone(),
        automation_config: Default::default(),
        role: bot.role,
        purpose: bot.purpose.clone(),
        paused: bot.paused,
        status,
        avatar_color: bot.avatar_color.clone(),
        home_chat_id: None,
        home_dir: None,
        working_dirs: bot.working_dirs.clone(),
        chats,
        workers: Vec::new(),
        open_items_count: if principal_allows_tern_item(principal) {
            bot.open_items_count
        } else {
            0
        },
        unread_mail_count: 0,
        failed_mail_count: 0,
        updated_at: bot.updated_at,
    })
}

fn principal_allows_tern_item(principal: &GatewayPrincipal) -> bool {
    principal.is_owner
        || principal.allows_op("tern.item")
        || principal.allows_op("tern:item")
}

fn principal_allows_chat(principal: &GatewayPrincipal) -> bool {
    principal.is_owner
        || principal.allows_op("gateway:connect")
        || principal.allows_op("tern:chat")
        || principal.allows_op("tern.chat")
}

fn authorize_chat_turn(
    engine: &LocalEngine,
    node_id: &str,
    principal: &GatewayPrincipal,
    slug: &str,
) -> Result<(), String> {
    if principal.is_external_mcp_only() {
        return Err("external_zero_execution: external MCP-only cannot execute on node".into());
    }
    if principal.is_owner {
        return Ok(());
    }
    if !principal_allows_chat(principal) {
        return Err("missing_chat_permission: gateway:connect or tern:chat required".into());
    }
    let eff_host = effective_node_host(engine, node_id);
    if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
        return Err(format!("bot_forbidden: '{eff_host}/{slug}' is not in principal scope"));
    }
    Ok(())
}

fn effective_node_host(engine: &LocalEngine, node_id: &str) -> String {
    let trimmed = node_id.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("local") {
        engine.local_host_name()
    } else {
        trimmed.to_string()
    }
}

pub fn dispatch_gateway_rpc(
    engine: &LocalEngine,
    node_id: &str,
    principal: &GatewayPrincipal,
    req: RpcRequest,
    custom_exec: Option<&HeadlessExecFn>,
) -> RpcResponse {
    dispatch_gateway_rpc_with_stream(engine, node_id, principal, req, custom_exec, &mut |_| {})
}

fn dispatch_gateway_rpc_with_stream(
    engine: &LocalEngine,
    node_id: &str,
    principal: &GatewayPrincipal,
    req: RpcRequest,
    custom_exec: Option<&HeadlessExecFn>,
    emit: &mut dyn FnMut(ChatTurnStreamEvent),
) -> RpcResponse {
    if principal.is_external_mcp_only() {
        let _ = append_staff_audit_log(
            &engine.paths,
            &audit_now_entry(
                node_id,
                principal,
                "",
                &format!("rpc_denied:{}", req.method),
                false,
                "external_zero_execution",
            ),
        );
        return RpcResponse::err(
            req.id,
            "forbidden",
            "external_zero_execution: external MCP-only collaborators cannot invoke node RPC",
        );
    }

    if principal.is_owner {
        if req.method == "bots.chat_turn_stream" {
            let turn_req: ChatTurnStreamRequest = match serde_json::from_value(req.params) {
                Ok(r) => r,
                Err(e) => {
                    return RpcResponse::err(req.id, "invalid_params", format!("invalid_params: {e}"));
                }
            };
            return match execute_gateway_chat_turn(engine, node_id, principal, turn_req, custom_exec, emit) {
                Ok(v) => RpcResponse::ok(req.id, v),
                Err(e) => RpcResponse::err(req.id, "chat_turn_failed", e),
            };
        }
        return engine.handle_rpc(req);
    }

    let eff_host = effective_node_host(engine, node_id);
    match req.method.as_str() {
        "ping" => RpcResponse::ok(
            req.id,
            json!({
                "ok": true,
                "host": eff_host,
                "node_id": node_id,
                "version": crate::version::PKG_VERSION,
                "build_id": crate::version::BUILD_ID,
                "os": crate::version::TARGET_OS,
                "arch": crate::version::TARGET_ARCH,
            }),
        ),
        "bots.list" => match engine.list_bots() {
            Ok(all) => {
                let filtered: Vec<BotSummary> = all
                    .iter()
                    .filter_map(|b| filter_bot_for_staff(b, principal, &eff_host))
                    .collect();
                RpcResponse::ok(req.id, json!({ "bots": filtered }))
            }
            Err(e) => RpcResponse::err(req.id, "internal_error", e),
        },
        "bots.show" => {
            let slug = req.params.get("slug").and_then(Value::as_str).unwrap_or("").trim();
            if slug.is_empty() {
                return RpcResponse::err(req.id, "invalid_params", "missing string field 'slug'");
            }
            if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
                let _ = append_staff_audit_log(
                    &engine.paths,
                    &audit_now_entry(node_id, principal, slug, "rpc_denied:bots.show", false, "bot_forbidden"),
                );
                return RpcResponse::err(req.id, "forbidden", format!("bot_forbidden: '{slug}'"));
            }
            match engine.show_bot(slug) {
                Ok(Some(bot)) => match filter_bot_for_staff(&bot, principal, &eff_host) {
                    Some(b) => RpcResponse::ok(req.id, json!({ "bot": b })),
                    None => RpcResponse::err(req.id, "forbidden", format!("bot_forbidden: '{slug}'")),
                },
                Ok(None) => RpcResponse::err(req.id, "bot_not_found", format!("'{slug}'")),
                Err(e) => RpcResponse::err(req.id, "internal_error", e),
            }
        }
        "host.sync_bundle" => {
            let inner = engine.handle_rpc(RpcRequest {
                id: req.id.clone(),
                method: "host.sync_bundle".into(),
                params: json!({
                    "wake_limit": 0,
                }),
            });
            if !inner.ok {
                return inner;
            }
            let raw = inner.result.unwrap_or_default();
            let raw_bots: Vec<BotSummary> = serde_json::from_value(raw.get("bots").cloned().unwrap_or(json!([])))
                .unwrap_or_default();
            let bots: Vec<BotSummary> = raw_bots
                .iter()
                .filter_map(|b| filter_bot_for_staff(b, principal, &eff_host))
                .collect();

            let items: Vec<WorkItemSummary> = if principal_allows_tern_item(principal) {
                let raw_items: Vec<WorkItemSummary> =
                    serde_json::from_value(raw.get("items").cloned().unwrap_or(json!([])))
                        .unwrap_or_default();
                raw_items
                    .into_iter()
                    .filter(|it| {
                        let slug = it.bot_ref.rsplit('/').next().unwrap_or(&it.bot_ref);
                        is_bot_allowed_for_principal(principal, &eff_host, slug)
                    })
                    .collect()
            } else {
                Vec::new()
            };

            RpcResponse::ok(
                req.id,
                json!({
                    "ping": {
                        "ok": true,
                        "host": eff_host,
                        "node_id": node_id,
                        "version": crate::version::PKG_VERSION,
                        "build_id": crate::version::BUILD_ID,
                        "os": crate::version::TARGET_OS,
                        "arch": crate::version::TARGET_ARCH,
                    },
                    "bots": bots,
                    "items": items,
                    "automations": [],
                    "pending_wakes": [],
                    "cleared_stale_panes": 0,
                }),
            )
        }
        "bots.list_chats" => {
            let slug = req.params.get("slug").and_then(Value::as_str).unwrap_or("").trim();
            if slug.is_empty() {
                return RpcResponse::err(req.id, "invalid_params", "missing string field 'slug'");
            }
            if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
                let _ = append_staff_audit_log(
                    &engine.paths,
                    &audit_now_entry(node_id, principal, slug, "rpc_denied:bots.list_chats", false, "bot_forbidden"),
                );
                return RpcResponse::err(req.id, "forbidden", format!("bot_forbidden: '{slug}'"));
            }
            let inner = engine.handle_rpc(RpcRequest {
                id: req.id.clone(),
                method: "bots.list_chats".into(),
                params: req.params,
            });
            if !inner.ok {
                return inner;
            }
            let chats: Vec<tern_bot_proto::BotChatSummary> = serde_json::from_value(
                inner
                    .result
                    .as_ref()
                    .and_then(|v| v.get("chats"))
                    .cloned()
                    .unwrap_or(json!([])),
            )
            .unwrap_or_default();
            let filtered: Vec<_> = chats
                .into_iter()
                .filter(|c| is_staff_owned_chat(&principal.user_id, c))
                .collect();
            RpcResponse::ok(req.id, json!({ "chats": filtered }))
        }
        "bots.resolve_thread_chat" => {
            let slug = req.params.get("slug").and_then(Value::as_str).unwrap_or("").trim();
            if slug.is_empty() {
                return RpcResponse::err(req.id, "invalid_params", "missing string field 'slug'");
            }
            if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
                let _ = append_staff_audit_log(
                    &engine.paths,
                    &audit_now_entry(node_id, principal, slug, "rpc_denied:bots.resolve_thread_chat", false, "bot_forbidden"),
                );
                return RpcResponse::err(req.id, "forbidden", format!("bot_forbidden: '{slug}'"));
            }
            let requested = req.params.get("thread_key").and_then(Value::as_str);
            let forced_tk = force_staff_thread_key(&principal.user_id, requested);
            let raw_title = req
                .params
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Staff Chat");
            let tagged_title = if raw_title.contains(&forced_tk) {
                raw_title.to_string()
            } else {
                format!("[{forced_tk}] {raw_title}")
            };
            let create_if_missing = req
                .params
                .get("create_if_missing")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut forwarded = json!({
                "slug": slug,
                "thread_key": forced_tk,
                "title": tagged_title,
                "create_if_missing": create_if_missing,
            });
            if let Some(ag) = req.params.get("agent") {
                forwarded["agent"] = ag.clone();
            }
            let _ = append_staff_audit_log(
                &engine.paths,
                &audit_now_entry(node_id, principal, slug, "resolve_thread_chat", true, &forced_tk),
            );
            engine.handle_rpc(RpcRequest {
                id: req.id,
                method: "bots.resolve_thread_chat".into(),
                params: forwarded,
            })
        }
        "bots.chat_turn_stream" => {
            let turn_req: ChatTurnStreamRequest = match serde_json::from_value(req.params) {
                Ok(r) => r,
                Err(e) => {
                    return RpcResponse::err(req.id, "invalid_params", format!("invalid_params: {e}"));
                }
            };
            if let Err(err) = authorize_chat_turn(engine, node_id, principal, &turn_req.slug) {
                let _ = append_staff_audit_log(
                    &engine.paths,
                    &audit_now_entry(node_id, principal, &turn_req.slug, "rpc_denied:bots.chat_turn_stream", false, &err),
                );
                return RpcResponse::err(req.id, "forbidden", err);
            }
            match execute_gateway_chat_turn(engine, node_id, principal, turn_req, custom_exec, emit) {
                Ok(v) => RpcResponse::ok(req.id, v),
                Err(e) => RpcResponse::err(req.id, "chat_turn_failed", e),
            }
        }
        "items.list" => {
            if !principal_allows_tern_item(principal) {
                let _ = append_staff_audit_log(
                    &engine.paths,
                    &audit_now_entry(node_id, principal, "", "rpc_denied:items.list", false, "missing_tern_item"),
                );
                return RpcResponse::err(req.id, "forbidden", "missing tern.item permission");
            }
            if let Some(slug) = req.params.get("slug").and_then(Value::as_str)
                && !is_bot_allowed_for_principal(principal, &eff_host, slug)
            {
                return RpcResponse::err(req.id, "forbidden", format!("bot_forbidden: '{slug}'"));
            }
            let inner = engine.handle_rpc(req);
            if !inner.ok {
                return inner;
            }
            let raw_items: Vec<WorkItemSummary> = serde_json::from_value(
                inner
                    .result
                    .as_ref()
                    .and_then(|v| v.get("items"))
                    .cloned()
                    .unwrap_or(json!([])),
            )
            .unwrap_or_default();
            let filtered: Vec<_> = raw_items
                .into_iter()
                .filter(|it| {
                    let slug = it.bot_ref.rsplit('/').next().unwrap_or(&it.bot_ref);
                    is_bot_allowed_for_principal(principal, &eff_host, slug)
                })
                .collect();
            RpcResponse::ok(inner.id, json!({ "items": filtered }))
        }
        "items.show" => {
            if !principal_allows_tern_item(principal) {
                return RpcResponse::err(req.id, "forbidden", "missing tern.item permission");
            }
            let item_id = req.params.get("id").and_then(Value::as_i64).unwrap_or(0);
            if let Ok(Some(detail)) = engine.db.get_item_detail(item_id) {
                let slug = detail.item.bot_ref.rsplit('/').next().unwrap_or(&detail.item.bot_ref);
                if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
                    return RpcResponse::err(req.id, "forbidden", format!("item_forbidden: {item_id}"));
                }
            }
            engine.handle_rpc(req)
        }
        "items.add" => {
            if !principal_allows_tern_item(principal) {
                return RpcResponse::err(req.id, "forbidden", "missing tern.item permission");
            }
            let slug = req.params.get("slug").and_then(Value::as_str).unwrap_or("");
            if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
                return RpcResponse::err(req.id, "forbidden", format!("bot_forbidden: '{slug}'"));
            }
            let _ = append_staff_audit_log(
                &engine.paths,
                &audit_now_entry(node_id, principal, slug, "items.add", true, "item added"),
            );
            engine.handle_rpc(req)
        }
        "items.comment" => {
            if !principal_allows_tern_item(principal) {
                return RpcResponse::err(req.id, "forbidden", "missing tern.item permission");
            }
            let item_id = req.params.get("id").and_then(Value::as_i64).unwrap_or(0);
            if let Ok(Some(detail)) = engine.db.get_item_detail(item_id) {
                let slug = detail.item.bot_ref.rsplit('/').next().unwrap_or(&detail.item.bot_ref);
                if !is_bot_allowed_for_principal(principal, &eff_host, slug) {
                    return RpcResponse::err(req.id, "forbidden", format!("item_forbidden: {item_id}"));
                }
            }
            engine.handle_rpc(req)
        }
        other => {
            let _ = append_staff_audit_log(
                &engine.paths,
                &audit_now_entry(
                    node_id,
                    principal,
                    "",
                    &format!("rpc_denied:{other}"),
                    false,
                    "rpc_not_in_staff_whitelist",
                ),
            );
            RpcResponse::err(req.id, "forbidden", format!("rpc_forbidden_for_staff: '{other}'"))
        }
    }
}

fn execute_gateway_chat_turn(
    engine: &LocalEngine,
    node_id: &str,
    principal: &GatewayPrincipal,
    turn: ChatTurnStreamRequest,
    custom_exec: Option<&HeadlessExecFn>,
    emit: &mut dyn FnMut(ChatTurnStreamEvent),
) -> Result<Value, String> {
    let slug = turn.slug.trim();
    if slug.is_empty() {
        return Err("missing string field 'slug'".into());
    }
    let prompt_clean = turn.prompt.trim();
    if prompt_clean.is_empty() {
        return Err("missing non-empty field 'prompt'".into());
    }

    let bot_rec = engine
        .db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    if bot_rec.paused && principal.is_staff_restricted() {
        return Err(format!("bot_paused: '{slug}' is paused"));
    }

    let eff_host = effective_node_host(engine, node_id);
    let topic_hint = turn.topic.as_deref().or(turn.thread_key.as_deref());
    let thread_key = if principal.is_staff_restricted() {
        force_staff_thread_key(&principal.user_id, topic_hint)
    } else {
        turn.thread_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("home")
            .to_string()
    };

    let chat = if let Some(cid) = turn.chat_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let found = engine
            .db
            .get_chat(cid)?
            .ok_or_else(|| format!("chat_not_found: '{cid}'"))?;
        if principal.is_staff_restricted() && !is_staff_owned_chat(&principal.user_id, &found) {
            return Err("forbidden: chat is not owned by this staff member".into());
        }
        found
    } else {
        let title = turn
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Staff Chat");
        let tagged = if principal.is_staff_restricted() && !title.contains(&thread_key) {
            format!("[{thread_key}] {title}")
        } else {
            title.to_string()
        };
        let resolved_resp = engine.handle_rpc(RpcRequest {
            id: "gw-chat-resolve".into(),
            method: "bots.resolve_thread_chat".into(),
            params: json!({
                "slug": slug,
                "thread_key": thread_key,
                "title": tagged,
                "create_if_missing": true,
            }),
        });
        if !resolved_resp.ok {
            let err = resolved_resp.error.unwrap();
            return Err(format!("{}: {}", err.code, err.message));
        }
        let chat_val = resolved_resp
            .result
            .as_ref()
            .and_then(|v| v.get("chat"))
            .cloned()
            .ok_or_else(|| "missing chat after resolve_thread_chat".to_string())?;
        serde_json::from_value(chat_val).map_err(|e| format!("decode resolved chat: {e}"))?
    };

    let home_dir = engine.paths.bot_home(&bot_rec.slug);
    let preamble_path = materialize_preamble(&home_dir, &bot_rec)?;
    let wrapped_prompt = wrap_untrusted_staff_envelope(
        principal,
        prompt_clean,
        &thread_key,
        &bot_rec.working_dirs,
    );

    let bot_ref = format!("{eff_host}/{}", bot_rec.slug);
    emit(ChatTurnStreamEvent::Started {
        chat_id: chat.id.clone(),
        thread_key: thread_key.clone(),
        bot_ref: bot_ref.clone(),
    });

    if let Some(cmd_check) = prompt_clean.strip_prefix("!exec ")
        && principal.is_staff_restricted()
        && let Err(reason) = evaluate_command_policy(cmd_check, &bot_rec.working_dirs, &home_dir)
    {
        let _ = append_staff_audit_log(
            &engine.paths,
            &audit_now_entry(node_id, principal, slug, "tool_blocked", false, &reason),
        );
        emit(ChatTurnStreamEvent::ToolBlocked {
            tool_name: "exec".into(),
            reason: reason.clone(),
        });
        return Err(reason);
    }

    let mut overrides = LaunchOverrides::default();
    if principal.is_staff_restricted() {
        overrides.extra_env.insert("TERN_BOT_STAFF_SANDBOX".into(), "1".into());
        overrides
            .extra_env
            .insert("TERN_BOT_STAFF_USER_ID".into(), principal.user_id.clone());
        overrides
            .extra_env
            .insert("TERN_BOT_STAFF_EMAIL".into(), principal.email.clone());
        if let Some(first_dir) = bot_rec.working_dirs.first()
            && Path::new(first_dir).is_dir()
        {
            overrides.cwd_override = Some(PathBuf::from(first_dir));
        }
        let eff_agent = BotAgent::from_str_lossy(&chat.agent);
        if eff_agent == BotAgent::Omp {
            let ext_path = materialize_omp_sandbox_extension(
                &engine.paths,
                &chat.id,
                principal,
                &bot_rec.slug,
                &bot_rec.working_dirs,
                &home_dir,
            )?;
            overrides.staff_sandbox_extension_file = Some(ext_path);
        }
    }

    let is_new_session = chat.provider_session_id.is_none();
    let spec = build_headless_launch_spec(
        &bot_rec,
        &chat,
        &home_dir,
        &preamble_path,
        &engine.paths.root,
        &wrapped_prompt,
        is_new_session,
        &overrides,
    )?;

    let preview_prompt: String = prompt_clean.chars().take(160).collect();
    let _ = append_staff_audit_log(
        &engine.paths,
        &audit_now_entry(node_id, principal, slug, "chat_turn", true, &preview_prompt),
    );

    let timeout = headless_timeout();
    let exec_out = match custom_exec {
        Some(f) => f(&spec, timeout)?,
        None => run_subprocess_headless(&spec, timeout)?,
    };

    if exec_out.status != 0 {
        let msg = if !exec_out.stderr.trim().is_empty() {
            exec_out.stderr.trim().to_string()
        } else {
            format!("agent '{}' exited with status {}", spec.program, exec_out.status)
        };
        emit(ChatTurnStreamEvent::Error {
            code: "agent_failed".into(),
            message: msg.clone(),
        });
        return Err(msg);
    }

    let agent_kind = BotAgent::from_str_lossy(&chat.agent);
    let sid = extract_provider_session_id(&agent_kind, &exec_out.stdout);
    if let Some(ref s) = sid
        && chat.provider_session_id.as_deref() != Some(s.as_str())
    {
        let _ = engine.db.set_chat_provider_session_id(&chat.id, Some(s));
    }

    let preview = extract_assistant_preview(&agent_kind, &exec_out.stdout)
        .or_else(|| {
            let trimmed = exec_out.stdout.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
    if let Some(ref text) = preview {
        emit(ChatTurnStreamEvent::Delta { text: text.clone() });
    }
    emit(ChatTurnStreamEvent::Done {
        chat_id: chat.id.clone(),
        thread_key: thread_key.clone(),
        provider_session_id: sid.clone(),
        preview: preview.clone(),
    });

    Ok(json!({
        "ok": true,
        "chat_id": chat.id,
        "thread_key": thread_key,
        "bot_ref": bot_ref,
        "provider_session_id": sid,
        "preview": preview,
    }))
}

fn run_subprocess_headless(
    spec: &crate::adapters::AgentLaunchSpec,
    timeout: Duration,
) -> Result<HeadlessExecOutput, String> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn gateway agent '{}' failed: {e}", spec.program))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = stdout_pipe {
            let _ = BufReader::new(p).read_to_string(&mut s);
        }
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = stderr_pipe {
            let _ = BufReader::new(p).read_to_string(&mut s);
        }
        s
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_t.join();
                    let _ = err_t.join();
                    return Err(format!(
                        "headless_timeout: agent '{}' exceeded {}s",
                        spec.program,
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = out_t.join();
                let _ = err_t.join();
                return Err(format!("wait gateway agent failed: {e}"));
            }
        }
    };
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    Ok(HeadlessExecOutput {
        status,
        stdout,
        stderr,
    })
}
