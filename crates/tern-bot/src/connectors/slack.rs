use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tungstenite::Message;

use crate::connectors::handle_incoming_external_message;
use crate::db::connectors::ConnectorRecord;
use crate::hub::Hub;

pub fn test_slack_tokens(config: &Value) -> Result<Value, String> {
    let app_token = config
        .get("app_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing app_token in slack connector config".to_string())?;
    let resp = ureq::post("https://slack.com/api/apps.connections.open")
        .set("Authorization", &format!("Bearer {app_token}"))
        .timeout(Duration::from_secs(10))
        .send_string("")
        .map_err(|e| format!("slack apps.connections.open failed: {e}"))?;
    let body: Value = resp
        .into_json()
        .map_err(|e| format!("decode slack response: {e}"))?;
    if !body.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Err(format!("slack auth error: {body}"));
    }
    Ok(json!({ "ok": true, "socket_url_received": body.get("url").is_some() }))
}

pub fn run_slack_connector(
    hub: &Arc<Hub>,
    rec: &ConnectorRecord,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let app_token = rec
        .config
        .get("app_token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing app_token".to_string())?
        .to_string();

    let resp = ureq::post("https://slack.com/api/apps.connections.open")
        .set("Authorization", &format!("Bearer {app_token}"))
        .timeout(Duration::from_secs(10))
        .send_string("")
        .map_err(|e| format!("slack apps.connections.open failed: {e}"))?;
    let body: Value = resp
        .into_json()
        .map_err(|e| format!("decode slack open response: {e}"))?;
    let ws_url = body
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("slack did not return socket url: {body}"))?;

    let (mut socket, _) = tungstenite::connect(ws_url)
        .map_err(|e| format!("slack socket connect failed: {e}"))?;
    set_ws_read_timeout(&mut socket, Duration::from_secs(1));

    let _ = hub
        .engine
        .db
        .update_connector_status(&rec.id, "connected", None);
    hub.broadcast_snapshot();

    let bot_ref = format!("{}/{}", rec.bot_host, rec.bot_slug);
    while !stop.load(Ordering::Relaxed) {
        match socket.read() {
            Ok(msg) => {
                if let Message::Text(raw) = msg
                    && let Ok(env) = serde_json::from_str::<Value>(&raw)
                {
                    if let Some(eid) = env.get("envelope_id").and_then(Value::as_str) {
                        let ack = json!({ "envelope_id": eid }).to_string();
                        let _ = socket.send(Message::Text(ack.into()));
                    }
                    if env.get("type").and_then(Value::as_str) == Some("events_api")
                        && let Some(ev) = env.get("payload").and_then(|p| p.get("event"))
                        && ev.get("type").and_then(Value::as_str) == Some("message")
                        && ev.get("bot_id").is_none()
                    {
                        let user = ev.get("user").and_then(Value::as_str).unwrap_or("");
                        let text = ev.get("text").and_then(Value::as_str).unwrap_or("");
                        let team = env.get("payload").and_then(|p| p.get("team_id")).and_then(Value::as_str);
                        if !user.is_empty() && !text.is_empty() {
                            let _ = handle_incoming_external_message(
                                hub,
                                &rec.bot_id,
                                &bot_ref,
                                "slack",
                                team,
                                user,
                                user,
                                text,
                            );
                        }
                    }
                }
            }
            Err(tungstenite::Error::Io(ref e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(tungstenite::Error::ConnectionClosed) => break,
            Err(e) => return Err(format!("slack ws read error: {e}")),
        }
    }
    Ok(())
}

fn set_ws_read_timeout(
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    dur: Duration,
) {
    match socket.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(Some(dur));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(s) => {
            let _ = s.get_mut().set_read_timeout(Some(dur));
        }
        _ => {}
    }
}
