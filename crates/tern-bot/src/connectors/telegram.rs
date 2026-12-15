use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::connectors::{ExternalDispatchOutcome, handle_incoming_external_message};
use crate::db::connectors::ConnectorRecord;
use crate::hub::Hub;

pub fn test_telegram_token(config: &Value) -> Result<Value, String> {
    let token = config
        .get("bot_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing bot_token in telegram connector config".to_string())?;
    let url = format!("https://api.telegram.org/bot{token}/getMe");
    let resp = ureq::get(&url)
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("telegram getMe failed: {e}"))?;
    let body: Value = resp
        .into_json()
        .map_err(|e| format!("decode telegram response: {e}"))?;
    Ok(json!({ "ok": body.get("ok").and_then(Value::as_bool).unwrap_or(false), "bot": body.get("result") }))
}

pub fn send_telegram_chunked(token: &str, chat_id: i64, text: &str) -> Result<(), String> {
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    let mut start = 0usize;
    let chars: Vec<char> = text.chars().collect();
    while start < chars.len() || chars.is_empty() {
        let end = (start + 4000).min(chars.len());
        let chunk: String = chars[start..end].iter().collect();
        ureq::post(&url)
            .timeout(Duration::from_secs(10))
            .send_json(json!({ "chat_id": chat_id, "text": chunk }))
            .map_err(|e| format!("telegram sendMessage failed: {e}"))?;
        if end >= chars.len() {
            break;
        }
        start = end;
    }
    Ok(())
}

pub fn run_telegram_connector(
    hub: &Arc<Hub>,
    rec: &ConnectorRecord,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let token = rec
        .config
        .get("bot_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing bot_token".to_string())?
        .to_string();

    let _ = hub
        .engine
        .db
        .update_connector_status(&rec.id, "connected", None);
    hub.broadcast_snapshot();

    let mut offset: i64 = 0;
    let bot_ref = format!("{}/{}", rec.bot_host, rec.bot_slug);
    while !stop.load(Ordering::Relaxed) {
        let url = format!("https://api.telegram.org/bot{token}/getUpdates");
        let resp = ureq::post(&url)
            .timeout(Duration::from_secs(32))
            .send_json(json!({
                "offset": offset,
                "timeout": 25,
                "allowed_updates": ["message"]
            }))
            .map_err(|e| format!("telegram getUpdates failed: {e}"))?;
        let data: Value = resp
            .into_json()
            .map_err(|e| format!("telegram json decode: {e}"))?;
        if let Some(updates) = data.get("result").and_then(Value::as_array) {
            for upd in updates {
                if let Some(uid) = upd.get("update_id").and_then(Value::as_i64) {
                    offset = offset.max(uid + 1);
                }
                let Some(msg) = upd.get("message") else { continue };
                let Some(text) = msg.get("text").and_then(Value::as_str) else { continue };
                let Some(from) = msg.get("from") else { continue };
                if from.get("is_bot").and_then(Value::as_bool).unwrap_or(false) {
                    continue;
                }
                let uid_str = from
                    .get("id")
                    .and_then(Value::as_i64)
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let name = from
                    .get("username")
                    .or_else(|| from.get("first_name"))
                    .and_then(Value::as_str)
                    .unwrap_or(&uid_str);
                let chat_id = msg.get("chat").and_then(|c| c.get("id")).and_then(Value::as_i64);
                match handle_incoming_external_message(
                    hub,
                    &rec.bot_id,
                    &bot_ref,
                    "telegram",
                    chat_id.map(|c| c.to_string()).as_deref(),
                    &uid_str,
                    name,
                    text,
                ) {
                    Ok(ExternalDispatchOutcome::PendingApproval { .. }) => {
                        if let Some(cid) = chat_id {
                            let _ = send_telegram_chunked(
                                &token,
                                cid,
                                "⏳ Đang chờ chủ sở hữu phê duyệt quyền truy cập trong TTbot.",
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
