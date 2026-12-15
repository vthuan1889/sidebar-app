use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::connectors::handle_incoming_external_message;
use crate::db::connectors::ConnectorRecord;
use crate::hub::Hub;

pub fn test_github_token(config: &Value) -> Result<Value, String> {
    let token = config
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing token in github connector config".to_string())?;
    let repo = config
        .get("repo")
        .and_then(Value::as_str)
        .filter(|s| s.contains('/'))
        .ok_or_else(|| "missing repo (owner/repo) in github connector config".to_string())?;
    let url = format!("https://api.github.com/repos/{repo}");
    let resp = ureq::get(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("User-Agent", "tern-bot/0.1")
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| format!("github repo check failed: {e}"))?;
    let body: Value = resp
        .into_json()
        .map_err(|e| format!("decode github repo response: {e}"))?;
    Ok(json!({ "ok": true, "full_name": body.get("full_name") }))
}

pub fn run_github_connector(
    hub: &Arc<Hub>,
    rec: &ConnectorRecord,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let token = rec
        .config
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing token".to_string())?
        .to_string();
    let repo = rec
        .config
        .get("repo")
        .and_then(Value::as_str)
        .filter(|s| s.contains('/'))
        .ok_or_else(|| "missing repo".to_string())?
        .to_string();

    let _ = hub
        .engine
        .db
        .update_connector_status(&rec.id, "connected", None);
    hub.broadcast_snapshot();

    let mut etag: Option<String> = None;
    let mut seen_ids: HashSet<i64> = HashSet::new();
    let mut initial_seed = true;
    let bot_ref = format!("{}/{}", rec.bot_host, rec.bot_slug);

    while !stop.load(Ordering::Relaxed) {
        let url = format!(
            "https://api.github.com/repos/{repo}/issues/comments?sort=updated&direction=desc&per_page=20"
        );
        let mut req = ureq::get(&url)
            .set("Authorization", &format!("Bearer {token}"))
            .set("User-Agent", "tern-bot/0.1")
            .set("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(12));
        if let Some(et) = &etag {
            req = req.set("If-None-Match", et);
        }

        match req.call() {
            Ok(resp) => {
                if let Some(new_et) = resp.header("ETag") {
                    etag = Some(new_et.to_string());
                }
                if resp.status() != 304
                    && let Ok(Value::Array(comments)) = resp.into_json::<Value>()
                {
                    for c in comments {
                        let cid = c.get("id").and_then(Value::as_i64).unwrap_or(0);
                        if !seen_ids.insert(cid) {
                            continue;
                        }
                        if initial_seed {
                            continue;
                        }
                        let user = c.get("user").and_then(|u| u.get("login")).and_then(Value::as_str).unwrap_or("");
                        let body = c.get("body").and_then(Value::as_str).unwrap_or("");
                        if !user.is_empty() && !body.is_empty() {
                            let _ = handle_incoming_external_message(
                                hub,
                                &rec.bot_id,
                                &bot_ref,
                                "github",
                                Some(&repo),
                                user,
                                user,
                                body,
                            );
                        }
                    }
                    initial_seed = false;
                }
            }
            Err(ureq::Error::Status(304, _)) => {}
            Err(e) => return Err(format!("github poll failed: {e}")),
        }

        for _ in 0..30 {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    Ok(())
}
