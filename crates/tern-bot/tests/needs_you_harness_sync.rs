use std::sync::{Arc, Mutex};

use serde_json::json;
use tern_bot::engine::LocalEngine;
use tern_bot::hub::Hub;
use tern_bot::paths::Paths;
use tern_bot_proto::{
    BotRole, BotRunStatus, BridgeToHub, CreateBotInput, FleetHost, FleetPane, FleetSession,
    FleetSnapshot, FleetTab, HubToBridge, RpcRequest, UiCommandAck, UiCommandOp,
};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_ny_sync_{tag}_{}_{}",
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
fn fleet_waiting_panes_sync_to_live_needs_you_and_clear_when_resumed() {
    let paths = temp_paths("fleet_live_ny");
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
            agent: Some("agy".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let rev_chat = rev.home_chat_id.unwrap();
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({ "chat_id": rev_chat, "pane_id": 5101, "session_name": "bot:reviewer" }),
    );

    let orch = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "Orch".into(),
            slug: Some("orch".into()),
            purpose: "Orchestrate".into(),
            template: Some("orchestrator".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::Orchestrator),
            default_cwd: None,
        })
        .unwrap();
    let orch_chat = orch.home_chat_id.unwrap();
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({ "chat_id": orch_chat, "pane_id": 5102, "session_name": "bot:orch" }),
    );

    let work_dir = paths.root.join("repo");
    std::fs::create_dir_all(&work_dir).unwrap();
    let run_res = rpc(
        &eng,
        "runs.create",
        json!({
            "slug": "orch",
            "objective": "Worker waiting test",
            "cwd": work_dir.to_string_lossy(),
        }),
    );
    let run_id = run_res["run"]["id"].as_str().unwrap().to_string();
    let prep = rpc(
        &eng,
        "workers.prepare_start",
        json!({
            "run_id": run_id,
            "title": "Codex worker task",
            "spec": "Run tests",
            "agent": "codex",
            "worktree": "keep",
        }),
    );
    let disp_id = prep["dispatch"]["id"].as_str().unwrap().to_string();
    eng.db
        .bind_dispatch_pane(&disp_id, Some(&format!("orch:{run_id}")), Some(5103), None)
        .unwrap();

    // Waiting fleet snapshot: agy question chat + omp plan chat + codex permission worker.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![
            (
                "bot:reviewer".into(),
                FleetPane {
                    id: 5101,
                    title: "agy — Reviewer".into(),
                    program: "agy".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some("waiting_input".into()),
                    status: Some("waiting".into()),
                    waiting_kind: Some("question".into()),
                    waiting_prompt: Some("Pick DB?".into()),
                    waiting_options: vec!["SQLite".into(), "Postgres".into()],
                    ..Default::default()
                },
            ),
            (
                "bot:orch".into(),
                FleetPane {
                    id: 5102,
                    title: "omp — Orch".into(),
                    program: "omp".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("idle".into()),
                    plan_pending: true,
                    status: Some("waiting".into()),
                    waiting_kind: Some("plan".into()),
                    waiting_prompt: Some("Approve 3-step rollout?".into()),
                    ..Default::default()
                },
            ),
            (
                format!("orch:{run_id}"),
                FleetPane {
                    id: 5103,
                    title: "codex worker".into(),
                    program: "codex".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("codex".into()),
                    agent_state: Some("waiting_input".into()),
                    status: Some("waiting".into()),
                    waiting_kind: Some("permission".into()),
                    waiting_prompt: Some("Allow cargo test?".into()),
                    ..Default::default()
                },
            ),
        ],
    ));

    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.live_needs_you.len(), 3);
    assert_eq!(snap.needs_you_total, 3);
    assert!(
        eng.db.list_items(None, true).unwrap().is_empty(),
        "live harness waiting must NOT create synthetic work_items rows"
    );

    let rev_bot = snap.bots.iter().find(|b| b.slug == "reviewer").unwrap();
    assert_eq!(rev_bot.status, BotRunStatus::NeedsYou);
    assert_eq!(rev_bot.needs_you_count, 1);
    assert_eq!(rev_bot.chats[0].status, "waiting");

    let orch_bot = snap.bots.iter().find(|b| b.slug == "orch").unwrap();
    assert_eq!(orch_bot.status, BotRunStatus::NeedsYou);
    assert_eq!(orch_bot.needs_you_count, 2);
    assert_eq!(orch_bot.chats[0].status, "waiting");
    assert_eq!(orch_bot.workers[0].status, "waiting_input");

    let agy_live = snap
        .live_needs_you
        .iter()
        .find(|l| l.pane_id == 5101)
        .unwrap();
    assert_eq!(agy_live.waiting_kind, "question");
    assert_eq!(agy_live.prompt.as_deref(), Some("Pick DB?"));
    assert_eq!(agy_live.options, vec!["SQLite", "Postgres"]);

    // Direct inline reply from Needs You UI reaches SendToPane via BridgeToHub::BotReplyPane.
    bridge.take_cmds();
    hub.handle_bridge_msg(BridgeToHub::BotReplyPane {
        host: "TT-PC-2".into(),
        pane_id: 5102,
        text: "Proceed with the plan.".into(),
        use_agent_ask: true,
    });
    let reply_cmds = bridge.take_cmds();
    assert_eq!(reply_cmds.len(), 1);
    assert!(matches!(
        &reply_cmds[0],
        UiCommandOp::SendToPane {
            pane_id: 5102,
            text,
            use_agent_ask: true
        } if text == "Proceed with the plan."
    ));

    // All 3 panes resume working -> live_needs_you clears and statuses return to Working/running.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![
            (
                "bot:reviewer".into(),
                FleetPane {
                    id: 5101,
                    title: "agy — Reviewer".into(),
                    program: "agy".into(),
                    kind: "agent".into(),
                    busy: true,
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some("working".into()),
                    status: Some("working".into()),
                    ..Default::default()
                },
            ),
            (
                "bot:orch".into(),
                FleetPane {
                    id: 5102,
                    title: "omp — Orch".into(),
                    program: "omp".into(),
                    kind: "agent".into(),
                    busy: true,
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("working".into()),
                    plan_pending: false,
                    status: Some("working".into()),
                    ..Default::default()
                },
            ),
            (
                format!("orch:{run_id}"),
                FleetPane {
                    id: 5103,
                    title: "codex worker".into(),
                    program: "codex".into(),
                    kind: "agent".into(),
                    busy: true,
                    is_agent: true,
                    agent_kind: Some("codex".into()),
                    agent_state: Some("working".into()),
                    status: Some("working".into()),
                    ..Default::default()
                },
            ),
        ],
    ));

    let snap2 = hub.build_bots_snapshot();
    assert!(snap2.live_needs_you.is_empty());
    assert_eq!(snap2.needs_you_total, 0);
    let rev_bot2 = snap2.bots.iter().find(|b| b.slug == "reviewer").unwrap();
    let orch_bot2 = snap2.bots.iter().find(|b| b.slug == "orch").unwrap();
    assert_eq!(rev_bot2.status, BotRunStatus::Working);
    assert_eq!(rev_bot2.needs_you_count, 0);
    assert_eq!(rev_bot2.chats[0].status, "working");
    assert_eq!(orch_bot2.status, BotRunStatus::Working);
    assert_eq!(orch_bot2.needs_you_count, 0);
    assert_eq!(orch_bot2.chats[0].status, "working");
    assert_eq!(orch_bot2.workers[0].status, "running");
}

#[test]
fn agy_bot_prepare_open_chat_always_skips_permissions() {
    let paths = temp_paths("agy_skip_perms");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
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
}

#[test]
fn bot_prepare_open_chat_respects_agent_override_for_omp_and_agy() {
    let paths = temp_paths("agent_override_omp_agy");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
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
}

#[test]
fn unbound_waiting_pane_in_bot_session_syncs_to_live_needs_you_and_clears() {
    let paths = temp_paths("unbound_waiting_pane");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "FilmBot".into(),
        slug: Some("learn-hoc-lam-phim".into()),
        purpose: "Film helper".into(),
        template: Some("coder".into()),
        agent: Some("agy".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
    })
    .unwrap();

    // Pane 7101 is NOT bound in bot_chats, only lives inside session `bot:learn-hoc-lam-phim`.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:learn-hoc-lam-phim".into(),
            FleetPane {
                id: 7101,
                title: "Nghiên Cứu Phong Cách Video".into(),
                program: "agy".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("waiting_input".into()),
                plan_pending: true,
                status: Some("waiting".into()),
                waiting_kind: Some("plan".into()),
                waiting_prompt: Some("Create parallel style v2?".into()),
                ..Default::default()
            },
        )],
    ));

    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.needs_you_total, 1);
    assert_eq!(snap.live_needs_you.len(), 1);
    assert_eq!(snap.live_needs_you[0].pane_id, 7101);
    assert_eq!(snap.live_needs_you[0].bot_ref, "TT-PC-2/learn-hoc-lam-phim");
    assert_eq!(snap.live_needs_you[0].waiting_kind, "plan");
    let bot = snap
        .bots
        .iter()
        .find(|b| b.slug == "learn-hoc-lam-phim")
        .unwrap();
    assert_eq!(bot.status, BotRunStatus::NeedsYou);
    assert_eq!(bot.needs_you_count, 1);

    // Resuming working clears live_needs_you.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:learn-hoc-lam-phim".into(),
            FleetPane {
                id: 7101,
                title: "Nghiên Cứu Phong Cách Video".into(),
                program: "agy".into(),
                kind: "agent".into(),
                busy: true,
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("working".into()),
                status: Some("working".into()),
                ..Default::default()
            },
        )],
    ));
    let snap2 = hub.build_bots_snapshot();
    assert_eq!(snap2.needs_you_total, 0);
    assert!(snap2.live_needs_you.is_empty());
    let bot2 = snap2
        .bots
        .iter()
        .find(|b| b.slug == "learn-hoc-lam-phim")
        .unwrap();
    assert_eq!(bot2.status, BotRunStatus::Working);
    assert_eq!(bot2.needs_you_count, 0);
}

#[test]
fn shell_only_bot_session_is_not_treated_as_running_agent_session() {
    let paths = temp_paths("shell_only_session");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 7499);

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "ShellBot".into(),
        slug: Some("shellbot".into()),
        purpose: "Shell check".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
    })
    .unwrap();

    let added = rpc(&eng, "items.add", json!({ "slug": "shellbot", "title": "Shell only" }));
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Start agent?" }),
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:shellbot".into(),
            FleetPane {
                id: 7401,
                title: "pwsh".into(),
                program: "pwsh.exe".into(),
                kind: "terminal".into(),
                is_agent: false,
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();

    hub.handle_bridge_msg(BridgeToHub::BotAnswerItem {
        bot_ref: "TT-PC-2/shellbot".into(),
        item_id,
        comment_id: None,
        answer_text: "Yes start".into(),
    });

    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(
        matches!(
            &cmds[0],
            UiCommandOp::OpenBotChat {
                bot_slug,
                existing_pane_id: None,
                focus: false,
                initial_prompt: Some(p),
                ..
            } if bot_slug == "shellbot" && p.contains("Answer: Yes start")
        ),
        "shell-only bot session must open a new agent chat instead of sending text to shell: {cmds:?}"
    );
}

#[test]
fn db_needs_you_work_items_do_not_pollute_passive_bot_attention_or_status() {
    let paths = temp_paths("passive_only_no_db_ny");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "PassiveBot".into(),
            slug: Some("passivebot".into()),
            purpose: "Passive attention only".into(),
            template: Some("coder".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let chat_id = bot.home_chat_id.unwrap();
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({ "chat_id": chat_id, "pane_id": 8101, "session_name": "bot:passivebot" }),
    );

    // Create a legacy DB work item marked needs_you with an ask.
    let added = rpc(
        &eng,
        "items.add",
        json!({ "slug": "passivebot", "title": "Legacy ask item" }),
    );
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Should not alert?" }),
    );

    let snap_idle = hub.build_bots_snapshot();
    assert_eq!(snap_idle.needs_you_total, 0);
    assert!(snap_idle.live_needs_you.is_empty());
    let b_idle = snap_idle.bots.iter().find(|b| b.slug == "passivebot").unwrap();
    assert_eq!(b_idle.needs_you_count, 0);
    assert_eq!(b_idle.status, BotRunStatus::Idle);
    assert_eq!(b_idle.open_items_count, 1);

    let status_idle = daemon_rpc(&hub, "hub.status", json!({}));
    assert_eq!(status_idle["needs_you"].as_u64(), Some(0));

    // Only a live waiting pane raises NeedsYou across snapshot and hub.status.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:passivebot".into(),
            FleetPane {
                id: 8101,
                title: "omp — PassiveBot".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("waiting_input".into()),
                status: Some("waiting".into()),
                waiting_kind: Some("question".into()),
                waiting_prompt: Some("Real live question?".into()),
                ..Default::default()
            },
        )],
    ));

    let snap_wait = hub.build_bots_snapshot();
    assert_eq!(snap_wait.needs_you_total, 1);
    assert_eq!(snap_wait.live_needs_you.len(), 1);
    let b_wait = snap_wait.bots.iter().find(|b| b.slug == "passivebot").unwrap();
    assert_eq!(b_wait.needs_you_count, 1);
    assert_eq!(b_wait.status, BotRunStatus::NeedsYou);

    let status_wait = daemon_rpc(&hub, "hub.status", json!({}));
    assert_eq!(status_wait["needs_you"].as_u64(), Some(1));
}
