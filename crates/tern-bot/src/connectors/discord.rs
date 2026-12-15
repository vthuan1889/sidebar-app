use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::Message;

use crate::connectors::handle_incoming_external_message;
use crate::db::connectors::ConnectorRecord;
use crate::hub::Hub;

pub fn test_discord_token(config: &Value) -> Result<Value, String> {
    let token = config
        .get("bot_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing bot_token in discord connector config".to_string())?;
    let resp = ureq::get("https://discord.com/api/v10/users/@me")
        .set("Authorization", &format!("Bot {token}"))
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("discord @me failed: {e}"))?;
    let me: Value = resp
        .into_json()
        .map_err(|e| format!("decode discord @me: {e}"))?;
    Ok(json!({ "ok": true, "username": me.get("username"), "id": me.get("id") }))
}

pub fn run_discord_connector(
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

    let gw_resp: Value = ureq::get("https://discord.com/api/v10/gateway")
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("discord gateway fetch failed: {e}"))?
        .into_json()
        .map_err(|e| format!("decode discord gateway: {e}"))?;
    let base_url = gw_resp
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("wss://gateway.discord.gg");
    let ws_url = format!("{base_url}/?v=10&encoding=json");

    let (mut socket, _) =
        tungstenite::connect(&ws_url).map_err(|e| format!("discord ws connect failed: {e}"))?;
    match socket.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(Duration::from_secs(1)));
        }
        _ => {}
    }

    let mut hb_interval_ms = 41_250u64;
    let mut last_hb = Instant::now();
    let seq_num = Mutex::new(Value::Null);
    let mut identified = false;
    let bot_ref = format!("{}/{}", rec.bot_host, rec.bot_slug);

    while !stop.load(Ordering::Relaxed) {
        if identified && last_hb.elapsed() >= Duration::from_millis(hb_interval_ms) {
            let d = seq_num.lock().unwrap().clone();
            let hb = json!({ "op": 1, "d": d }).to_string();
            let _ = socket.send(Message::Text(hb.into()));
            last_hb = Instant::now();
        }

        match socket.read() {
            Ok(Message::Text(raw)) => {
                if let Ok(payload) = serde_json::from_str::<Value>(&raw) {
                    if let Some(s) = payload.get("s").filter(|v| !v.is_null()) {
                        *seq_num.lock().unwrap() = s.clone();
                    }
                    let op = payload.get("op").and_then(Value::as_u64).unwrap_or(0);
                    if op == 10 {
                        hb_interval_ms = payload
                            .get("d")
                            .and_then(|d| d.get("heartbeat_interval"))
                            .and_then(Value::as_u64)
                            .unwrap_or(41_250);
                        let identify = json!({
                            "op": 2,
                            "d": {
                                "token": token,
                                "intents": 37376,
                                "properties": {
                                    "os": std::env::consts::OS,
                                    "browser": "tern-bot",
                                    "device": "tern-bot"
                                }
                            }
                        })
                        .to_string();
                        socket
                            .send(Message::Text(identify.into()))
                            .map_err(|e| format!("discord identify send failed: {e}"))?;
                        identified = true;
                        last_hb = Instant::now();
                        let _ = hub
                            .engine
                            .db
                            .update_connector_status(&rec.id, "connected", None);
                        hub.broadcast_snapshot();
                    } else if op == 0
                        && payload.get("t").and_then(Value::as_str) == Some("MESSAGE_CREATE")
                        && let Some(d) = payload.get("d")
                        && let Some(author) = d.get("author")
                        && !author.get("bot").and_then(Value::as_bool).unwrap_or(false)
                    {
                        let uid = author.get("id").and_then(Value::as_str).unwrap_or("");
                        let name = author
                            .get("username")
                            .and_then(Value::as_str)
                            .unwrap_or(uid);
                        let content = d.get("content").and_then(Value::as_str).unwrap_or("");
                        let guild_id = d.get("guild_id").and_then(Value::as_str);
                        if !uid.is_empty() && !content.is_empty() {
                            let _ = handle_incoming_external_message(
                                hub,
                                &rec.bot_id,
                                &bot_ref,
                                "discord",
                                guild_id,
                                uid,
                                name,
                                content,
                            );
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(tungstenite::Error::ConnectionClosed) => break,
            Err(e) => return Err(format!("discord ws read failed: {e}")),
        }
    }
    Ok(())
}
