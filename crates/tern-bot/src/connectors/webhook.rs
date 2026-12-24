use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::connectors::{ExternalDispatchOutcome, handle_incoming_external_message};
use crate::db::connectors::ConnectorRecord;
use crate::hub::Hub;
use crate::paths::now_unix_ms;

type HmacSha256 = Hmac<Sha256>;

pub fn sign_webhook_payload(secret: &str, timestamp_secs: i64, body: &[u8]) -> Result<String, String> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| format!("invalid hmac key: {e}"))?;
    mac.update(timestamp_secs.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    Ok(format!("sha256={}", hex::encode(mac.finalize().into_bytes())))
}

pub fn verify_webhook_signature(
    secret: &str,
    timestamp_secs: i64,
    signature_header: &str,
    body: &[u8],
    now_secs: i64,
) -> Result<(), String> {
    if (now_secs - timestamp_secs).abs() > 300 {
        return Err("stale_timestamp: X-Tern-Timestamp outside 5 minute window".into());
    }
    let hex_part = signature_header
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(signature_header.trim());
    let provided = hex::decode(hex_part).map_err(|_| "invalid_signature_hex".to_string())?;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| format!("invalid hmac key: {e}"))?;
    mac.update(timestamp_secs.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    mac.verify_slice(&provided)
        .map_err(|_| "signature_mismatch".to_string())
}

pub fn bind_webhook_listener(config: &Value) -> Result<(TcpListener, SocketAddr), String> {
    let listen = config
        .get("listen")
        .and_then(Value::as_str)
        .unwrap_or("127.0.0.1:0");
    let allow_lan = config
        .get("allow_lan")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let addr: SocketAddr = listen
        .parse()
        .map_err(|e| format!("invalid webhook listen address '{listen}': {e}"))?;
    if !addr.ip().is_loopback() && !allow_lan {
        return Err("non_loopback_forbidden: pass \"allow_lan\": true to bind non-loopback address".into());
    }
    let listener = TcpListener::bind(addr).map_err(|e| format!("bind webhook '{listen}' failed: {e}"))?;
    let actual = listener
        .local_addr()
        .map_err(|e| format!("webhook local_addr failed: {e}"))?;
    listener.set_nonblocking(true).ok();
    Ok((listener, actual))
}

pub fn handle_webhook_http_connection(
    mut stream: TcpStream,
    hub: &Arc<Hub>,
    rec: &ConnectorRecord,
) -> Result<(), String> {
    stream.set_nonblocking(false).ok();
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 256 * 1024 {
            write_http(&mut stream, 413, &json!({ "ok": false, "error": "payload_too_large" }));
            return Ok(());
        }
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let hdr_str = String::from_utf8_lossy(&buf[..pos]);
            for line in hdr_str.lines() {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(he) = header_end
            && buf.len() >= he + content_len
        {
            break;
        }
    }

    let Some(he) = header_end else {
        write_http(&mut stream, 400, &json!({ "ok": false, "error": "bad_request" }));
        return Ok(());
    };
    let hdr_str = String::from_utf8_lossy(&buf[..he]);
    let mut ts_header: Option<i64> = None;
    let mut sig_header = String::new();
    for line in hdr_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            if kl == "x-tern-timestamp" {
                ts_header = v.trim().parse().ok();
            } else if kl == "x-tern-signature" {
                sig_header = v.trim().to_string();
            }
        }
    }

    let body_end = (he + content_len).min(buf.len());
    let body = &buf[he..body_end];
    let secret = rec
        .config
        .get("secret")
        .and_then(Value::as_str)
        .unwrap_or("");
    let now_secs = now_unix_ms().div_euclid(1000);
    let Some(ts) = ts_header else {
        write_http(&mut stream, 401, &json!({ "ok": false, "error": "missing_timestamp" }));
        return Ok(());
    };
    if let Err(err) = verify_webhook_signature(secret, ts, &sig_header, body, now_secs) {
        write_http(&mut stream, 401, &json!({ "ok": false, "error": err }));
        return Ok(());
    }

    let Ok(payload) = serde_json::from_slice::<Value>(body) else {
        write_http(&mut stream, 400, &json!({ "ok": false, "error": "invalid_json" }));
        return Ok(());
    };
    let sender_id = payload
        .get("sender_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let sender_name = payload
        .get("sender_name")
        .and_then(Value::as_str)
        .unwrap_or(sender_id)
        .trim();
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if sender_id.is_empty() || text.is_empty() {
        write_http(
            &mut stream,
            400,
            &json!({ "ok": false, "error": "missing sender_id or text" }),
        );
        return Ok(());
    }
    let bot_ref = format!("{}/{}", rec.bot_host, rec.bot_slug);
    match handle_incoming_external_message(
        hub,
        &rec.bot_id,
        &bot_ref,
        "webhook",
        payload.get("workspace_id").and_then(Value::as_str),
        sender_id,
        sender_name,
        text,
    ) {
        Ok(ExternalDispatchOutcome::Delivered { mail_id }) => {
            write_http(&mut stream, 200, &json!({ "ok": true, "delivered": true, "mail_id": mail_id }));
        }
        Ok(ExternalDispatchOutcome::PendingApproval { item_id, member_id }) => {
            write_http(
                &mut stream,
                202,
                &json!({
                    "ok": true,
                    "pending_approval": true,
                    "needs_you_item_id": item_id,
                    "member_id": member_id
                }),
            );
        }
        Ok(ExternalDispatchOutcome::Denied) => {
            write_http(&mut stream, 403, &json!({ "ok": false, "error": "denied" }));
        }
        Err(err) => {
            write_http(&mut stream, 500, &json!({ "ok": false, "error": err }));
        }
    }
    Ok(())
}

pub fn run_webhook_connector(
    hub: &Arc<Hub>,
    rec: &ConnectorRecord,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let secret = rec
        .config
        .get("secret")
        .and_then(Value::as_str)
        .unwrap_or("");
    if secret.trim().is_empty() {
        return Err("missing webhook secret".into());
    }
    let (listener, actual_addr) = bind_webhook_listener(&rec.config)?;
    let mut cfg = rec.config.clone();
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert("bound_addr".into(), Value::String(actual_addr.to_string()));
    }
    let _ = hub.engine.db.update_connector_config(&rec.id, &cfg);
    let _ = hub
        .engine
        .db
        .update_connector_status(&rec.id, "connected", None);
    hub.broadcast_snapshot();

    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let h = Arc::clone(hub);
                let mut r = rec.clone();
                r.config = cfg.clone();
                std::thread::spawn(move || {
                    let _ = handle_webhook_http_connection(stream, &h, &r);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(format!("webhook accept error: {e}")),
        }
    }
    Ok(())
}

pub fn test_webhook_self_check(hub: &Hub, rec: &ConnectorRecord) -> Result<Value, String> {
    let secret = rec
        .config
        .get("secret")
        .and_then(Value::as_str)
        .unwrap_or("");
    if secret.trim().is_empty() {
        return Err("missing webhook secret".into());
    }
    let ts = now_unix_ms().div_euclid(1000);
    let body = serde_json::to_vec(&json!({
        "sender_id": "selftest",
        "sender_name": "Self Test",
        "text": "Webhook ping test"
    }))
    .unwrap();
    let sig = sign_webhook_payload(secret, ts, &body)?;
    verify_webhook_signature(secret, ts, &sig, &body, ts)?;
    let _ = hub.engine.db.update_connector_status(&rec.id, "connected", None);
    Ok(json!({
        "ok": true,
        "kind": "webhook",
        "hmac_verified": true,
        "bound_addr": rec.config.get("bound_addr"),
    }))
}

fn write_http(stream: &mut TcpStream, code: u16, body: &Value) {
    let status_text = match code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    let encoded = serde_json::to_string(body).unwrap_or_else(|_| "{}".into());
    let resp = format!(
        "HTTP/1.1 {code} {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{encoded}",
        encoded.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}
