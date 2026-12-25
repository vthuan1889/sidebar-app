use std::sync::{Arc, Mutex};

use serde_json::json;
use tern_bot::engine::LocalEngine;
use tern_bot::hub::Hub;
use tern_bot::paths::Paths;
use tern_bot_proto::{
    BotRole, BotRunStatus, BridgeToHub, CreateBotInput, FleetHost, FleetPane, FleetSession,
    FleetSnapshot, FleetTab, HostTransportKind, HubToBridge, RpcRequest, UiCommandAck,
    UiCommandOp,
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

struct EngineTransport(Arc<LocalEngine>);

impl tern_bot::transport::HostTransport for EngineTransport {
    fn transport_kind(&self) -> HostTransportKind {
        HostTransportKind::Ssh
    }

    fn is_online(&self) -> bool {
        true
    }

    fn call(
        &self,
        method: &str,
        params: serde_json::Value,
        _timeout: std::time::Duration,
    ) -> Result<serde_json::Value, String> {
        let resp = self.0.handle_rpc(RpcRequest {
            id: uuid::Uuid::new_v4().to_string(),
            method: method.into(),
            params,
        });
        if resp.ok {
            Ok(resp.result.unwrap_or(serde_json::Value::Null))
        } else {
            let err = resp.error.unwrap();
            Err(format!("{}: {}", err.code, err.message))
        }
    }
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
fn answering_needs_you_pushes_to_open_origin_chat_pane_and_records_mail() {
    let paths = temp_paths("open_origin_pane");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 4999);

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "Orch".into(),
            slug: Some("orch".into()),
            purpose: "Coordinate".into(),
            template: Some("orchestrator".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::Orchestrator),
            default_cwd: None,
        })
        .unwrap();
    let home_chat_id = bot.home_chat_id.expect("home chat exists");

    // Create a secondary task chat and bind it to pane 4201.
    let prep = rpc(
        &eng,
        "bots.prepare_open_chat",
        json!({
            "slug": "orch",
            "new_chat": true,
            "title": "Deploy Task Thread",
            "focus": false,
        }),
    );
    let task_chat_id = prep["chat"]["id"].as_str().unwrap().to_string();
    assert_ne!(task_chat_id, home_chat_id);

    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({
            "chat_id": task_chat_id,
            "pane_id": 4201,
            "session_name": "bot:orch",
        }),
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:orch".into(),
            FleetPane {
                id: 4201,
                title: "Deploy Task Thread".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();

    // items.add with pane_id (no explicit origin_chat_id) resolves task_chat_id via get_chat_by_pane.
    let added = rpc(
        &eng,
        "items.add",
        json!({
            "slug": "orch",
            "title": "Deploy API",
            "pane_id": 4201,
        }),
    );
    let item_id = added["item"]["id"].as_i64().unwrap();
    assert_eq!(
        added["item"]["origin_chat_id"].as_str(),
        Some(task_chat_id.as_str())
    );

    rpc(
        &eng,
        "items.set",
        json!({
            "id": item_id,
            "status": "needs_you",
            "ask": "Deploy now?",
        }),
    );

    hub.handle_bridge_msg(BridgeToHub::BotAnswerItem {
        bot_ref: "TT-PC-2/orch".into(),
        item_id,
        comment_id: None,
        answer_text: "Yes".into(),
    });

    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        UiCommandOp::SendToPane {
            pane_id,
            text,
            use_agent_ask,
        } => {
            assert_eq!(*pane_id, 4201);
            assert!(*use_agent_ask);
            assert!(text.contains(&format!("Work Item #{item_id}")), "{text}");
            assert!(text.contains("Answer: Yes"), "{text}");
        }
        other => panic!("expected SendToPane, got {other:?}"),
    }

    let inbox = rpc(
        &eng,
        "mail.check",
        json!({ "to": "bot:TT-PC-2/orch", "types": ["item_answer"], "ack": false }),
    );
    let msgs = inbox["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0]["body"].as_str().unwrap().contains("Answer: Yes"));
    assert_eq!(msgs[0]["item_id"].as_i64(), Some(item_id));
    let conn = rusqlite::Connection::open(paths.db_path()).unwrap();
    let stored_chat: Option<String> = conn
        .query_row(
            "SELECT to_chat_id FROM mail_messages WHERE id = ?1",
            [msgs[0]["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_chat.as_deref(), Some(task_chat_id.as_str()));

    // Answering via daemon hub.route ("items.answer") also pushes to the open origin pane.
    let added2 = rpc(
        &eng,
        "items.add",
        json!({
            "slug": "orch",
            "title": "Post-deploy smoke",
            "origin_chat_id": task_chat_id,
        }),
    );
    let item2_id = added2["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({
            "id": item2_id,
            "status": "needs_you",
            "ask": "Run smoke?",
        }),
    );
    daemon_rpc(
        &hub,
        "hub.route",
        json!({
            "host": "local",
            "method": "items.answer",
            "params": { "id": item2_id, "text": "Run it", "actor": "owner" },
        }),
    );
    let cmds2 = bridge.take_cmds();
    assert_eq!(cmds2.len(), 1);
    assert!(matches!(
        &cmds2[0],
        UiCommandOp::SendToPane { pane_id: 4201, text, use_agent_ask: true }
            if text.contains("Answer: Run it")
    ));
}

#[test]
fn answering_needs_you_reopens_closed_pane_without_focus() {
    let paths = temp_paths("reopen_closed_pane");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 4399);

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "ClaudeBot".into(),
            slug: Some("claudebot".into()),
            purpose: "Build".into(),
            template: Some("coder".into()),
            agent: Some("claude".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let home_chat_id = bot.home_chat_id.expect("home chat exists");

    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({
            "chat_id": home_chat_id,
            "pane_id": 4301,
            "session_name": "bot:claudebot",
        }),
    );

    let added = rpc(
        &eng,
        "items.add",
        json!({
            "slug": "claudebot",
            "title": "Run DB migration",
        }),
    );
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({
            "id": item_id,
            "status": "needs_you",
            "ask": "Approve migration?",
        }),
    );

    // Close the pane and sync an empty fleet snapshot.
    hub.handle_bridge_msg(BridgeToHub::TernEvent {
        event: "pane_closed".into(),
        pane_id: Some(4301),
        status: None,
        state: None,
        result: None,
    });
    hub.apply_fleet_snapshot(fleet_with_panes("TT-PC-2", vec![]));
    bridge.take_cmds();

    let closed_chat = eng.db.get_chat(&home_chat_id).unwrap().unwrap();
    assert_eq!(closed_chat.tern_pane_id, None);
    assert_eq!(closed_chat.status, "open");

    hub.handle_bridge_msg(BridgeToHub::BotAnswerItem {
        bot_ref: "TT-PC-2/claudebot".into(),
        item_id,
        comment_id: None,
        answer_text: "Approve migration".into(),
    });

    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        UiCommandOp::OpenBotChat {
            bot_slug,
            existing_pane_id,
            focus,
            initial_prompt,
            ..
        } => {
            assert_eq!(bot_slug, "claudebot");
            assert_eq!(*existing_pane_id, None);
            assert!(!*focus, "reopened chat must stay unfocused in background");
            let prompt = initial_prompt
                .as_deref()
                .expect("reopened chat must carry initial_prompt with the answer");
            assert!(prompt.contains("Answer: Approve migration"), "{prompt}");
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    let rebound_chat = eng.db.get_chat(&home_chat_id).unwrap().unwrap();
    assert_eq!(rebound_chat.tern_pane_id, Some(4399));
}

#[test]
fn escalated_worker_mail_ask_targets_correct_bot_and_unblocks_on_answer() {
    let paths = temp_paths("worker_escalate");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 5999);

    // Create unrelated bot first so list_bot_records().next() would hit `alpha` if buggy.
    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "Alpha".into(),
        slug: Some("alpha".into()),
        purpose: "First bot".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
    })
    .unwrap();

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "Orch".into(),
        slug: Some("orch".into()),
        purpose: "Orchestrator".into(),
        template: Some("orchestrator".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::Orchestrator),
        default_cwd: None,
    })
    .unwrap();

    let work_dir = paths.root.join("repo");
    std::fs::create_dir_all(&work_dir).unwrap();
    let run_res = rpc(
        &eng,
        "runs.create",
        json!({
            "slug": "orch",
            "objective": "Worker ask escalation test",
            "cwd": work_dir.to_string_lossy(),
        }),
    );
    let run_id = run_res["run"]["id"].as_str().unwrap().to_string();

    let prep = rpc(
        &eng,
        "workers.prepare_start",
        json!({
            "run_id": run_id,
            "title": "Serializer choice",
            "spec": "Implement serializer",
            "worktree": "keep",
        }),
    );
    let disp_id = prep["dispatch"]["id"].as_str().unwrap().to_string();
    eng.db
        .bind_dispatch_pane(&disp_id, Some(&format!("orch:{run_id}")), Some(5301), None)
        .unwrap();

    // workers.resolve_pane locates active dispatch via TERN_PANE fallback.
    let resolved = rpc(&eng, "workers.resolve_pane", json!({ "pane_id": 5301 }));
    assert_eq!(resolved["dispatch"]["id"].as_str(), Some(disp_id.as_str()));

    let sent = rpc(
        &eng,
        "mail.send",
        json!({
            "from": format!("dispatch:{disp_id}"),
            "to": "bot:TT-PC-2/orch",
            "dispatch_id": disp_id,
            "msg_type": "question",
            "subject": "Question",
            "body": "Which serializer?",
            "options": ["Option A", "Option B"],
            "escalate_item": true,
        }),
    );
    let mail_id = sent["mail"]["id"].as_str().unwrap().to_string();
    let esc_item_id = sent["mail"]["item_id"]
        .as_i64()
        .expect("mail.item_id populated from escalate_item");

    // Item must target `orch` (not `alpha`), link both dispatch & mail, and set worker waiting_reply.
    let alpha_items = eng.db.list_items(Some("alpha"), true).unwrap();
    assert!(alpha_items.is_empty(), "unrelated bot alpha must not receive escalated item");
    let detail = eng.db.get_item_detail(esc_item_id).unwrap().unwrap();
    assert!(detail.item.bot_ref.ends_with("/orch"));
    assert_eq!(detail.item.status, tern_bot_proto::WorkItemStatus::NeedsYou);
    assert!(detail
        .item
        .links
        .iter()
        .any(|l| l.kind == "dispatch" && l.ref_value == disp_id));
    assert!(detail
        .item
        .links
        .iter()
        .any(|l| l.kind == "mail" && l.ref_value == mail_id));
    assert_eq!(
        eng.db.get_dispatch(&disp_id).unwrap().unwrap().status,
        "waiting_reply"
    );

    bridge.take_cmds();

    // Owner answers the Needs You item -> worker mail receives reply & dispatch unblocks.
    hub.handle_bridge_msg(BridgeToHub::BotAnswerItem {
        bot_ref: "TT-PC-2/orch".into(),
        item_id: esc_item_id,
        comment_id: None,
        answer_text: "Option A".into(),
    });

    let found_reply = rpc(&eng, "mail.find_reply", json!({ "id": mail_id }));
    assert_eq!(
        found_reply["reply"]["body"].as_str(),
        Some("Option A")
    );
    assert_eq!(
        eng.db.get_dispatch(&disp_id).unwrap().unwrap().status,
        "running"
    );
    assert!(
        bridge.take_cmds().is_empty(),
        "direct worker mail unblock must not redundantly nudge orchestrator pane"
    );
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
fn answering_needs_you_reuses_running_bot_session_when_origin_pane_closed() {
    let paths = temp_paths("reuse_running_bot_session");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 7999);

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "SyncBot".into(),
        slug: Some("syncbot".into()),
        purpose: "Sync test".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
    })
    .unwrap();

    let added = rpc(&eng, "items.add", json!({ "slug": "syncbot", "title": "Need decision" }));
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Ship v2?" }),
    );

    // Home chat has tern_pane_id = None, but an unbound agent pane 7201 is live inside `bot:syncbot`.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:syncbot".into(),
            FleetPane {
                id: 7201,
                title: "Live Agent Tab".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();

    hub.handle_bridge_msg(BridgeToHub::BotAnswerItem {
        bot_ref: "TT-PC-2/syncbot".into(),
        item_id,
        comment_id: None,
        answer_text: "Ship it".into(),
    });

    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(
        matches!(
            &cmds[0],
            UiCommandOp::SendToPane { pane_id: 7201, text, use_agent_ask: true }
                if text.contains("Answer: Ship it")
        ),
        "expected SendToPane to live unbound bot pane 7201, got {cmds:?}"
    );
}

#[test]
fn creating_needs_you_on_closed_session_never_opens_session_until_answered() {
    let paths = temp_paths("no_open_until_answered");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 7399);

    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "DormantBot".into(),
        slug: Some("dormantbot".into()),
        purpose: "Wait offline".into(),
        template: Some("coder".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
    })
    .unwrap();

    hub.apply_fleet_snapshot(fleet_with_panes("TT-PC-2", vec![]));
    let added = rpc(&eng, "items.add", json!({ "slug": "dormantbot", "title": "Offline ask" }));
    let item_id = added["item"]["id"].as_i64().unwrap();
    daemon_rpc(
        &hub,
        "hub.route",
        json!({
            "host": "local",
            "method": "items.set",
            "params": { "id": item_id, "status": "needs_you", "ask": "Run later?" },
        }),
    );

    assert!(
        bridge.take_cmds().is_empty(),
        "creating/setting needs_you on a closed session must never emit UiCommand"
    );

    hub.handle_bridge_msg(BridgeToHub::BotAnswerItem {
        bot_ref: "TT-PC-2/dormantbot".into(),
        item_id,
        comment_id: None,
        answer_text: "Run now".into(),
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
            } if bot_slug == "dormantbot" && p.contains("Answer: Run now")
        ),
        "expected background OpenBotChat with answer, got {cmds:?}"
    );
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
fn creating_needs_you_while_pane_working_does_not_auto_clear_same_turn() {
    let paths = temp_paths("ny_same_turn_working");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.set_direct_reply_min_age_ms(0);
    let _bridge = spawn_mock_bridge(&hub, 8199);

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "TurnBot".into(),
            slug: Some("turnbot".into()),
            purpose: "Same-turn check".into(),
            template: Some("coder".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let home_chat_id = bot.home_chat_id.expect("home chat exists");
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({
            "chat_id": home_chat_id,
            "pane_id": 8101,
            "session_name": "bot:turnbot",
        }),
    );

    // Seed pane as already working before bot raises needs_you.
    let working_fleet = || {
        fleet_with_panes(
            "TT-PC-2",
            vec![(
                "bot:turnbot".into(),
                FleetPane {
                    id: 8101,
                    title: "Turn".into(),
                    program: "omp".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("working".into()),
                    status: Some("working".into()),
                    busy: true,
                    ..Default::default()
                },
            )],
        )
    };
    hub.apply_fleet_snapshot(working_fleet());

    let added = rpc(&eng, "items.add", json!({ "slug": "turnbot", "title": "Milestone check" }));
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Approve?", "origin_chat_id": home_chat_id }),
    );

    // Repeated working snapshots in the same turn must keep needs_you intact and status Working.
    hub.apply_fleet_snapshot(working_fleet());
    let detail = eng.db.get_item_detail(item_id).unwrap().unwrap();
    assert_eq!(detail.item.status, tern_bot_proto::WorkItemStatus::NeedsYou);
    let snap_working = hub.build_bots_snapshot();
    let b_working = snap_working.bots.iter().find(|b| b.slug == "turnbot").unwrap();
    assert_eq!(b_working.status, tern_bot_proto::BotRunStatus::Working);

    // Once the pane settles to idle/unread, bot status flips to NeedsYou.
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:turnbot".into(),
            FleetPane {
                id: 8101,
                title: "Turn".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                status: Some("unread".into()),
                ..Default::default()
            },
        )],
    ));
    let snap_idle = hub.build_bots_snapshot();
    let b_idle = snap_idle.bots.iter().find(|b| b.slug == "turnbot").unwrap();
    assert_eq!(b_idle.status, tern_bot_proto::BotRunStatus::NeedsYou);
}

#[test]
fn direct_terminal_reply_rising_edge_clears_needs_you_without_nudge() {
    let paths = temp_paths("ny_direct_reply_edge");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.set_direct_reply_min_age_ms(0);
    let bridge = spawn_mock_bridge(&hub, 8299);

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "DirectBot".into(),
            slug: Some("directbot".into()),
            purpose: "Direct reply".into(),
            template: Some("coder".into()),
            agent: Some("agy".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let home_chat_id = bot.home_chat_id.expect("home chat exists");
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({
            "chat_id": home_chat_id,
            "pane_id": 8201,
            "session_name": "bot:directbot",
        }),
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:directbot".into(),
            FleetPane {
                id: 8201,
                title: "Ask".into(),
                program: "agy".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("idle".into()),
                status: Some("unread".into()),
                ..Default::default()
            },
        )],
    ));
    let added = rpc(&eng, "items.add", json!({ "slug": "directbot", "title": "Fix umbrella" }));
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Ship?", "origin_chat_id": home_chat_id }),
    );
    bridge.take_cmds();

    // Owner types directly in terminal -> Tern emits agent_state=working rising edge.
    hub.handle_bridge_msg(BridgeToHub::TernEvent {
        event: "agent_state".into(),
        pane_id: Some(8201),
        status: None,
        state: Some("working".into()),
        result: None,
    });

    let detail = eng.db.get_item_detail(item_id).unwrap().unwrap();
    assert_eq!(detail.item.status, tern_bot_proto::WorkItemStatus::InProgress);
    assert!(detail.item.pending_ask.is_none());
    assert!(
        detail
            .comments
            .iter()
            .any(|c| c.body.contains("Owner replied directly in running session (pane #8201)"))
    );
    assert!(
        bridge.take_cmds().is_empty(),
        "direct session reply must not push duplicate SendToPane/OpenBotChat commands"
    );
}

#[test]
fn remote_direct_terminal_reply_clears_needs_you_without_nudge() {
    let local_paths = temp_paths("ny_remote_direct_local");
    let remote_paths = temp_paths("ny_remote_direct_remote");
    let remote_eng = Arc::new(LocalEngine::open(remote_paths).unwrap());
    remote_eng.set_local_host_name("TTKK1");
    let _remote_hub = Arc::new(Hub::new(Arc::clone(&remote_eng)));

    let bot = remote_eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "RemoteBot".into(),
            slug: Some("remotebot".into()),
            purpose: "Remote direct reply".into(),
            template: Some("coder".into()),
            agent: Some("agy".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let home_chat_id = bot.home_chat_id.expect("home chat exists");
    // The Tern session was recreated, so the chat still points at the old pane id.
    rpc(
        &remote_eng,
        "bots.bind_chat_pane",
        json!({
            "chat_id": home_chat_id,
            "pane_id": 8599,
            "session_name": "bot:remotebot",
        }),
    );
    let added = rpc(
        &remote_eng,
        "items.add",
        json!({ "slug": "remotebot", "title": "Remote ask" }),
    );
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &remote_eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Ship?", "origin_chat_id": home_chat_id }),
    );

    let local_eng = Arc::new(LocalEngine::open(local_paths).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&local_eng)));
    hub.set_direct_reply_min_age_ms(0);
    hub.register_transport("TTKK1", Arc::new(EngineTransport(Arc::clone(&remote_eng))));
    local_eng
        .db
        .set_remote_host_enabled("TTKK1", true)
        .unwrap();

    let remote_fleet = |working: bool| FleetSnapshot {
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
                name: "TTKK1".into(),
                kind: "remote".into(),
                address: Some("ops@ttkk1".into()),
                state: "connected".into(),
                current: false,
                rtt_ms: Some(10.0),
            },
        ],
        sessions: vec![FleetSession {
            id: 700,
            name: "bot:remotebot".into(),
            host_id: 2,
            host_name: "TTKK1".into(),
            host_kind: "remote".into(),
            host_state: "connected".into(),
            current: false,
            busy: working,
            tabs: vec![FleetTab {
                id: 7000,
                pos: 1,
                title: "Remote".into(),
                name: None,
                cwd: None,
                active: false,
                busy: working,
                panes: vec![FleetPane {
                    id: 8501,
                    title: "Ask".into(),
                    program: "agy".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some(if working { "working" } else { "idle" }.into()),
                    status: Some(if working { "working" } else { "read" }.into()),
                    busy: working,
                    ..Default::default()
                }],
            }],
        }],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    };

    hub.apply_fleet_snapshot(remote_fleet(false));
    hub.apply_fleet_snapshot(remote_fleet(true));

    let detail = remote_eng.db.get_item_detail(item_id).unwrap().unwrap();
    assert_eq!(
        detail.item.status,
        tern_bot_proto::WorkItemStatus::InProgress
    );
    assert!(detail.item.pending_ask.is_none());
    assert!(
        detail
            .comments
            .iter()
            .any(|c| c.body.contains("Owner replied directly in running session (pane #8501)")),
        "direct remote reply records the owner comment: {:?}",
        detail.comments
    );
}

#[test]
fn automated_hub_turn_does_not_clear_needs_you() {
    let paths = temp_paths("ny_auto_turn_suppressed");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.set_direct_reply_min_age_ms(0);
    let _bridge = spawn_mock_bridge(&hub, 8399);

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "AutoBot".into(),
            slug: Some("autobot".into()),
            purpose: "Auto turn".into(),
            template: Some("coder".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let home_chat_id = bot.home_chat_id.expect("home chat exists");
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({
            "chat_id": home_chat_id,
            "pane_id": 8301,
            "session_name": "bot:autobot",
        }),
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:autobot".into(),
            FleetPane {
                id: 8301,
                title: "Ask".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                status: Some("read".into()),
                ..Default::default()
            },
        )],
    ));
    let added = rpc(&eng, "items.add", json!({ "slug": "autobot", "title": "Need owner" }));
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Deploy?", "origin_chat_id": home_chat_id }),
    );

    hub.suppress_direct_reply_sync(8301, 15_000);
    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![(
            "bot:autobot".into(),
            FleetPane {
                id: 8301,
                title: "Ask".into(),
                program: "omp".into(),
                kind: "agent".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("working".into()),
                status: Some("working".into()),
                busy: true,
                ..Default::default()
            },
        )],
    ));

    let detail = eng.db.get_item_detail(item_id).unwrap().unwrap();
    assert_eq!(detail.item.status, tern_bot_proto::WorkItemStatus::NeedsYou);
    assert!(detail.item.pending_ask.is_some());
}

#[test]
fn working_different_live_chat_pane_does_not_clear_other_chats_needs_you() {
    let paths = temp_paths("ny_other_chat_pane");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.set_direct_reply_min_age_ms(0);
    let _bridge = spawn_mock_bridge(&hub, 8499);

    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "MultiBot".into(),
            slug: Some("multibot".into()),
            purpose: "Multi chat".into(),
            template: Some("coder".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let chat_a = bot.home_chat_id.expect("home chat exists");
    let chat_b_val = rpc(
        &eng,
        "bots.prepare_open_chat",
        json!({ "slug": "multibot", "new_chat": true, "focus": false }),
    );
    let chat_b = chat_b_val["chat"]["id"].as_str().unwrap().to_string();

    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({ "chat_id": chat_a, "pane_id": 8401, "session_name": "bot:multibot" }),
    );
    rpc(
        &eng,
        "bots.bind_chat_pane",
        json!({ "chat_id": chat_b, "pane_id": 8402, "session_name": "bot:multibot" }),
    );

    hub.apply_fleet_snapshot(fleet_with_panes(
        "TT-PC-2",
        vec![
            (
                "bot:multibot".into(),
                FleetPane {
                    id: 8401,
                    title: "Chat A".into(),
                    program: "omp".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("idle".into()),
                    status: Some("read".into()),
                    ..Default::default()
                },
            ),
            (
                "bot:multibot".into(),
                FleetPane {
                    id: 8402,
                    title: "Chat B".into(),
                    program: "omp".into(),
                    kind: "agent".into(),
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("idle".into()),
                    status: Some("read".into()),
                    ..Default::default()
                },
            ),
        ],
    ));

    let added = rpc(
        &eng,
        "items.add",
        json!({ "slug": "multibot", "title": "Chat A ask", "origin_chat_id": chat_a }),
    );
    let item_id = added["item"]["id"].as_i64().unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": item_id, "status": "needs_you", "ask": "Keep A?", "origin_chat_id": chat_a }),
    );

    // Chat B starts working; Chat A stays idle -> item belonging to Chat A must remain needs_you.
    hub.handle_bridge_msg(BridgeToHub::TernEvent {
        event: "agent_state".into(),
        pane_id: Some(8402),
        status: None,
        state: Some("working".into()),
        result: None,
    });

    let detail = eng.db.get_item_detail(item_id).unwrap().unwrap();
    assert_eq!(detail.item.status, tern_bot_proto::WorkItemStatus::NeedsYou);
    assert!(detail.item.pending_ask.is_some());
}
