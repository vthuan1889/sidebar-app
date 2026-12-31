use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tern_bot::engine::LocalEngine;
use tern_bot::hub::{Hub, WakeMode, WakePolicy, WakeRequest};
use tern_bot::paths::Paths;
use tern_bot_proto::{
    BotRole, BotRunStatus, BridgeToHub, CreateBotInput, FleetHost, FleetPane, FleetSession,
    FleetSnapshot, FleetTab, HubToBridge, RpcRequest, UiCommandAck, UiCommandOp, WorkItemStatus,
};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_zero_int_{tag}_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    Paths { root: dir }
}

struct MockBridge {
    cmds: Arc<Mutex<Vec<UiCommandOp>>>,
}

impl MockBridge {
    fn take_cmds(&self) -> Vec<UiCommandOp> {
        let mut g = self.cmds.lock().unwrap();
        std::mem::take(&mut *g)
    }
}

fn spawn_mock_bridge(hub: &Arc<Hub>, reopen_pane_id: u64) -> MockBridge {
    let rx = hub.add_subscriber();
    let hub_weak = Arc::downgrade(hub);
    let cmds = Arc::new(Mutex::new(Vec::new()));
    let cmds_bg = Arc::clone(&cmds);
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if let HubToBridge::UiCommand(cmd) = msg {
                let pane_id = match &cmd.op {
                    UiCommandOp::OpenBotChat {
                        existing_pane_id, ..
                    } => existing_pane_id.or(Some(reopen_pane_id)),
                    UiCommandOp::SendToPane { pane_id, .. } => Some(*pane_id),
                    _ => None,
                };
                cmds_bg.lock().unwrap().push(cmd.op);
                if let Some(h) = hub_weak.upgrade() {
                    h.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: cmd.id,
                        ok: true,
                        pane_id,
                        session_id: None,
                        output: None,
                        error: None,
                    }));
                } else {
                    break;
                }
            }
        }
    });
    MockBridge { cmds }
}

fn rpc(eng: &LocalEngine, method: &str, params: serde_json::Value) -> serde_json::Value {
    let resp = eng.handle_rpc(RpcRequest {
        id: uuid::Uuid::new_v4().to_string(),
        method: method.into(),
        params,
    });
    assert!(resp.ok, "{method} failed: {:?}", resp.error);
    resp.result.unwrap_or(serde_json::Value::Null)
}

fn daemon_rpc(hub: &Arc<Hub>, method: &str, params: serde_json::Value) -> serde_json::Value {
    let resp = hub.handle_daemon_rpc(RpcRequest {
        id: uuid::Uuid::new_v4().to_string(),
        method: method.into(),
        params,
    });
    assert!(resp.ok, "{method} failed: {:?}", resp.error);
    resp.result.unwrap_or(serde_json::Value::Null)
}

fn fleet_with_panes(host_name: &str, panes: Vec<(String, FleetPane)>) -> FleetSnapshot {
    let sessions = panes
        .into_iter()
        .enumerate()
        .map(|(i, (sess_name, pane))| FleetSession {
            id: 100 + i as u64,
            name: sess_name,
            host_id: 1,
            host_name: host_name.into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: i == 0,
            busy: pane.busy,
            tabs: vec![FleetTab {
                id: 1000 + i as u64,
                pos: 1,
                title: pane.title.clone(),
                name: None,
                cwd: pane.cwd.clone(),
                active: true,
                busy: pane.busy,
                panes: vec![pane],
            }],
        })
        .collect();
    FleetSnapshot {
        hosts: vec![FleetHost {
            id: 1,
            name: host_name.into(),
            kind: "local".into(),
            address: None,
            state: "connected".into(),
            current: true,
            rtt_ms: None,
        }],
        sessions,
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    }
}

#[test]
fn waiting_panes_do_not_change_bot_status_and_wake_always_queues() {
    let paths = temp_paths("waiting_queues");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 6999);

    let rev = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "Reviewer".into(),
            slug: Some("reviewer".into()),
            purpose: "Review".into(),
            template: Some("reviewer".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    let rev_chat = rev.home_chat_id.unwrap();
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({ "chat_id": rev_chat, "pane_id": 5101, "session_name": "bot:reviewer" }),
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:reviewer".into(),
            FleetPane {
                id: 5101,
                title: "omp — Reviewer".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("waiting_input".into()),
                status: Some("waiting".into()),
                ..Default::default()
            },
        )],
    ));

    let snap = hub.build_bots_snapshot();
    let rev_bot = snap.bots.iter().find(|b| b.slug == "reviewer").unwrap();
    assert_eq!(rev_bot.status, BotRunStatus::Idle);
    assert_eq!(rev_bot.chats[0].status, "waiting");

    let status_val = daemon_rpc(&hub, "hub.status", json!({}));
    assert!(
        status_val.get("needs_you").is_none(),
        "hub.status must not include needs_you: {status_val}"
    );

    bridge.take_cmds();
    let receipt = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "reviewer".into(),
        target_chat_id: Some(rev_chat),
        thread_key: Some("home".into()),
        title: None,
        mail_id: None,
        mail_summary: None,
        msg_type: "note".into(),
        body: "Please check when ready".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: false,
        hop_count: 0,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(receipt.status, "queued_waiting");
    assert!(
        bridge.take_cmds().is_empty(),
        "deliver_bot_wake must never send SendToPane while pane is waiting"
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:reviewer".into(),
            FleetPane {
                id: 5101,
                title: "omp — Reviewer".into(),
                program: "omp".into(),
                kind: "agent".into(),
                busy: true,
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("working".into()),
                status: Some("working".into()),
                ..Default::default()
            },
        )],
    ));

    let snap2 = hub.build_bots_snapshot();
    let rev_bot2 = snap2.bots.iter().find(|b| b.slug == "reviewer").unwrap();
    assert_eq!(rev_bot2.status, BotRunStatus::Working);
    assert_eq!(rev_bot2.chats[0].status, "working");

    drop(hub);
    drop(eng);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn omp_persistent_extension_is_opt_in_only() {
    let paths = temp_paths("omp_opt_in");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "OmpDefault".into(),
        slug: Some("omp-default".into()),
        purpose: "Default omp without persistent extension".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    let default_res = rpc(
        &eng,
        "bots.prepare_open_chat",
        json!({
            "slug": "omp-default",
            "new_chat": false,
            "focus": true,
        }),
    );
    let default_op: UiCommandOp =
        serde_json::from_value(default_res["op"].clone()).expect("decode default OpenBotChat");
    match default_op {
        UiCommandOp::OpenBotChat { args, .. } => {
            assert!(
                !args.iter().any(|a| a.contains("omp-persistent")),
                "default omp chat must not attach omp-persistent extension, got {args:?}"
            );
            assert!(
                args.iter().any(|a| a.contains("omp-mail-bridge")),
                "default interactive omp chat should attach omp-mail-bridge, got {args:?}"
            );
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    rpc(
        &eng,
        "bots.update",
        json!({
            "slug": "omp-default",
            "automation_config": {
                "omp_persistent": {
                    "enabled": true
                }
            }
        }),
    );

    let enabled_res = rpc(
        &eng,
        "bots.prepare_open_chat",
        json!({
            "slug": "omp-default",
            "new_chat": true,
            "focus": true,
        }),
    );
    let enabled_op: UiCommandOp =
        serde_json::from_value(enabled_res["op"].clone()).expect("decode enabled OpenBotChat");
    match enabled_op {
        UiCommandOp::OpenBotChat { args, .. } => {
            assert!(
                args.iter().any(|a| a == "--extension"),
                "opt-in omp_persistent must attach --extension, got {args:?}"
            );
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    drop(eng);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn agy_bot_prepare_open_chat_always_skips_permissions() {
    let paths = temp_paths("agy_skip_perms");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "AgyBot".into(),
        slug: Some("agybot".into()),
        purpose: "Agy default chat".into(),
        template: Some("coder".into()),
        agent: Some("agy".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    let resp = eng.handle_rpc(RpcRequest {
        id: "open_agy".into(),
        method: "bots.prepare_open_chat".into(),
        params: json!({
            "slug": "agybot",
            "new_chat": false,
            "focus": true,
        }),
    });
    assert!(resp.ok, "{:?}", resp.error);

    let op: UiCommandOp =
        serde_json::from_value(resp.result.unwrap()["op"].clone()).expect("decode OpenBotChat op");
    match op {
        UiCommandOp::OpenBotChat {
            program,
            args,
            use_tern_native_agent,
            ..
        } => {
            assert_eq!(program, "agy");
            assert!(!use_tern_native_agent);
            assert_eq!(
                args.iter()
                    .filter(|a| a.as_str() == "--dangerously-skip-permissions")
                    .count(),
                1,
                "expected --dangerously-skip-permissions exactly once, got {args:?}"
            );
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    drop(eng);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn bot_prepare_open_chat_respects_agent_override_for_omp_and_agy() {
    let paths = temp_paths("agent_override_omp_agy");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "OmpBot".into(),
        slug: Some("ompbot".into()),
        purpose: "OMP default with model and effort".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: Some("openai/gpt-5".into()),
        effort: Some("high".into()),
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    let resp_agy = eng.handle_rpc(RpcRequest {
        id: "override_to_agy".into(),
        method: "bots.prepare_open_chat".into(),
        params: json!({
            "slug": "ompbot",
            "new_chat": true,
            "focus": true,
            "agent": "agy",
        }),
    });
    assert!(resp_agy.ok, "{:?}", resp_agy.error);
    let op_agy: UiCommandOp =
        serde_json::from_value(resp_agy.result.unwrap()["op"].clone()).expect("decode agy op");
    match op_agy {
        UiCommandOp::OpenBotChat {
            program,
            args,
            use_tern_native_agent,
            ..
        } => {
            assert_eq!(program, "agy");
            assert!(!use_tern_native_agent);
            assert!(
                args.iter().any(|a| a == "--dangerously-skip-permissions"),
                "expected --dangerously-skip-permissions in {args:?}"
            );
            assert!(
                !args.iter().any(|a| a.starts_with("--thinking")),
                "unexpected omp --thinking flag in {args:?}"
            );
            assert!(
                !args.iter().any(|a| a == "openai/gpt-5"),
                "unexpected omp model in {args:?}"
            );
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "AgyBot2".into(),
        slug: Some("agybot2".into()),
        purpose: "Agy default".into(),
        template: Some("coder".into()),
        agent: Some("agy".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    let resp_omp = eng.handle_rpc(RpcRequest {
        id: "override_to_omp".into(),
        method: "bots.prepare_open_chat".into(),
        params: json!({
            "slug": "agybot2",
            "new_chat": true,
            "focus": true,
            "agent": "omp",
        }),
    });
    assert!(resp_omp.ok, "{:?}", resp_omp.error);
    let op_omp: UiCommandOp =
        serde_json::from_value(resp_omp.result.unwrap()["op"].clone()).expect("decode omp op");
    match op_omp {
        UiCommandOp::OpenBotChat {
            program,
            args,
            use_tern_native_agent,
            ..
        } => {
            assert_eq!(program, "omp");
            assert!(use_tern_native_agent);
            assert!(
                !args.iter().any(|a| a == "--dangerously-skip-permissions"),
                "unexpected agy flag in omp args {args:?}"
            );
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    drop(eng);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn migration_v9_converts_legacy_needs_you_items_to_waiting() {
    let paths = temp_paths("migration_v9");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "MigBot".into(),
        slug: Some("migbot".into()),
        purpose: "Migration test".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();
    let added = rpc(
        &eng,
        "items.add",
        json!({
            "slug": "migbot",
            "title": "Legacy needs_you item",
            "status": "in_progress"
        }),
    );
    let item_id = added["item"]["id"].as_i64().unwrap();
    drop(eng);

    {
        let conn = rusqlite::Connection::open(paths.db_path()).unwrap();
        conn.execute(
            "UPDATE work_items SET status = 'needs_you', waiting_since = NULL WHERE id = ?1",
            [item_id],
        )
        .unwrap();
        conn.execute("DELETE FROM schema_migrations WHERE version >= 9", [])
            .unwrap();
    }

    let eng2 = LocalEngine::open(paths.clone()).unwrap();
    let items = eng2.db.list_items(None, true).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, item_id);
    assert_eq!(items[0].status, WorkItemStatus::Waiting);
    drop(eng2);

    let conn = rusqlite::Connection::open(paths.db_path()).unwrap();
    let waiting_since: Option<i64> = conn
        .query_row(
            "SELECT waiting_since FROM work_items WHERE id = ?1",
            [item_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        waiting_since.is_some(),
        "migration v9 must backfill waiting_since"
    );
    drop(conn);
    let _ = std::fs::remove_dir_all(&paths.root);
}
