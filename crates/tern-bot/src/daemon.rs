use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tern_bot_proto::{BridgeToHub, RpcRequest, RpcResponse};

use crate::engine::LocalEngine;
use crate::hub::Hub;
use crate::paths::{Paths, atomic_write_text};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonEndpoint {
    pub pid: u32,
    pub addr: String,
    pub token: String,
    pub version: String,
    #[serde(default)]
    pub build_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AuthHello {
    token: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    can_execute_ui: bool,
}

struct SubscriberCleanup {
    hub: Arc<Hub>,
    id: u64,
}

impl Drop for SubscriberCleanup {
    fn drop(&mut self) {
        self.hub.remove_subscriber(self.id);
    }
}

pub fn run_daemon(paths: Paths, listen: Option<&str>) -> Result<(), String> {
    let engine = Arc::new(LocalEngine::open(paths.clone())?);
    let _ = crate::home::sync_builtin_global_skill();
    // Refresh preamble/AGENTS.md/CLAUDE.md for existing bots without recreating missing homes.
    for bot in engine.db.list_bot_records().unwrap_or_default() {
        let home_dir = engine.paths.bot_home(&bot.slug);
        if home_dir.is_dir() {
            let _ = crate::preamble::materialize_preamble(&home_dir, &bot);
        }
    }
    let hub = Arc::new(Hub::new(engine));

    let bind_addr = listen.unwrap_or("127.0.0.1:0");
    let listener = TcpListener::bind(bind_addr)
        .map_err(|e| format!("bind daemon on '{bind_addr}' failed: {e}"))?;
    let actual_addr = listener
        .local_addr()
        .map_err(|e| format!("read daemon local_addr failed: {e}"))?
        .to_string();

    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let info = DaemonEndpoint {
        pid: std::process::id(),
        addr: actual_addr.clone(),
        token: token.clone(),
        version: crate::version::PKG_VERSION.to_string(),
        build_id: crate::version::BUILD_ID.to_string(),
    };
    let info_json =
        serde_json::to_string_pretty(&info).map_err(|e| format!("encode daemon.json: {e}"))?;
    atomic_write_text(&paths.daemon_token_path(), &token, true)
        .map_err(|e| format!("write daemon.token failed: {e}"))?;
    atomic_write_text(&paths.daemon_endpoint_path(), &info_json, true)
        .map_err(|e| format!("write daemon.json failed: {e}"))?;

    // Recover any stale in_flight wakes left by a previous daemon process.
    let _ = hub.recover_stale_wakes();
    // Recover any orphaned remote host installs/updates left behind by a previous daemon process.
    let _ = hub.recover_orphaned_remote_installs();

    // Periodic enabled remote host sync, stale wake recovery & auto-update check.
    let hub_sync = Arc::clone(&hub);
    std::thread::Builder::new()
        .name("tern-bot-remote-sync".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(15));
                hub_sync.recover_and_flush_pending_wakes();
                hub_sync.sync_enabled_remote_hosts();
            }
        })
        .ok();

    hub.refresh_catalog_async();
    crate::scheduler::spawn_scheduler_thread(Arc::clone(&hub), Arc::clone(&hub.scheduler_state));
    crate::connectors::spawn_connector_manager_thread(Arc::clone(&hub), Arc::clone(&hub.connector_mgr));

    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        let hub_conn = Arc::clone(&hub);
        let expected_token = token.clone();
        std::thread::Builder::new()
            .name("tern-bot-ipc-conn".into())
            .spawn(move || {
                let _ = handle_connection(stream, &expected_token, hub_conn);
            })
            .ok();
    }
    Ok(())
}

fn handle_connection(stream: TcpStream, expected_token: &str, hub: Arc<Hub>) -> Result<(), String> {
    let reader_stream = stream
        .try_clone()
        .map_err(|e| format!("clone stream failed: {e}"))?;
    let mut reader = BufReader::new(reader_stream);
    let mut writer = stream;

    let mut first_line = String::new();
    let n = reader
        .read_line(&mut first_line)
        .map_err(|e| format!("read auth line failed: {e}"))?;
    if n == 0 {
        return Ok(());
    }
    let hello: AuthHello = serde_json::from_str(first_line.trim())
        .map_err(|e| format!("invalid auth header: {e}"))?;
    if hello.token != expected_token {
        let _ = writeln!(
            writer,
            "{}",
            serde_json::to_string(&RpcResponse::err("", "unauthorized", "invalid daemon token"))
                .unwrap_or_default()
        );
        return Err("unauthorized".into());
    }

    if matches!(hello.role.as_deref(), Some("bridge") | Some("observer")) {
        let is_observer_role = hello.role.as_deref() == Some("observer");
        let initial_can_execute_ui = !is_observer_role && hello.can_execute_ui;
        let (sub_id, rx) = hub.register_subscriber(initial_can_execute_ui);
        let sub_cleanup = SubscriberCleanup {
            hub: Arc::clone(&hub),
            id: sub_id,
        };
        // Send cached agent catalog first, then compact initial snapshot without repeating catalog.
        let init_catalog = hub.agent_catalog();
        if let Ok(line) = serde_json::to_string(&tern_bot_proto::HubToBridge::AgentCatalog {
            catalog: init_catalog,
        }) {
            let _ = writeln!(writer, "{line}");
            let _ = writer.flush();
        }
        let init_snap = hub.build_bots_snapshot_for_bridge();
        if let Ok(line) = serde_json::to_string(&tern_bot_proto::HubToBridge::BotsSnapshot {
            snapshot: init_snap,
        }) {
            let _ = writeln!(writer, "{line}");
            let _ = writer.flush();
        }
        let writer_shutdown = writer.try_clone().ok();
        let hub_tx = Arc::clone(&hub);
        let writer_thread = std::thread::Builder::new()
            .name("tern-bot-bridge-tx".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    let Ok(line) = serde_json::to_string(&msg) else {
                        continue;
                    };
                    if writeln!(writer, "{line}").is_err() || writer.flush().is_err() {
                        break;
                    }
                }
                hub_tx.remove_subscriber(sub_id);
            })
            .map_err(|e| format!("spawn bridge writer failed: {e}"))?;

        for line in reader.lines() {
            let Ok(raw) = line else { break };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<BridgeToHub>(trimmed) {
                if !is_observer_role
                    && matches!(
                        msg,
                        BridgeToHub::FleetSnapshot(_) | BridgeToHub::UiCommandAck(_)
                    )
                {
                    hub.promote_subscriber_ui(sub_id);
                }
                let h = Arc::clone(&hub);
                // Dispatch on worker thread so bridge reads stay non-blocking while waiting on remote/UI acks.
                std::thread::spawn(move || {
                    h.handle_bridge_msg(msg);
                });
            }
        }
        drop(sub_cleanup);
        if let Some(s) = writer_shutdown {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        drop(writer_thread);
        return Ok(());
    }

    for line in reader.lines() {
        let Ok(raw) = line else { break };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<RpcRequest>(trimmed);
        if let Ok(req) = &parsed
            && req.method == "daemon.shutdown"
        {
            let resp = RpcResponse::ok(
                req.id.clone(),
                serde_json::json!({
                    "shutting_down": true,
                    "pid": std::process::id(),
                }),
            );
            let encoded =
                serde_json::to_string(&resp).map_err(|e| format!("encode rpc response: {e}"))?;
            writeln!(writer, "{encoded}").map_err(|e| format!("write rpc response: {e}"))?;
            writer.flush().map_err(|e| format!("flush rpc response: {e}"))?;
            let _ = std::fs::remove_file(hub.engine.paths.daemon_endpoint_path());
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(80));
                std::process::exit(0);
            });
            return Ok(());
        }
        let resp = match parsed {
            Ok(req) => hub.handle_daemon_rpc(req),
            Err(err) => RpcResponse::err("", "invalid_request", format!("decode rpc failed: {err}")),
        };
        let encoded =
            serde_json::to_string(&resp).map_err(|e| format!("encode rpc response: {e}"))?;
        writeln!(writer, "{encoded}").map_err(|e| format!("write rpc response: {e}"))?;
        writer.flush().map_err(|e| format!("flush rpc response: {e}"))?;
    }
    Ok(())
}

pub fn read_daemon_endpoint(paths: &Paths) -> Option<DaemonEndpoint> {
    let raw = std::fs::read_to_string(paths.daemon_endpoint_path()).ok()?;
    serde_json::from_str::<DaemonEndpoint>(&raw).ok()
}

pub fn connect_rpc_client(paths: &Paths) -> Result<(TcpStream, DaemonEndpoint), String> {
    let ep = read_daemon_endpoint(paths)
        .ok_or_else(|| "daemon_not_running: daemon.json missing".to_string())?;
    let stream = TcpStream::connect(&ep.addr)
        .map_err(|e| format!("daemon_unreachable: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(20))).ok();
    Ok((stream, ep))
}

pub fn call_daemon_rpc(
    paths: &Paths,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    call_daemon_rpc_with_timeout(paths, method, params, Duration::from_secs(20))
}

pub fn call_daemon_rpc_with_timeout(
    paths: &Paths,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let (mut stream, ep) = connect_rpc_client(paths)?;
    if !ep.build_id.is_empty() && ep.build_id != crate::version::BUILD_ID {
        static WARNED_MISMATCH: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !WARNED_MISMATCH.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!(
                "[tern-bot] WARNING: cli_daemon_mismatch (cli={} != daemon={}); update or restart daemon",
                crate::version::BUILD_ID,
                ep.build_id
            );
        }
    }
    stream.set_read_timeout(Some(timeout)).ok();
    let auth = serde_json::to_string(&AuthHello {
        token: ep.token,
        role: Some("rpc".into()),
        can_execute_ui: false,
    })
    .unwrap();
    let req = RpcRequest {
        id: uuid::Uuid::new_v4().to_string(),
        method: method.to_string(),
        params,
    };
    let req_line = serde_json::to_string(&req).map_err(|e| format!("encode req: {e}"))?;
    writeln!(stream, "{auth}").map_err(|e| format!("write auth: {e}"))?;
    writeln!(stream, "{req_line}").map_err(|e| format!("write req: {e}"))?;
    stream.flush().map_err(|e| format!("flush req: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .map_err(|e| format!("read daemon response: {e}"))?;
    if n == 0 {
        return Err("daemon_eof: empty response".into());
    }
    let resp: RpcResponse =
        serde_json::from_str(line.trim()).map_err(|e| format!("decode daemon response: {e}"))?;
    if resp.ok {
        Ok(resp.result.unwrap_or(serde_json::Value::Null))
    } else {
        let err = resp.error.unwrap();
        Err(format!("{}: {}", err.code, err.message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tern_bot_proto::{FleetSnapshot, HubToBridge, UiCommand, UiCommandOp};

    fn test_hub(tag: &str) -> (Paths, Arc<Hub>) {
        let dir = std::env::temp_dir().join(format!(
            "tern_bot_daemon_test_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths { root: dir };
        let engine = Arc::new(LocalEngine::open(paths.clone()).unwrap());
        (paths, Arc::new(Hub::new(engine)))
    }

    fn spawn_conn(hub: &Arc<Hub>, token: &str) -> (TcpStream, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let h = Arc::clone(hub);
        let tok = token.to_string();
        let handle = std::thread::spawn(move || {
            let (server, _) = listener.accept().unwrap();
            let _ = handle_connection(server, &tok, h);
        });
        let client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        (client, handle)
    }

    fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        cond()
    }

    fn read_msg(reader: &mut BufReader<TcpStream>) -> HubToBridge {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF waiting for HubToBridge frame");
        serde_json::from_str(line.trim()).unwrap()
    }

    #[test]
    fn legacy_observer_receives_snapshots_but_not_ui_commands() {
        let (paths, hub) = test_hub("legacy_obs");
        let (mut client, handle) = spawn_conn(&hub, "tok");
        writeln!(client, r#"{{"token":"tok","role":"bridge"}}"#).unwrap();
        client.flush().unwrap();

        let mut reader = BufReader::new(client.try_clone().unwrap());
        assert!(matches!(read_msg(&mut reader), HubToBridge::AgentCatalog { .. }));
        assert!(matches!(read_msg(&mut reader), HubToBridge::BotsSnapshot { .. }));
        assert!(hub.has_any_subscriber());
        assert!(!hub.has_bridge_subscriber());

        hub.broadcast(HubToBridge::UiCommand(UiCommand {
            id: "ui_1".into(),
            op: UiCommandOp::ClosePane { pane_id: 42 },
        }));
        hub.force_broadcast_snapshot();
        assert!(matches!(
            read_msg(&mut reader),
            HubToBridge::BotsSnapshot { .. }
        ));

        drop(reader);
        drop(client);
        let _ = handle.join();
        assert!(wait_until(Duration::from_secs(2), || !hub.has_any_subscriber()));
        assert!(!hub.has_bridge_subscriber());
        drop(hub);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn explicit_observer_never_promotes_even_with_fleet_snapshot() {
        let (paths, hub) = test_hub("explicit_obs");
        let (mut client, handle) = spawn_conn(&hub, "tok");
        writeln!(client, r#"{{"token":"tok","role":"observer"}}"#).unwrap();
        client.flush().unwrap();

        let mut reader = BufReader::new(client.try_clone().unwrap());
        assert!(matches!(read_msg(&mut reader), HubToBridge::AgentCatalog { .. }));
        assert!(matches!(read_msg(&mut reader), HubToBridge::BotsSnapshot { .. }));

        let snap_msg = serde_json::to_string(&BridgeToHub::FleetSnapshot(FleetSnapshot::default()))
            .unwrap();
        writeln!(client, "{snap_msg}").unwrap();
        client.flush().unwrap();

        std::thread::sleep(Duration::from_millis(120));
        assert!(hub.has_any_subscriber());
        assert!(!hub.has_bridge_subscriber());

        drop(reader);
        drop(client);
        let _ = handle.join();
        assert!(wait_until(Duration::from_secs(2), || !hub.has_any_subscriber()));
        drop(hub);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn window_bridge_with_capability_receives_ui_commands_and_clears_on_close() {
        let (paths, hub) = test_hub("win_bridge");
        let (mut client, handle) = spawn_conn(&hub, "tok");
        writeln!(
            client,
            r#"{{"token":"tok","role":"bridge","can_execute_ui":true}}"#
        )
        .unwrap();
        client.flush().unwrap();

        let mut reader = BufReader::new(client.try_clone().unwrap());
        assert!(matches!(read_msg(&mut reader), HubToBridge::AgentCatalog { .. }));
        assert!(matches!(read_msg(&mut reader), HubToBridge::BotsSnapshot { .. }));
        assert!(hub.has_bridge_subscriber());

        hub.broadcast(HubToBridge::UiCommand(UiCommand {
            id: "ui_cap".into(),
            op: UiCommandOp::ClosePane { pane_id: 99 },
        }));
        match read_msg(&mut reader) {
            HubToBridge::UiCommand(cmd) => assert_eq!(cmd.id, "ui_cap"),
            other => panic!("expected UiCommand, got {other:?}"),
        }

        drop(reader);
        drop(client);
        let _ = handle.join();
        assert!(wait_until(Duration::from_secs(2), || !hub.has_bridge_subscriber()));
        assert!(!hub.has_any_subscriber());
        drop(hub);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn legacy_window_bridge_promotes_on_fleet_snapshot() {
        let (paths, hub) = test_hub("legacy_win");
        let (mut client, handle) = spawn_conn(&hub, "tok");
        writeln!(client, r#"{{"token":"tok","role":"bridge"}}"#).unwrap();
        client.flush().unwrap();

        let mut reader = BufReader::new(client.try_clone().unwrap());
        assert!(matches!(read_msg(&mut reader), HubToBridge::AgentCatalog { .. }));
        assert!(matches!(read_msg(&mut reader), HubToBridge::BotsSnapshot { .. }));
        assert!(!hub.has_bridge_subscriber());

        let snap_msg = serde_json::to_string(&BridgeToHub::FleetSnapshot(FleetSnapshot::default()))
            .unwrap();
        writeln!(client, "{snap_msg}").unwrap();
        client.flush().unwrap();
        assert!(wait_until(Duration::from_secs(2), || hub.has_bridge_subscriber()));

        hub.broadcast(HubToBridge::UiCommand(UiCommand {
            id: "ui_legacy".into(),
            op: UiCommandOp::ClosePane { pane_id: 7 },
        }));
        let mut saw_ui = false;
        for _ in 0..8 {
            match read_msg(&mut reader) {
                HubToBridge::UiCommand(cmd) => {
                    assert_eq!(cmd.id, "ui_legacy");
                    saw_ui = true;
                    break;
                }
                HubToBridge::BotsSnapshot { .. } => continue,
                other => panic!("expected UiCommand (or intervening BotsSnapshot), got {other:?}"),
            }
        }
        assert!(saw_ui, "did not receive UiCommand after FleetSnapshot promotion");

        drop(reader);
        drop(client);
        let _ = handle.join();
        assert!(wait_until(Duration::from_secs(2), || !hub.has_bridge_subscriber()));
        drop(hub);
        let _ = std::fs::remove_dir_all(&paths.root);
    }
}
