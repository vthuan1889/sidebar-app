use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use rusqlite::Connection;
use serde_json::json;
use tar::Archive;
use tern_bot::bridge::ensure_daemon_running_with_exe;
use tern_bot::daemon::{DaemonEndpoint, call_daemon_rpc, read_daemon_endpoint};
use tern_bot::db::Db;
use tern_bot::engine::LocalEngine;
use tern_bot::hub::Hub;
use tern_bot::paths::{Paths, atomic_write_text};
use tern_bot::remote_install::{
    InstallChannel, PLUGIN_SYNC_FILE, clean_powershell_stderr, combined_target_key,
    compute_plugin_stamp, find_plugin_dir, find_workspace_root, pack_minimal_source_tarball,
    pack_plugin_tarball, parse_probe_output, windows_relay_install_script, windows_swap_script,
};
use tern_bot::transport::ssh::parse_ssh_config_aliases;
use tern_bot::version;
use tern_bot_proto::{FleetHost, FleetSnapshot, RemoteInstallState, RpcRequest};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!("tern_bot_prov_{tag}_{}", uuid::Uuid::new_v4().simple()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths { root: dir };
    paths.ensure_base_dirs().unwrap();
    paths
}

#[test]
fn build_id_format_and_parser() {
    assert!(version::BUILD_ID.starts_with(&format!("{}+", version::PKG_VERSION)));
    let (_ver, hash) = version::BUILD_ID.split_once('+').unwrap();
    assert_eq!(hash.len(), 12);
    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));

    assert_eq!(
        version::parse_build_id(&format!("tern-bot {}", version::BUILD_ID)),
        Some(version::BUILD_ID.to_string())
    );
    assert_eq!(
        version::parse_build_id("0.1.0+abcdef123456"),
        Some("0.1.0+abcdef123456".to_string())
    );
    assert_eq!(version::parse_build_id("tern-bot 0.1.0"), None);
}

#[test]
fn migration_v2_upgrades_v1_db_safely() {
    let paths = temp_paths("mig_v2");
    let db_path = paths.db_path();
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations VALUES (1, 1000);
             CREATE TABLE remote_hosts (
                 name TEXT PRIMARY KEY,
                 address TEXT,
                 tern_host_id INTEGER,
                 transport TEXT NOT NULL DEFAULT 'unknown',
                 state TEXT NOT NULL DEFAULT 'unknown',
                 last_seen_at INTEGER,
                 capabilities_json TEXT,
                 max_concurrent_workers INTEGER NOT NULL DEFAULT 4
             );
             INSERT INTO remote_hosts (name, address, tern_host_id, transport, state, last_seen_at)
             VALUES ('old-vps', 'root@10.0.0.2', 3, 'ssh', 'connected', 1000);
             CREATE TABLE work_items (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 status TEXT NOT NULL DEFAULT 'planned',
                 updated_at INTEGER NOT NULL
             );
             INSERT INTO work_items (status, updated_at) VALUES ('waiting', 2000), ('planned', 3000);",
        )
        .unwrap();
    }

    let db = Db::open(&db_path).unwrap();
    let rec = db.get_remote_host("old-vps").unwrap().unwrap();
    assert_eq!(rec.name, "old-vps");
    assert!(!rec.enabled);
    assert!(rec.auto_update);
    assert_eq!(rec.install_state, RemoteInstallState::Disabled);

    db.set_remote_host_enabled("old-vps", true).unwrap();
    db.update_remote_host_install(
        "old-vps",
        RemoteInstallState::Ready,
        None,
        Some("linux"),
        Some("x86_64"),
        Some("/root/.tern-bots/bin/tern-bot"),
        Some(version::BUILD_ID),
        None,
        Some(None),
    )
    .unwrap();
    let updated = db.get_remote_host("old-vps").unwrap().unwrap();
    assert!(updated.enabled);
    assert_eq!(updated.install_state, RemoteInstallState::Ready);
    assert_eq!(updated.remote_os.as_deref(), Some("linux"));
    assert_eq!(updated.installed_build_id.as_deref(), Some(version::BUILD_ID));
    // Items already Waiting start their check-back clock at their last update.
    let waiting_since: Vec<Option<i64>> = Connection::open(&db_path)
        .unwrap()
        .prepare("SELECT waiting_since FROM work_items ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(waiting_since, vec![Some(2000), None]);

    drop(db);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn probe_output_parsing_linux_macos_and_windows() {
    let linux = "__TB_PROBE__|Linux|x86_64|/home/dev|1|0.1.0+a1b2c3d4e5f6|/home/dev/.tern-bots/bin/tern-bot\n";
    let lp = parse_probe_output(linux, InstallChannel::Ssh).unwrap();
    assert_eq!(lp.os, "linux");
    assert_eq!(lp.arch, "x86_64");
    assert!(lp.has_cargo);
    assert!(!lp.has_docker);
    assert_eq!(lp.installed_build_id.as_deref(), Some("0.1.0+a1b2c3d4e5f6"));

    let linux_docker = "__TB_PROBE__|Linux|x86_64|/home/tieutinh|0||/home/tieutinh/.tern-bots/bin/tern-bot|1\n";
    let ld = parse_probe_output(linux_docker, InstallChannel::Ssh).unwrap();
    assert!(!ld.has_cargo);
    assert!(ld.has_docker);

    // PTY command echo containing %s must be skipped in favor of real probe line.
    let pty_echo = "printf \"__TB_PROBE__|%s|%s|%s|%s|%s|%s|%s\\n\"\n__TB_PROBE__|Linux|x86_64|/home/tieutinh|0||/home/tieutinh/.tern-bots/bin/tern-bot|1\n";
    let pe = parse_probe_output(pty_echo, InstallChannel::TernRelay).unwrap();
    assert_eq!(pe.os, "linux");
    assert_eq!(pe.arch, "x86_64");
    assert!(pe.has_docker);

    let mac = "__TB_PROBE__|Darwin|arm64|/Users/thuan|0||";
    let mp = parse_probe_output(mac, InstallChannel::TernRelay).unwrap();
    assert_eq!(mp.os, "macos");
    assert_eq!(mp.arch, "aarch64");
    assert!(!mp.has_cargo);
    assert_eq!(mp.installed_build_id, None);
    assert_eq!(mp.remote_bin_path, "/Users/thuan/.tern-bots/bin/tern-bot");

    let win = "__TB_PROBE__|Windows|AMD64|C:\\Users\\thuan|0|tern-bot 0.1.0||0\n";
    let wp = parse_probe_output(win, InstallChannel::Ssh).unwrap();
    assert_eq!(wp.os, "windows");
    assert_eq!(wp.arch, "x86_64");
    assert_eq!(wp.installed_build_id, None);
    assert_eq!(
        wp.remote_bin_path,
        "C:\\Users\\thuan\\.tern-bots\\bin\\tern-bot.exe"
    );
}

#[test]
fn ssh_config_alias_resolution_and_clixml_cleaning() {
    let cfg = "
# comment
Host *
    ServerAliveInterval 60
Host localdev2 localdev2-alias
    HostName 100.88.89.101
    User tieutinh
Host TTKK1 !excluded wildcard-*
    HostName 100.88.81.1
";
    let aliases = parse_ssh_config_aliases(cfg);
    assert!(aliases.iter().any(|a| a == "localdev2"));
    assert!(aliases.iter().any(|a| a == "localdev2-alias"));
    assert!(aliases.iter().any(|a| a == "TTKK1"));
    assert!(!aliases.iter().any(|a| a == "*" || a == "!excluded" || a == "wildcard-*"));

    let clixml = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\"><S S=\"Error\">Program 'tern-bot.exe.new' failed to run: The operation attempted is not supported_x000D__x000A_</S><S S=\"Error\">At line:1 char:1</S></Objs>";
    let cleaned = clean_powershell_stderr(clixml);
    assert!(cleaned.contains("Program 'tern-bot.exe.new' failed to run"));
    assert!(!cleaned.contains("CLIXML"));
}

#[test]
fn minimal_source_tarball_excludes_sidebar_and_target() {
    let ws = find_workspace_root().expect("workspace root");
    let gz = pack_minimal_source_tarball(&ws).unwrap();
    assert!(gz.len() > 10_000 && gz.len() < 2_000_000);

    let dec = GzDecoder::new(&gz[..]);
    let mut ar = Archive::new(dec);
    let mut names = Vec::new();
    let mut root_cargo = String::new();
    for entry in ar.entries().unwrap() {
        let mut e = entry.unwrap();
        let p = e.path().unwrap().to_string_lossy().replace('\\', "/");
        if p == "Cargo.toml" {
            e.read_to_string(&mut root_cargo).unwrap();
        }
        names.push(p);
    }
    assert!(root_cargo.contains("crates/tern-bot"));
    assert!(root_cargo.contains("crates/tern-bot-proto"));
    assert!(names.iter().any(|p| p == "crates/tern-bot/build.rs"));
    assert!(names.iter().any(|p| p == "crates/tern-bot/skills/tern-bot/SKILL.md"));
    assert!(names.iter().any(|p| p == "crates/tern-bot-proto/Cargo.toml"));
    assert!(!names.iter().any(|p| p.contains("/target/")));
    assert!(!names.iter().any(|p| p == "src/main.rs"));
}

#[test]
fn daemon_auto_restarts_on_build_id_mismatch() {
    let paths = temp_paths("self_upgrade");
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_tern-bot"));

    let mut cmd = Command::new(&bin);
    cmd.arg("--data-dir")
        .arg(&paths.root)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();

    let deadline = Instant::now() + Duration::from_secs(6);
    let mut old_ep: Option<DaemonEndpoint> = None;
    while Instant::now() < deadline {
        if let Some(ep) = read_daemon_endpoint(&paths)
            && call_daemon_rpc(&paths, "hub.snapshot", json!({})).is_ok()
        {
            old_ep = Some(ep);
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    let mut old_ep = old_ep.expect("old daemon did not come up");
    assert_eq!(old_ep.build_id, version::BUILD_ID);

    // Overwrite daemon.json build_id with an older mismatched value.
    old_ep.build_id = "0.1.0+000000000000".into();
    atomic_write_text(
        &paths.daemon_endpoint_path(),
        &serde_json::to_string_pretty(&old_ep).unwrap(),
        true,
    )
    .unwrap();

    let (_stream, new_ep) = ensure_daemon_running_with_exe(&paths, Path::new(&bin)).unwrap();
    assert_ne!(new_ep.pid, old_ep.pid);
    assert_eq!(new_ep.build_id, version::BUILD_ID);

    let _ = call_daemon_rpc(&paths, "daemon.shutdown", json!({}));
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn host_disabled_by_default_and_mail_local_alias() {
    let paths = temp_paths("disabled_default");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(eng));

    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            },
            FleetHost {
                id: 1,
                name: "linux-disabled".into(),
                kind: "remote".into(),
                address: Some("ops@linux-disabled".into()),
                state: "connected".into(),
                current: false,
                rtt_ms: Some(12.0),
            },
        ],
        sessions: vec![],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    });

    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.local_build_id.as_deref(), Some(version::BUILD_ID));
    let rem = snap.hosts.iter().find(|h| h.host_name == "linux-disabled").unwrap();
    assert!(!rem.enabled);
    assert!(!rem.online);
    assert_eq!(rem.install_state, RemoteInstallState::Disabled);
    assert_eq!(rem.last_error, None);

    let err = hub
        .route_rpc("linux-disabled", "bots.list", json!({}))
        .unwrap_err();
    assert!(err.starts_with("host_disabled:"));

    // Normalize bot:local/<slug> in mail.send & mail.check (local bot must exist under fail-closed validation).
    hub.engine
        .create_bot(tern_bot_proto::CreateBotInput {
            host: "TT-PC-2".into(),
            name: "Orch".into(),
            slug: Some("orch".into()),
            ..Default::default()
        })
        .unwrap();
    let send_res = hub.engine.handle_rpc(RpcRequest {
        id: "s1".into(),
        method: "mail.send".into(),
        params: json!({
            "from": "owner",
            "to": "bot:local/orch",
            "subject": "Ping",
            "body": "Hello",
        }),
    });
    assert!(send_res.ok, "{:?}", send_res.error);
    let checked = hub.engine.handle_rpc(RpcRequest {
        id: "c1".into(),
        method: "mail.check".into(),
        params: json!({ "to": "bot:local/orch" }),
    });
    assert!(checked.ok);
    let msgs = checked.result.unwrap()["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["to_addr"].as_str(), Some("bot:TT-PC-2/orch"));

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn plugin_stamp_deterministic_and_tarball_valid() {
    let plugin_dir = find_plugin_dir().expect("plugin dir");
    let stamp1 = compute_plugin_stamp(&plugin_dir).unwrap();
    let stamp2 = compute_plugin_stamp(&plugin_dir).unwrap();
    assert_eq!(stamp1, stamp2);
    let (ver, hex) = stamp1.split_once('+').unwrap();
    assert_eq!(ver, "0.2.0");
    assert_eq!(hex.len(), 12);
    assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()));

    let gz = pack_plugin_tarball(&plugin_dir, &stamp1).unwrap();
    assert!(gz.len() > 5_000 && gz.len() < 2_000_000);
    let dec = GzDecoder::new(&gz[..]);
    let mut ar = Archive::new(dec);
    let mut names = Vec::new();
    let mut sync_json = String::new();
    for entry in ar.entries().unwrap() {
        let mut e = entry.unwrap();
        let p = e.path().unwrap().to_string_lossy().replace('\\', "/");
        if p == PLUGIN_SYNC_FILE {
            e.read_to_string(&mut sync_json).unwrap();
        }
        names.push(p);
    }
    assert!(names.iter().any(|p| p == "plugin.toml"));
    assert!(names.iter().any(|p| p == "host.luau"));
    assert!(names.iter().any(|p| p == "ui/sidebar.luau"));
    assert!(names.iter().any(|p| p == PLUGIN_SYNC_FILE));
    assert!(!names.iter().any(|p| p.starts_with("tests/")));
    assert!(!names.iter().any(|p| p == "tern.d.luau"));
    let parsed: serde_json::Value = serde_json::from_str(&sync_json).unwrap();
    assert_eq!(parsed["stamp"].as_str(), Some(stamp1.as_str()));
    assert_eq!(parsed["version"].as_str(), Some("0.2.0"));
}

#[test]
fn probe_output_parsing_extended_plugin_fields() {
    let ext = "__TB_PROBE__|Linux|x86_64|/home/dev|0|0.1.0+abcdef123456|/home/dev/.tern-bots/bin/tern-bot|1|/home/dev/.local/bin/tern|0.2.0+112233445566|0\n";
    let p = parse_probe_output(ext, InstallChannel::Ssh).unwrap();
    assert_eq!(p.tern_bin.as_deref(), Some("/home/dev/.local/bin/tern"));
    assert_eq!(p.installed_plugin_version.as_deref(), Some("0.2.0+112233445566"));
    assert!(!p.plugin_linked);

    let linked = "__TB_PROBE__|Windows|AMD64|C:\\Users\\thuan|0|||0|C:\\Tern\\tern.exe||1\n";
    let lp = parse_probe_output(linked, InstallChannel::Ssh).unwrap();
    assert_eq!(lp.tern_bin.as_deref(), Some("C:\\Tern\\tern.exe"));
    assert_eq!(lp.installed_plugin_version, None);
    assert!(lp.plugin_linked);

    let legacy = "__TB_PROBE__|Linux|x86_64|/home/dev|1|0.1.0+a1b2c3d4e5f6|/home/dev/.tern-bots/bin/tern-bot\n";
    let lg = parse_probe_output(legacy, InstallChannel::Ssh).unwrap();
    assert_eq!(lg.tern_bin, None);
    assert_eq!(lg.installed_plugin_version, None);
    assert!(!lg.plugin_linked);
}

#[test]
fn migration_v5_adds_plugin_columns_safely() {
    let paths = temp_paths("mig_v5");
    let db_path = paths.db_path();
    let db = Db::open(&db_path).unwrap();
    db.set_remote_host_enabled("node-a", true).unwrap();
    db.update_remote_host_plugin("node-a", Some(Some("0.2.0+aabbccddeeff")), Some(true), Some(false))
        .unwrap();
    let rec = db.get_remote_host("node-a").unwrap().unwrap();
    assert_eq!(rec.installed_plugin_version.as_deref(), Some("0.2.0+aabbccddeeff"));
    assert_eq!(rec.has_tern, Some(true));
    assert!(!rec.plugin_linked);

    drop(db);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn provision_offline_host_does_not_strand_updating_state() {
    let paths = temp_paths("offline_no_strand");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            },
            FleetHost {
                id: 7,
                name: "TTKK2".into(),
                kind: "remote".into(),
                address: Some("thuanvo@100.88.81.2".into()),
                state: "disconnected".into(),
                current: false,
                rtt_ms: None,
            },
        ],
        sessions: vec![],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    });
    eng.db.set_remote_host_enabled("TTKK2", true).unwrap();
    eng.db
        .update_remote_host_install(
            "TTKK2",
            RemoteInstallState::Outdated,
            None,
            Some("windows"),
            Some("x86_64"),
            Some(r"C:\Users\thuanvo\.tern-bots\bin\tern-bot.exe"),
            Some("0.1.0+old000000000"),
            None,
            None,
        )
        .unwrap();

    let err = tern_bot::remote_install::provision_or_update_host_sync(&hub, "TTKK2", false)
        .unwrap_err();
    assert!(err.starts_with("host_offline:"), "unexpected error: {err}");

    let rec = eng.db.get_remote_host("TTKK2").unwrap().unwrap();
    assert_eq!(
        rec.install_state,
        RemoteInstallState::Outdated,
        "offline early return must not leave host stranded in Updating/Installing"
    );
    assert_eq!(rec.install_step, None);
    assert_eq!(rec.last_failed_build_id, None);

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn orphaned_updating_state_heals_and_never_blocks_sync_or_snapshot() {
    struct MockHost;
    impl tern_bot::transport::HostTransport for MockHost {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(
            &self,
            method: &str,
            _params: serde_json::Value,
            _t: Duration,
        ) -> Result<serde_json::Value, String> {
            let ping = json!({
                "ok": true,
                "host": "TTKK2",
                "version": "0.1.0",
                "build_id": version::BUILD_ID,
                "os": "windows",
                "arch": "x86_64",
                "has_tern": true,
                "plugin_linked": true,
            });
            match method {
                "ping" => Ok(ping),
                "host.sync_bundle" => Ok(json!({
                    "ping": ping,
                    "bots": [],
                    "items": [],
                    "automations": [],
                    "pending_wakes": [],
                })),
                other => Err(format!("unexpected method: {other}")),
            }
        }
    }

    let paths = temp_paths("orphan_heal");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.register_transport("TTKK2", Arc::new(MockHost));

    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            },
            FleetHost {
                id: 7,
                name: "TTKK2".into(),
                kind: "remote".into(),
                address: Some("thuanvo@100.88.81.2".into()),
                state: "connected".into(),
                current: false,
                rtt_ms: Some(1.0),
            },
        ],
        sessions: vec![],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    });
    eng.db.set_remote_host_enabled("TTKK2", true).unwrap();
    eng.db
        .update_remote_host_install(
            "TTKK2",
            RemoteInstallState::Updating,
            Some("Đang chờ lượt cập nhật..."),
            Some("windows"),
            Some("x86_64"),
            Some(r"C:\Users\thuanvo\.tern-bots\bin\tern-bot.exe"),
            Some(version::BUILD_ID),
            None,
            None,
        )
        .unwrap();

    // Snapshot must not expose orphaned Updating or stale install_step when nothing is in flight.
    let before = hub.build_bots_snapshot();
    let h_before = before
        .hosts
        .iter()
        .find(|h| h.host_name == "TTKK2")
        .expect("TTKK2 present in snapshot");
    assert_ne!(
        h_before.install_state,
        RemoteInstallState::Updating,
        "snapshot must not report orphaned Updating without an in-flight install"
    );
    assert_eq!(h_before.install_step, None);

    // Periodic sync must heal the orphaned row and sync the host back online.
    hub.sync_enabled_remote_hosts();

    let after = hub.build_bots_snapshot();
    let h_after = after
        .hosts
        .iter()
        .find(|h| h.host_name == "TTKK2")
        .expect("TTKK2 present after sync");
    assert!(h_after.online, "TTKK2 should come back online after healing");
    assert_eq!(h_after.install_state, RemoteInstallState::Ready);

    let rec = eng.db.get_remote_host("TTKK2").unwrap().unwrap();
    assert_eq!(rec.install_state, RemoteInstallState::Ready);
    assert_eq!(rec.install_step, None);

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn shift_left_remote_install_invariants() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read_prod = |rel: &str| -> String {
        let raw = std::fs::read_to_string(manifest_dir.join(rel))
            .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"))
            .replace("\r\n", "\n");
        raw.split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&raw)
            .to_string()
    };

    let ri = read_prod("src/remote_install.rs");
    assert!(
        ri.contains("struct InstallStateGuard") && ri.contains("impl Drop for InstallStateGuard"),
        "remote_install.rs must guard install_state transitions with RAII Drop cleanup"
    );

    let daemon = read_prod("src/daemon.rs");
    assert!(
        daemon.contains("recover_orphaned_remote_installs("),
        "daemon.rs must call recover_orphaned_remote_installs( on startup"
    );

    let hub = read_prod("src/hub.rs");
    let sync_start = hub
        .find("pub fn sync_enabled_remote_hosts(")
        .expect("hub.rs must define sync_enabled_remote_hosts");
    let sync_window_end = (sync_start + 800).min(hub.len());
    assert!(
        hub[sync_start..sync_window_end].contains("recover_orphaned_remote_installs("),
        "sync_enabled_remote_hosts must call recover_orphaned_remote_installs("
    );

    let needle = "RemoteInstallState::Installing | RemoteInstallState::Updating";
    let mut from = 0usize;
    while let Some(rel_idx) = hub[from..].find(needle) {
        let idx = from + rel_idx;
        let win_start = idx.saturating_sub(250);
        let win_end = (idx + needle.len() + 250).min(hub.len());
        let window = &hub[win_start..win_end];
        assert!(
            window.contains("in_flight"),
            "hub.rs checks `{needle}` without checking `in_flight` nearby:\n{window}"
        );
        from = idx + needle.len();
    }

    // Defect #1 SSOT: exactly one Windows swap body in remote_install.rs, with Stop-ScheduledTask.
    let swap_count = ri.matches("Move-Item -Force $new $dst").count();
    assert_eq!(
        swap_count, 1,
        "remote_install.rs must have exactly 1 Windows swap body (`Move-Item -Force $new $dst`) via windows_swap_core_script(), found {swap_count}"
    );
    assert!(
        ri.contains("Stop-ScheduledTask"),
        "remote_install.rs must call Stop-ScheduledTask before Stop-Process to avoid IgnoreNew restart races"
    );

    // Defect #2: bounded disk_build_id probe wired through engine.rs -> hub.rs, plus cli_daemon_mismatch.
    let eng = read_prod("src/engine.rs");
    assert!(
        eng.contains("detect_disk_binary_build_id(") && eng.contains("\"disk_build_id\""),
        "engine.rs must emit \"disk_build_id\" via detect_disk_binary_build_id("
    );
    assert!(
        eng.contains("probe_binary_build_id_with_timeout("),
        "engine.rs must probe disk binary build-id via bounded probe_binary_build_id_with_timeout("
    );
    assert!(
        hub.contains("\"disk_build_id\""),
        "hub.rs sync_remote_host must check remote \"disk_build_id\" for disk/RAM drift"
    );
    assert!(
        daemon.contains("cli_daemon_mismatch"),
        "daemon.rs must warn on cli_daemon_mismatch"
    );

    // Defect #3: Scoped Gateway must stay present in lib.rs and main.rs.
    let main_rs = read_prod("src/main.rs");
    let lib_rs = read_prod("src/lib.rs");
    assert!(
        lib_rs.contains("pub mod gateway;") && main_rs.contains("Gateway {"),
        "lib.rs must export `pub mod gateway;` and main.rs must define `Commands::Gateway`"
    );
}

#[test]
fn disk_build_id_drift_marks_remote_host_outdated() {
    struct MockDriftHost;
    impl tern_bot::transport::HostTransport for MockDriftHost {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(
            &self,
            method: &str,
            _params: serde_json::Value,
            _t: Duration,
        ) -> Result<serde_json::Value, String> {
            let ping = json!({
                "ok": true,
                "host": "TTKK1",
                "version": "0.1.0",
                "build_id": version::BUILD_ID,
                "disk_build_id": "0.1.0+stale0000000",
                "os": "windows",
                "arch": "x86_64",
                "has_tern": true,
                "plugin_linked": true,
            });
            match method {
                "ping" => Ok(ping),
                "host.sync_bundle" => Ok(json!({
                    "ping": ping,
                    "bots": [],
                    "items": [],
                    "automations": [],
                    "pending_wakes": [],
                })),
                other => Err(format!("unexpected method: {other}")),
            }
        }
    }

    let paths = temp_paths("disk_drift");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.register_transport("TTKK1", Arc::new(MockDriftHost));
    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            },
            FleetHost {
                id: 8,
                name: "TTKK1".into(),
                kind: "remote".into(),
                address: Some("thuanvo@100.88.81.1".into()),
                state: "connected".into(),
                current: false,
                rtt_ms: Some(1.0),
            },
        ],
        sessions: vec![],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    });
    eng.db.set_remote_host_enabled("TTKK1", true).unwrap();
    // Prevent background auto-update thread from firing real SSH during unit test.
    let tkey = combined_target_key();
    eng.db
        .update_remote_host_install(
            "TTKK1",
            RemoteInstallState::Ready,
            None,
            Some("windows"),
            Some("x86_64"),
            Some(r"C:\Users\thuanvo\.tern-bots\bin\tern-bot.exe"),
            Some(version::BUILD_ID),
            None,
            Some(Some(&tkey)),
        )
        .unwrap();

    hub.sync_remote_host("TTKK1").unwrap();

    let rec = eng.db.get_remote_host("TTKK1").unwrap().unwrap();
    assert_eq!(rec.install_state, RemoteInstallState::Outdated);
    assert_eq!(rec.installed_build_id.as_deref(), Some("0.1.0+stale0000000"));

    let snap = hub.build_bots_snapshot();
    let h = snap
        .hosts
        .iter()
        .find(|h| h.host_name == "TTKK1")
        .expect("TTKK1 in snapshot");
    assert!(h.update_available, "disk_build_id drift must surface update_available");
    assert_eq!(h.installed_build_id.as_deref(), Some("0.1.0+stale0000000"));

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[cfg(windows)]
#[test]
fn windows_swap_script_parses_and_restarts_ignore_new_gateway_tasks() {
    let swap_script = windows_swap_script("0.1.0+abcdef123456");
    let relay_script = windows_relay_install_script("https://example.invalid/tern-bot.exe", "0".repeat(64).as_str());
    let start_idx = swap_script
        .find("$gwTasks=@(")
        .expect("windows_swap_script must capture $gwTasks");
    let end_idx = swap_script
        .find("$up=[Environment]")
        .expect("windows_swap_script must contain PATH update after restart");
    let core_slice = &swap_script[start_idx..end_idx];

    // Mock Windows Task Scheduler with MultipleInstances=IgnoreNew:
    // - Task starts Running with teardownTicks=3
    // - Stop-ScheduledTask / Stop-Process begin async teardown
    // - Each Start-Sleep advances teardown by 1 tick until State='Ready'
    // - Start-ScheduledTask while State='Running' is SILENTLY IGNORED (IgnoreNew!)
    // - After script ends, drain remaining teardown ticks to model parent powershell.exe exiting
    let harness = format!(
        r#"
$ErrorActionPreference = 'Stop'
$parseErrs = $null
[void][System.Management.Automation.Language.Parser]::ParseInput(@'
{swap_script}
'@, [ref]$null, [ref]$parseErrs)
if ($parseErrs -and $parseErrs.Count -gt 0) {{
    throw ("PowerShell parse error(s) in swap script: " + (($parseErrs | ForEach-Object {{ $_.Message }}) -join ' | '))
}}
$relayErrs = $null
[void][System.Management.Automation.Language.Parser]::ParseInput(@'
{relay_script}
'@, [ref]$null, [ref]$relayErrs)
if ($relayErrs -and $relayErrs.Count -gt 0) {{
    throw ("PowerShell parse error(s) in relay script: " + (($relayErrs | ForEach-Object {{ $_.Message }}) -join ' | '))
}}

$script:tasks = @{{
    'StudioOSGatewayTTKK1' = @{{ State = 'Running'; Stopping = $false; TeardownTicks = 3; IgnoredStarts = 0; Started = 0 }}
}}
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("tern_swap_test_" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {{
    $dst = Join-Path $tmp 'tern-bot.exe'
    $new = Join-Path $tmp 'tern-bot.new.exe'
    $old = Join-Path $tmp 'tern-bot.old.exe'
    Set-Content -Path $dst -Value 'old' -NoNewline
    Set-Content -Path $new -Value 'new' -NoNewline

    function Test-Path {{ param([string]$Path) return $false }}
    function Get-Process {{ [CmdletBinding()] param([string]$Name) return @() }}
    function Remove-Item {{ [CmdletBinding()] param([switch]$Force, [switch]$Recurse, [string]$Path) }}
    function Move-Item {{ [CmdletBinding()] param([switch]$Force, [string]$Path, [string]$Destination) }}
    function Get-ScheduledTask {{
        [CmdletBinding()]
        param([string]$TaskName)
        $out = @()
        foreach ($k in $script:tasks.Keys) {{
            if ($k -like $TaskName) {{
                $out += [pscustomobject]@{{ TaskName = $k; State = $script:tasks[$k].State }}
            }}
        }}
        return $out
    }}
    function Stop-ScheduledTask {{
        [CmdletBinding()]
        param([string]$TaskName)
        if ($script:tasks.ContainsKey($TaskName)) {{
            $script:tasks[$TaskName].Stopping = $true
        }}
    }}
    function Stop-Process {{
        [CmdletBinding()]
        param([switch]$Force, [Parameter(ValueFromPipeline=$true)]$InputObject)
        process {{
            foreach ($k in $script:tasks.Keys) {{
                $script:tasks[$k].Stopping = $true
            }}
        }}
    }}
    function Start-Sleep {{
        param([int]$Milliseconds)
        foreach ($k in $script:tasks.Keys) {{
            $t = $script:tasks[$k]
            if ($t.Stopping -and $t.State -eq 'Running') {{
                $t.TeardownTicks--
                if ($t.TeardownTicks -le 0) {{
                    $t.State = 'Ready'
                    $t.Stopping = $false
                }}
            }}
        }}
    }}
    function Start-ScheduledTask {{
        [CmdletBinding()]
        param([string]$TaskName)
        if ($script:tasks.ContainsKey($TaskName)) {{
            $t = $script:tasks[$TaskName]
            if ($t.State -eq 'Running') {{
                $t.IgnoredStarts++
            }} else {{
                $t.State = 'Running'
                $t.Stopping = $false
                $t.TeardownTicks = 3
                $t.Started++
            }}
        }}
    }}

    {core_body}

    # Model async teardown completing after the swap script exits.
    for ($d = 0; $d -lt 5; $d++) {{ Start-Sleep -Milliseconds 100 }}

    $final = $script:tasks['StudioOSGatewayTTKK1']
    Write-Output ("FINAL State=" + $final.State + " Started=" + $final.Started + " IgnoredStarts=" + $final.IgnoredStarts)
    if ($final.State -ne 'Running' -or $final.Started -lt 1 -or $final.IgnoredStarts -ne 0) {{
        exit 2
    }}
}} finally {{
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}}
"#,
        swap_script = swap_script,
        relay_script = relay_script,
        core_body = core_slice
            .replace("Test-Path $old", "$false")
            .replace("Test-Path $dst", "$false")
            .replace("& $dst init --json | Out-Null;", "")
            .replace("Move-Item -Force $dst $old", "")
            .replace("Move-Item -Force $new $dst", "")
            .replace("Get-Process tern-bot -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue;", "Stop-Process -Force -InputObject $null;"),
    );

    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &harness])
        .output()
        .expect("spawn powershell for swap harness");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "IgnoreNew gateway restart harness failed (exit {:?}):\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
}

#[test]
fn probe_binary_build_id_times_out_and_kills_hung_binary() {
    let paths = temp_paths("probe_timeout");
    let script = if cfg!(windows) {
        let p = paths.root.join("hung_probe.cmd");
        std::fs::write(&p, "@echo off\r\nping -n 10 127.0.0.1 >nul\r\n").unwrap();
        p
    } else {
        let p = paths.root.join("hung_probe.sh");
        std::fs::write(&p, "#!/bin/sh\nsleep 10\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
        }
        p
    };

    let t0 = Instant::now();
    let res = LocalEngine::probe_binary_build_id_with_timeout(&script, Duration::from_millis(250));
    let elapsed = t0.elapsed();
    assert_eq!(res, None, "hung binary probe must return None on timeout");
    assert!(
        elapsed < Duration::from_secs(2),
        "hung binary probe took too long: {elapsed:?}"
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn detect_disk_binary_build_id_detects_swap_and_caches_per_path() {
    let paths = temp_paths("disk_swap_cache");
    let bin_dir = paths.root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin_name = if cfg!(windows) {
        "tern-bot.exe"
    } else {
        "tern-bot"
    };
    let bin_path = bin_dir.join(bin_name);
    std::fs::copy(env!("CARGO_BIN_EXE_tern-bot"), &bin_path).unwrap();

    let first = LocalEngine::detect_disk_binary_build_id(&paths);
    assert_eq!(first.as_deref(), Some(version::BUILD_ID));
    let second = LocalEngine::detect_disk_binary_build_id(&paths);
    assert_eq!(second.as_deref(), Some(version::BUILD_ID));

    // Overwrite with invalid content of a different length to bust (len, mtime) cache key.
    std::fs::write(&bin_path, b"not-a-valid-binary-at-all").unwrap();
    let after_corrupt = LocalEngine::detect_disk_binary_build_id(&paths);
    assert_eq!(
        after_corrupt, None,
        "swapping binary on disk must invalidate cache and re-probe"
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn cli_daemon_mismatch_warns_stderr_and_flags_status_json() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let paths = temp_paths("cli_mismatch");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let token = "test_mismatch_token_123456";
    let stale_bid = "0.1.0+stale0000000";

    let ep_json = json!({
        "pid": std::process::id(),
        "addr": addr,
        "token": token,
        "version": "0.1.0",
        "build_id": stale_bid,
    });
    atomic_write_text(
        &paths.daemon_endpoint_path(),
        &serde_json::to_string(&ep_json).unwrap(),
        true,
    )
    .unwrap();

    let server = std::thread::spawn(move || {
        if let Ok((stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut auth_line = String::new();
            let _ = reader.read_line(&mut auth_line);
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let req: RpcRequest = serde_json::from_str(req_line.trim()).unwrap();
            let resp = json!({
                "id": req.id,
                "ok": true,
                "result": {
                    "daemon_running": true,
                    "local_build_id": stale_bid,
                    "hosts": 1,
                    "bots": 0,
                },
            });
            let _ = writeln!(writer, "{}", serde_json::to_string(&resp).unwrap());
            let _ = writer.flush();
        }
    });

    let out = Command::new(env!("CARGO_BIN_EXE_tern-bot"))
        .args(["--data-dir", paths.root.to_str().unwrap(), "status", "--json"])
        .output()
        .expect("spawn tern-bot status");
    let _ = server.join();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "status --json failed: stdout={stdout} stderr={stderr}"
    );
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("valid status JSON");
    assert_eq!(v["cli_daemon_mismatch"].as_bool(), Some(true));
    assert_eq!(v["cli_build_id"].as_str(), Some(version::BUILD_ID));
    assert_eq!(v["local_build_id"].as_str(), Some(stale_bid));
    assert!(
        stderr.contains("cli_daemon_mismatch"),
        "expected cli_daemon_mismatch warning on stderr, got: {stderr}"
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}
