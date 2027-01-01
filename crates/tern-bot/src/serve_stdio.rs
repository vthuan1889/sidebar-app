use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};
use tern_bot_proto::{RpcRequest, RpcResponse};

use crate::engine::LocalEngine;

fn write_line(out: &Arc<Mutex<std::io::BufWriter<std::io::Stdout>>>, line: &str) -> Result<(), String> {
    let mut writer = out.lock().unwrap();
    writer
        .write_all(line.as_bytes())
        .map_err(|e| format!("stdout write failed: {e}"))?;
    writer
        .write_all(b"\n")
        .map_err(|e| format!("stdout write failed: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("stdout flush failed: {e}"))
}

pub fn run_serve_stdio(engine: &LocalEngine) -> Result<(), String> {
    let _ = crate::home::sync_builtin_global_skill();
    let stdin = std::io::stdin();
    let out = Arc::new(Mutex::new(std::io::BufWriter::new(std::io::stdout())));
    let stop = Arc::new(AtomicBool::new(false));

    let db_path = engine.paths.db_path();
    let watcher = if db_path.is_file() {
        let stop_bg = Arc::clone(&stop);
        let out_bg = Arc::clone(&out);
        std::thread::Builder::new()
            .name("tern-bot-stdio-wake-watch".into())
            .spawn(move || {
                let Ok(conn) = Connection::open_with_flags(
                    &db_path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                ) else {
                    return;
                };
                let _ = conn.busy_timeout(Duration::from_millis(500));
                let mut last_dv: Option<i64> = None;
                let mut last_emit: Option<Instant> = None;
                while !stop_bg.load(Ordering::Relaxed) {
                    let dv: Option<i64> = conn.query_row("PRAGMA data_version", [], |r| r.get(0)).ok();
                    let changed = dv.is_some() && dv != last_dv;
                    if changed {
                        let has_immediate: bool = conn
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM mail_messages WHERE wake_state = 'pending' AND acked_at IS NULL AND wake_attempts < ?1 AND urgency IN ('immediate', 'interrupt'))",
                                [crate::headless::MAX_WAKE_ATTEMPTS as i64],
                                |r| r.get::<_, i64>(0),
                            )
                            .map(|v| v != 0)
                            .unwrap_or(false);
                        let has_pending: bool = if has_immediate {
                            true
                        } else {
                            conn.query_row(
                                "SELECT EXISTS(SELECT 1 FROM mail_messages WHERE wake_state = 'pending' AND acked_at IS NULL AND wake_attempts < ?1)",
                                [crate::headless::MAX_WAKE_ATTEMPTS as i64],
                                |r| r.get::<_, i64>(0),
                            )
                            .map(|v| v != 0)
                            .unwrap_or(false)
                        };
                        let throttle = if has_immediate {
                            Duration::from_millis(200)
                        } else {
                            Duration::from_millis(1000)
                        };
                        if has_pending && last_emit.is_none_or(|t| t.elapsed() >= throttle) {
                            if write_line(&out_bg, r#"{"event":"wake_pending"}"#).is_err() {
                                break;
                            }
                            last_emit = Some(Instant::now());
                            last_dv = dv;
                        } else if !has_pending {
                            last_dv = dv;
                        }
                    }
                    for _ in 0..2 {
                        if stop_bg.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            })
            .ok()
    } else {
        None
    };

    let mut run_res = Ok(());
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
        let encoded = match serde_json::to_string(&resp) {
            Ok(s) => s,
            Err(e) => {
                run_res = Err(format!("encode response failed: {e}"));
                break;
            }
        };
        if let Err(e) = write_line(&out, &encoded) {
            run_res = Err(e);
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    if let Some(handle) = watcher {
        let _ = handle.join();
    }
    run_res
}
