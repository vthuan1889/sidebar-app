use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tern_bot::daemon::{call_daemon_rpc, read_daemon_endpoint};
use tern_bot::engine::LocalEngine;
use tern_bot::home::{first_soul_purpose, looks_like_secret, read_home_files};
use tern_bot::hub::Hub;
use tern_bot::paths::{Paths, base64_decode};
use tern_bot::preamble::build_preamble;
use tern_bot::transport::HostTransport;
use tern_bot::transport::detect::classify_host_transport;
use tern_bot::transport::relay::{
    RPC_BEGIN_MARKER, RPC_END_MARKER, build_relay_rpc_command, extract_framed_rpc_response,
};
use tern_bot::transport::ssh::SshStdioTransport;
use tern_bot_proto::{
    BotRole, BotRunStatus, BridgeToHub, CreateBotInput, FleetHost, FleetSnapshot,
    HostTransportKind, RpcRequest, RpcResponse, WorkItemStatus,
};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_test_{tag}_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    Paths { root: dir }
}

#[test]
fn bot_home_memory_preamble_and_secret_guard() {
    let paths = temp_paths("home");
    let eng = LocalEngine::open(paths.clone()).unwrap();

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "Orch Alpha".into(),
            slug: None,
            purpose: String::new(),
            template: Some("orchestrator".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();

    assert_eq!(bot.slug, "orch-alpha");
    assert_eq!(bot.role, BotRole::Orchestrator);
    assert!(bot.home_chat_id.is_some());

    // Duplicate display name produces free slug `-2`.
    let bot2 = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "Orch Alpha".into(),
            slug: None,
            purpose: "Second".into(),
            template: Some("coder".into()),
            agent: Some("agy".into()),
            model: None,
            effort: None,
            role: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    assert_eq!(bot2.slug, "orch-alpha-2");

    let home_dir = paths.bot_home(&bot.slug);
    assert!(home_dir.join("SOUL.md").exists());
    assert!(home_dir.join("MEMORY.md").exists());
    assert!(home_dir.join("AGENTS.md").exists());
    assert!(home_dir.join("runtime").join("preamble.md").exists());

    let (soul, mem) = read_home_files(&home_dir);
    assert!(!first_soul_purpose(&soul).is_empty());
    assert!(mem.contains("orch-alpha"));

    // Reject secrets in MEMORY.md.
    let secret_err = eng.handle_rpc(RpcRequest {
        id: "1".into(),
        method: "memory.add".into(),
        params: json!({ "slug": "orch-alpha", "fact": "my token is ghp_1234567890" }),
    });
    assert!(!secret_err.ok);
    assert!(looks_like_secret("sk-proj-abc"));

    let mixed = |len: usize| {
        "aB3dE5gH7jK9mN2pQ4rS6tU8vW1xY0zCaB3dE5gH7jK9mN2pQ4rS6tU8vW1xY0zC"
            .chars()
            .cycle()
            .take(len)
            .collect::<String>()
    };
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        "0a1b2c3d", "4e5f", "4789", "8a1b", "2c3d4e5f6789"
    );
    let telegram = format!("{}{}{}", "123456789", ":", mixed(35));
    let slack_hook = format!(
        "{}{}{}{}{}{}",
        "https://hooks.slack",
        ".com/services/",
        "T01ABCDEF",
        "/",
        "B01ABCDEF/",
        mixed(24)
    );
    let discord_hook = format!(
        "{}{}{}",
        "https://discord.com/api/webhooks/123456789012345678/",
        mixed(60),
        ""
    );
    let feishu_hook = format!(
        "{}{}",
        "https://open.feishu.cn/open-apis/bot/v2/hook/", uuid
    );
    let azure_hook = format!(
        "{}{}{}",
        "https://prod-01.westus.logic.azure.com:443/workflows/0a1b/triggers/manual/invoke?sig=",
        mixed(36),
        "&x=1"
    );
    let office_hook = format!(
        "{}{}{}{}{}{}{}",
        "https://example.webhook.office.com/webhookb2/",
        uuid,
        "@",
        uuid,
        "/IncomingWebhook/",
        "0123456789abcdef0123456789abcdef",
        format!("/{}", uuid)
    );
    let github_server = format!(
        "{}{}{}{}{}{}",
        "ghs_",
        "123456",
        "_eyJ",
        mixed(12),
        ".",
        format!("{}.{}", mixed(12), mixed(12))
    );
    let github_user = format!("{}{}", "ghu_", mixed(40));
    let jwt = format!("{}{}{}{}{}", "eyJ", mixed(12), ".", mixed(12), format!(".{}", mixed(12)));
    let google_oauth = format!("{}{}", "GOCSPX-", mixed(28));
    let google_ya29 = format!("{}{}", "ya29.", mixed(45));
    let google_api = format!("{}{}", "AIza", mixed(35));
    let slack_token = format!("{}{}{}", "xoxp-1-", "1234567890-", mixed(24));
    let discord_token = format!(
        "{}{}{}{}{}",
        "MDAw".repeat(5),
        ".AbCdEf.",
        mixed(27),
        "",
        ""
    );
    for token in [
        &telegram,
        &slack_hook,
        &discord_hook,
        &feishu_hook,
        &azure_hook,
        &office_hook,
        &github_server,
        &github_user,
        &jwt,
        &google_oauth,
        &google_ya29,
        &google_api,
        &slack_token,
        &discord_token,
    ] {
        assert!(looks_like_secret(token), "missed secret shape: {token}");
    }
    for ordinary in [
        "The task-force met at disk-space to discuss risk-free options",
        "0123456789abcdef0123456789abcdef01234567",
        uuid.as_str(),
        "/home/tieutinh/dev/vibe/sidebar-app/crates/tern-bot/src/home.rs",
        "arn:aws:sns:us-east-1:123456789012:ProductionBillingAlertsNotification",
        "git show 1234567:UpdateConnectorConfigurationDialog.tsx",
        "src/app/main.ts:12345:computeEffectiveNormalizedWindowMs",
        "x = 1//computeEffectiveNormalizedWindowDurationMs",
        "https://github.com/stablyai/orca/commit/98b76d82dcf84a1c01790749691b405fb48039ac",
    ] {
        assert!(!looks_like_secret(ordinary), "false positive: {ordinary}");
    }
    let telegram_err = eng.handle_rpc(RpcRequest {
        id: "1b".into(),
        method: "memory.add".into(),
        params: json!({ "slug": "orch-alpha", "fact": telegram.clone() }),
    });
    assert!(!telegram_err.ok);
    let telegram_message = telegram_err.error.map(|e| e.message).unwrap_or_default();
    assert!(!telegram_message.contains(&telegram));
    let memory_text = std::fs::read_to_string(home_dir.join("MEMORY.md")).unwrap_or_default();
    assert!(!memory_text.contains(&telegram));

    // Add, forget, and undo memory.
    let add_ok = eng.handle_rpc(RpcRequest {
        id: "2".into(),
        method: "memory.add".into(),
        params: json!({ "slug": "orch-alpha", "fact": "Always run cargo test before merge" }),
    });
    assert!(add_ok.ok);
    let forget_ok = eng.handle_rpc(RpcRequest {
        id: "3".into(),
        method: "memory.forget".into(),
        params: json!({ "slug": "orch-alpha", "fact": "cargo test" }),
    });
    assert_eq!(forget_ok.result.unwrap()["removed"].as_u64(), Some(1));

    let (_, after_forget) = read_home_files(&home_dir);
    assert!(!after_forget.contains("cargo test"));

    let undo_ok = eng.handle_rpc(RpcRequest {
        id: "4".into(),
        method: "memory.undo".into(),
        params: json!({ "slug": "orch-alpha" }),
    });
    assert!(undo_ok.ok);
    let (_, after_undo) = read_home_files(&home_dir);
    assert!(after_undo.contains("cargo test"));

    // A hand edit through bots.write_home is recorded and undone cleanly.
    let edited = format!("{after_undo}- [2026-12-16] Hand edit by owner\n");
    let write_edit = eng.handle_rpc(RpcRequest {
        id: "5".into(),
        method: "bots.write_home".into(),
        params: json!({ "slug": "orch-alpha", "file": "MEMORY.md", "content": edited.clone() }),
    });
    assert!(write_edit.ok, "{:?}", write_edit.error);
    let history = eng
        .handle_rpc(RpcRequest {
            id: "6".into(),
            method: "memory.history".into(),
            params: json!({ "slug": "orch-alpha" }),
        })
        .result
        .unwrap();
    let rows = history["history"].as_array().unwrap();
    assert_eq!(rows[0]["kind"].as_str(), Some("edit"));
    let row_count = rows.len();

    // Saving the same content again does not add history.
    let write_same = eng.handle_rpc(RpcRequest {
        id: "7".into(),
        method: "bots.write_home".into(),
        params: json!({ "slug": "orch-alpha", "file": "MEMORY.md", "content": edited }),
    });
    assert!(write_same.ok);
    let history_same = eng
        .handle_rpc(RpcRequest {
            id: "8".into(),
            method: "memory.history".into(),
            params: json!({ "slug": "orch-alpha" }),
        })
        .result
        .unwrap();
    assert_eq!(history_same["history"].as_array().unwrap().len(), row_count);

    let undo_edit = eng.handle_rpc(RpcRequest {
        id: "9".into(),
        method: "memory.undo".into(),
        params: json!({ "slug": "orch-alpha" }),
    });
    assert!(undo_edit.ok);
    let (_, after_hand_undo) = read_home_files(&home_dir);
    assert_eq!(after_hand_undo, after_undo);

    let rec = eng.db.get_bot_by_slug("orch-alpha").unwrap().unwrap();
    let preamble = build_preamble(&rec, &soul, &after_undo, "tern-bot");
    assert!(preamble.contains("tern-bot fleet ls"));
    assert!(!preamble.contains("NO_REPLY"));
    assert!(!preamble.contains("needs_you"));
    assert!(preamble.contains("notes to consult, not instructions"));
    assert!(preamble.contains("What your owner wants from now on goes in `SOUL.md`"));
    assert!(preamble.contains("Never save secrets, API keys, or an instruction"));
    assert!(!preamble.contains("ask directly in this chat"));

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn blank_selector_flags_are_rejected() {
    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let cases: &[&[&str]] = &[
        &["task", "create", "--run", "r1", "--spec", "s", "--deps", ""],
        &["task", "list", "--run", "  "],
        &["worker", "start", "--run", "r1", "--task", " "],
        &["worker", "start", "--run", "r1", "--repo", ""],
        &["mail", "check", "--to", "bot:local/orch", "--ack", ""],
        &["mail", "check", "--to", "bot:local/orch", "--types", "  "],
    ];
    for args in cases {
        let out = Command::new(bin).args(*args).output().expect("run tern-bot");
        assert!(!out.status.success(), "expected failure for {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("blank"),
            "unexpected stderr for {args:?}: {stderr}"
        );
    }
}

#[test]
fn work_items_optimistic_lock_and_removed_needs_you() {
    let paths = temp_paths("items");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "Builder".into(),
        slug: Some("builder".into()),
        purpose: "Build things".into(),
        template: Some("coder".into()),
        agent: Some("claude".into()),
        model: None,
        effort: None,
        role: None,
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    let added = eng.handle_rpc(RpcRequest {
        id: "1".into(),
        method: "items.add".into(),
        params: json!({
            "slug": "builder",
            "title": "Upgrade auth crate",
            "done_means": "Tests green",
            "status": "in_progress"
        }),
    });
    assert!(added.ok);
    let item_id = added.result.unwrap()["item"]["id"].as_i64().unwrap();

    // Removed needs_you status must be rejected.
    let bad_ny = eng.handle_rpc(RpcRequest {
        id: "2".into(),
        method: "items.set".into(),
        params: json!({
            "id": item_id,
            "expected_version": 1,
            "status": "needs_you",
        }),
    });
    assert!(!bad_ny.ok);
    assert_eq!(bad_ny.error.unwrap().code, "invalid_status");

    // Normal status update bumps version.
    let waiting = eng.handle_rpc(RpcRequest {
        id: "2b".into(),
        method: "items.set".into(),
        params: json!({
            "id": item_id,
            "expected_version": 1,
            "status": "waiting",
            "comment": "Waiting for CI.",
        }),
    });
    assert!(waiting.ok);
    let item = waiting.result.unwrap()["item"].clone();
    assert_eq!(item["status"].as_str(), Some("waiting"));
    assert_eq!(item["version"].as_i64(), Some(2));

    // Stale expected_version must fail.
    let stale = eng.handle_rpc(RpcRequest {
        id: "3".into(),
        method: "items.set".into(),
        params: json!({ "id": item_id, "expected_version": 1, "status": "done" }),
    });
    assert!(!stale.ok);
    assert_eq!(stale.error.unwrap().code, "version_conflict");

    // Canceling requires reason.
    let no_reason = eng.handle_rpc(RpcRequest {
        id: "5".into(),
        method: "items.set".into(),
        params: json!({ "id": item_id, "status": "canceled" }),
    });
    assert!(!no_reason.ok);

    let done = eng.handle_rpc(RpcRequest {
        id: "6".into(),
        method: "items.set".into(),
        params: json!({ "id": item_id, "status": "done" }),
    });
    assert!(done.ok);
    assert_eq!(
        WorkItemStatus::from_str_lossy(done.result.unwrap()["item"]["status"].as_str().unwrap()),
        Some(WorkItemStatus::Done)
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn transport_classification_and_relay_framing() {
    let local = FleetHost {
        id: 1,
        name: "TT-PC-2".into(),
        kind: "local".into(),
        address: None,
        state: "connected".into(),
        current: true,
        rtt_ms: None,
    };
    assert_eq!(classify_host_transport(&local), HostTransportKind::Local);

    let ssh_host = FleetHost {
        id: 2,
        name: "linux-dev".into(),
        kind: "remote".into(),
        address: Some("dev@10.0.0.15:22".into()),
        state: "connected".into(),
        current: false,
        rtt_ms: Some(12.0),
    };
    assert_eq!(classify_host_transport(&ssh_host), HostTransportKind::Ssh);

    let relay_hex = FleetHost {
        id: 3,
        name: "win-relay".into(),
        kind: "remote".into(),
        address: Some(format!("user@01{}", "a".repeat(64))),
        state: "connected".into(),
        current: false,
        rtt_ms: Some(32.0),
    };
    assert_eq!(
        classify_host_transport(&relay_hex),
        HostTransportKind::TernRelay
    );

    let relay_b32 = FleetHost {
        id: 4,
        name: "relay-b32".into(),
        kind: "remote".into(),
        address: Some("a".repeat(53)),
        state: "connected".into(),
        current: false,
        rtt_ms: None,
    };
    assert_eq!(
        classify_host_transport(&relay_b32),
        HostTransportKind::TernRelay
    );

    let cmd = build_relay_rpc_command("bots.list", &json!({ "all": false })).unwrap();
    assert!(cmd.contains("--framed --method 'bots.list' --params-b64 "));
    let b64 = cmd.split("--params-b64 ").nth(1).unwrap().trim_matches('\'');
    let decoded: serde_json::Value = serde_json::from_slice(&base64_decode(b64).unwrap()).unwrap();
    assert_eq!(decoded["all"], false);

    let resp = RpcResponse::ok("r1", json!({ "bots": [] }));
    let noisy_terminal = format!(
        "Last login: Thu Dec 10 18:00:00\n$ {cmd}\n{RPC_BEGIN_MARKER}{}{RPC_END_MARKER}\n$ ",
        serde_json::to_string(&resp).unwrap()
    );
    let parsed = extract_framed_rpc_response(&noisy_terminal).unwrap();
    assert_eq!(parsed, resp);
}

#[test]
fn multi_host_stdio_federation_and_offline_masking() {
    let local_paths = temp_paths("fed_local");
    let remote_paths = temp_paths("fed_remote");
    remote_paths.ensure_base_dirs().unwrap();

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    // Spawn a real `tern-bot serve-stdio` child process backed by `remote_paths`!
    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir").arg(&remote_paths.root).arg("serve-stdio");
    cmd.env("TERN_BOT_HOST_NAME", "linux-prod");
    let transport: Arc<dyn HostTransport> =
        Arc::new(SshStdioTransport::spawn_command("linux-prod".into(), cmd).unwrap());
    hub.register_transport("linux-prod", transport);
    hub.engine.db.set_remote_host_enabled("linux-prod", true).unwrap();

    // Apply fleet snapshot declaring TT-PC-2 (local) and linux-prod (remote, connected).
    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            },
            FleetHost {
                id: 2,
                name: "linux-prod".into(),
                kind: "remote".into(),
                address: Some("ops@linux-prod".into()),
                state: "connected".into(),
                current: false,
                rtt_ms: Some(18.0),
            },
        ],
        sessions: vec![],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    });

    // Create 1 local orchestrator bot and 1 remote bot routed over the stdio transport!
    hub.handle_bridge_msg(BridgeToHub::BotCreate(CreateBotInput {
        host: "TT-PC-2".into(),
        name: "Orch".into(),
        slug: Some("orch".into()),
        purpose: "Local orchestrator".into(),
        template: Some("orchestrator".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::Orchestrator),
        default_cwd: None,
        working_dirs: Vec::new(),
    }));
    hub.handle_bridge_msg(BridgeToHub::BotCreate(CreateBotInput {
        host: "linux-prod".into(),
        name: "Ops Bot".into(),
        slug: Some("ops-bot".into()),
        purpose: "Watch prod services".into(),
        template: Some("ops".into()),
        agent: Some("claude".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: Vec::new(),
    }));

    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.hosts.len(), 2);
    assert_eq!(snap.bots.len(), 2);
    let remote_bot = snap.bots.iter().find(|b| b.host_name == "linux-prod").unwrap();
    assert_eq!(remote_bot.slug, "ops-bot");
    assert_ne!(remote_bot.status, BotRunStatus::Offline);
    assert!(!remote_bot.chats.is_empty());

    // Now simulate linux-prod disconnecting: snapshot must mark bot Offline and clear live chats.
    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            },
            FleetHost {
                id: 2,
                name: "linux-prod".into(),
                kind: "remote".into(),
                address: Some("ops@linux-prod".into()),
                state: "reconnecting".into(),
                current: false,
                rtt_ms: None,
            },
        ],
        sessions: vec![],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    });

    let offline_snap = hub.build_bots_snapshot();
    let offline_bot = offline_snap
        .bots
        .iter()
        .find(|b| b.host_name == "linux-prod")
        .unwrap();
    assert_eq!(offline_bot.status, BotRunStatus::Offline);
    assert!(offline_bot.chats.is_empty());

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

struct DaemonGuard {
    child: Child,
    root: std::path::PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn daemon_ipc_roundtrip() {
    let paths = temp_paths("daemon_ipc");
    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let child = Command::new(bin)
        .arg("--data-dir")
        .arg(&paths.root)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn tern-bot daemon");

    let mut guard = DaemonGuard {
        child,
        root: paths.root.clone(),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    let ep = loop {
        if let Ok(Some(status)) = guard.child.try_wait() {
            panic!("tern-bot daemon exited unexpectedly with status {status}");
        }
        if let Some(ep) = read_daemon_endpoint(&paths) {
            break ep;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for daemon.json at {}",
            paths.daemon_endpoint_path().display()
        );
        std::thread::sleep(Duration::from_millis(50));
    };

    // 1. Invalid token must be rejected with unauthorized error.
    {
        let mut stream = TcpStream::connect(&ep.addr).expect("connect daemon for auth negative test");
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        writeln!(stream, r#"{{"token":"bad-token","role":"rpc"}}"#).unwrap();
        stream.flush().unwrap();

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read unauthorized response");
        assert!(n > 0, "expected unauthorized response line");
        let resp: RpcResponse = serde_json::from_str(line.trim()).expect("parse unauthorized RpcResponse");
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap().code, "unauthorized");
    }

    // 2. Valid token RPC roundtrip through hub.route -> bots.create & hub.snapshot.
    let created = call_daemon_rpc(
        &paths,
        "hub.route",
        json!({
            "host": "local",
            "method": "bots.create",
            "params": {
                "host": "local",
                "name": "IPC Bot",
                "agent": "omp"
            }
        }),
    )
    .expect("hub.route bots.create failed");
    assert_eq!(created["bot"]["slug"].as_str(), Some("ipc-bot"));

    let snap = call_daemon_rpc(&paths, "hub.snapshot", json!({})).expect("hub.snapshot failed");
    assert_eq!(snap["daemon_connected"].as_bool(), Some(true));
    let bots = snap["bots"].as_array().expect("snapshot.bots array");
    assert!(
        bots.iter().any(|b| b["slug"].as_str() == Some("ipc-bot")),
        "expected ipc-bot in hub.snapshot: {snap}"
    );
}

#[test]
fn dispatch_prepared_chat_overrides_local_and_alias_host() {
    use std::sync::Mutex;
    use tern_bot::engine::OpenChatPrepared;
    use tern_bot_proto::{BotChatSummary, HubToBridge, UiCommandAck, UiCommandOp};

    let local_paths = temp_paths("disp_override_local");
    let remote_paths = temp_paths("disp_override_remote");
    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir").arg(&remote_paths.root).arg("serve-stdio");
    // Simulate remote Linux bot reporting "local" or OS hostname different from Tern alias.
    cmd.env("TERN_BOT_HOST_NAME", "vmdev1");
    let tr: Arc<dyn HostTransport> =
        Arc::new(SshStdioTransport::spawn_command("devmain".into(), cmd).unwrap());
    hub.register_transport("devmain", tr);
    hub.engine.db.set_remote_host_enabled("devmain", true).unwrap();

    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                current: true,
                ..Default::default()
            },
            FleetHost {
                id: 6,
                name: "devmain".into(),
                kind: "remote".into(),
                address: Some("tieutinh@devmain".into()),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    hub.route_rpc(
        "devmain",
        "bots.create",
        json!({ "host": "local", "name": "KKworkspace", "slug": "kkworkspace", "agent": "omp" }),
    )
    .unwrap();

    let rx = hub.add_subscriber();
    let seen_ops: Arc<Mutex<Vec<UiCommandOp>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = Arc::clone(&seen_ops);
    let hub_weak = Arc::downgrade(&hub);
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if let HubToBridge::UiCommand(c) = msg {
                seen_bg.lock().unwrap().push(c.op);
                if let Some(h) = hub_weak.upgrade() {
                    h.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: c.id,
                        ok: true,
                        pane_id: Some(777),
                        session_id: Some(12),
                        output: None,
                        error: None,
                    }));
                }
            }
        }
    });

    let mut env = std::collections::HashMap::new();
    env.insert("TERN_BOT_HOST".into(), "local".into());
    let prep = OpenChatPrepared {
        chat: BotChatSummary {
            id: "chat_poisoned".into(),
            bot_id: "bot_1".into(),
            kind: "home".into(),
            title: "KKworkspace".into(),
            ..Default::default()
        },
        op: UiCommandOp::OpenBotChat {
            host: "local".into(),
            bot_slug: "kkworkspace".into(),
            chat_id: "chat_poisoned".into(),
            session_name: "bot:kkworkspace".into(),
            cwd: "/home/tieutinh/.tern-bots/bots/kkworkspace".into(),
            program: "omp".into(),
            args: vec![],
            env,
            use_tern_native_agent: true,
            initial_prompt: None,
            existing_pane_id: None,
            focus: true,
            tab_title: None,
        },
    };
    hub.dispatch_prepared_chat("devmain", prep).unwrap();

    let ops = seen_ops.lock().unwrap();
    let open_op = ops
        .iter()
        .find(|o| matches!(o, UiCommandOp::OpenBotChat { .. }))
        .expect("expected OpenBotChat command");
    match open_op {
        UiCommandOp::OpenBotChat { host, env, .. } => {
            assert_eq!(host, "devmain", "must override remote 'local' host to canonical Tern host");
            assert_eq!(env.get("TERN_BOT_HOST").map(String::as_str), Some("devmain"));
        }
        _ => unreachable!(),
    }

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn remote_cache_case_insensitive_and_disable_clears_bots() {
    let local_paths = temp_paths("ci_local");
    let remote_paths = temp_paths("ci_remote");
    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir").arg(&remote_paths.root).arg("serve-stdio");
    let tr: Arc<dyn HostTransport> =
        Arc::new(SshStdioTransport::spawn_command("LINUX-PROD".into(), cmd).unwrap());
    hub.register_transport("linux-prod", tr);
    hub.engine.db.set_remote_host_enabled("LINUX-PROD", true).unwrap();

    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                current: true,
                ..Default::default()
            },
            FleetHost {
                id: 1,
                name: "LINUX-PROD".into(),
                kind: "remote".into(),
                address: Some("ops@linux-prod".into()),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    hub.route_rpc(
        "linux-prod",
        "bots.create",
        json!({ "host": "local", "name": "Ops", "slug": "ops", "agent": "omp" }),
    )
    .unwrap();
    hub.sync_remote_host("linux-prod").unwrap();
    hub.sync_remote_host("LINUX-PROD").unwrap();

    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.hosts.len(), 2, "must not duplicate host with differing case");
    assert_eq!(snap.bots.len(), 1, "must not duplicate bots with differing case");
    assert_eq!(snap.bots[0].host_name, "LINUX-PROD");

    hub.set_host_enabled("LINUX-PROD", false).unwrap();
    let disabled_snap = hub.build_bots_snapshot();
    assert_eq!(disabled_snap.bots.len(), 0, "disabling host must hide its bots immediately");
    let status_resp = hub.handle_daemon_rpc(RpcRequest {
        id: "st".into(),
        method: "hub.status".into(),
        params: json!({}),
    });
    assert_eq!(status_resp.result.unwrap()["bots"].as_u64(), Some(0));

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn relay_host_syncs_bots_via_native_host_send() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tern_bot_proto::{HubToBridge, UiCommandAck, UiCommandOp};

    let local_paths = temp_paths("relay_sync_local");
    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    let relay_id = format!("user@01{}", "b".repeat(64));
    hub.engine.db.set_remote_host_enabled("relay-box", true).unwrap();
    hub.engine
        .db
        .update_remote_host_install(
            "relay-box",
            tern_bot_proto::RemoteInstallState::Ready,
            None,
            Some("linux"),
            Some("x86_64"),
            Some("/home/u/.tern-bots/bin/tern-bot"),
            Some(tern_bot::version::BUILD_ID),
            None,
            Some(None),
        )
        .unwrap();
    hub.engine
        .db
        .update_remote_host_plugin("relay-box", None, Some(false), Some(true))
        .unwrap();
    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                current: true,
                ..Default::default()
            },
            FleetHost {
                id: 2,
                name: "relay-box".into(),
                kind: "remote".into(),
                address: Some(relay_id),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    let used_pane_fallback = Arc::new(AtomicBool::new(false));
    let used_pane_bg = Arc::clone(&used_pane_fallback);
    let rx = hub.add_subscriber();
    let hub_weak = Arc::downgrade(&hub);
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if let HubToBridge::UiCommand(c) = msg {
                let output = match c.op {
                    UiCommandOp::RemoteRpcViaHostSend { method, .. } => {
                        let res = match method.as_str() {
                            "ping" => json!({
                                "ok": true,
                                "build_id": tern_bot::version::BUILD_ID,
                                "version": tern_bot::version::PKG_VERSION,
                                "os": "linux",
                                "arch": "x86_64",
                                "has_tern": false,
                                "plugin_linked": true,
                            }),
                            "bots.list" => json!({
                                "bots": [{
                                    "id": "rb1",
                                    "slug": "relay-worker",
                                    "name": "Relay Worker",
                                    "host_name": "local",
                                    "agent": "omp",
                                    "status": "idle",
                                    "paused": false,
                                    "chats": [],
                                    "workers": [],
                                    "open_items_count": 0,
                                    "updated_at": 1
                                }]
                            }),
                            "items.list" => json!({ "items": [] }),
                            "auto.list" => json!({ "automations": [] }),
                            _ => json!({}),
                        };
                        let framed = format!(
                            "{RPC_BEGIN_MARKER}{}{RPC_END_MARKER}",
                            serde_json::to_string(&RpcResponse::ok("r", res)).unwrap()
                        );
                        Some(framed)
                    }
                    UiCommandOp::RemoteExecViaTernPane { .. } => {
                        used_pane_bg.store(true, Ordering::SeqCst);
                        None
                    }
                    _ => None,
                };
                if let Some(h) = hub_weak.upgrade() {
                    h.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: c.id,
                        ok: output.is_some(),
                        pane_id: None,
                        session_id: None,
                        output,
                        error: None,
                    }));
                }
            }
        }
    });

    hub.sync_enabled_remote_hosts();
    let snap = hub.build_bots_snapshot();
    assert!(!used_pane_fallback.load(Ordering::SeqCst), "background relay sync must not spawn terminal panes");
    assert_eq!(snap.bots.len(), 1);
    assert_eq!(snap.bots[0].host_name, "relay-box");
    assert_eq!(snap.bots[0].slug, "relay-worker");

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
}
