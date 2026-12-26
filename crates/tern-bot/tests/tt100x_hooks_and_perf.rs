use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tern_bot::engine::LocalEngine;
use tern_bot::groups::post_group_message;
use tern_bot::hub::{Hub, WakeMode, WakePolicy, WakeRequest};
use tern_bot::paths::Paths;
use tern_bot::transport::HostTransport;
use tern_bot::transport::relay::{RPC_BEGIN_MARKER, RPC_END_MARKER, RelayExecFn, TernRelayTransport};
use tern_bot_proto::{
    BotRole, BridgeToHub, CreateBotInput, FleetHost, FleetPane, FleetSession, FleetSnapshot,
    FleetTab, HubToBridge, RpcRequest, RpcResponse, UiCommandAck, UiCommandOp,
};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_tt100x_{tag}_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    Paths { root: dir }
}

struct MockBridge {
    cmds: Arc<Mutex<Vec<UiCommandOp>>>,
    snaps: Arc<Mutex<Vec<HubToBridge>>>,
}

impl MockBridge {
    fn take_cmds(&self) -> Vec<UiCommandOp> {
        std::mem::take(&mut *self.cmds.lock().unwrap())
    }

    fn take_snapshot_count(&self) -> usize {
        let mut g = self.snaps.lock().unwrap();
        let n = g
            .iter()
            .filter(|m| matches!(m, HubToBridge::BotsSnapshot { .. }))
            .count();
        g.clear();
        n
    }
}

fn spawn_mock_bridge(hub: &Arc<Hub>, reopen_pane_id: u64) -> MockBridge {
    let rx = hub.add_subscriber();
    let hub_weak = Arc::downgrade(hub);
    let cmds = Arc::new(Mutex::new(Vec::new()));
    let snaps = Arc::new(Mutex::new(Vec::new()));
    let cmds_bg = Arc::clone(&cmds);
    let snaps_bg = Arc::clone(&snaps);
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            match msg {
                HubToBridge::UiCommand(cmd) => {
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
                other => {
                    snaps_bg.lock().unwrap().push(other);
                }
            }
        }
    });
    MockBridge { cmds, snaps }
}

fn make_fleet(host_name: &str, sessions: Vec<(String, FleetPane)>) -> FleetSnapshot {
    let built = sessions
        .into_iter()
        .enumerate()
        .map(|(i, (sname, pane))| FleetSession {
            id: 200 + i as u64,
            name: sname,
            host_id: 1,
            host_name: host_name.into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: i == 0,
            busy: pane.busy,
            tabs: vec![FleetTab {
                id: 300 + i as u64,
                title: "Chat".into(),
                panes: vec![pane],
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    FleetSnapshot {
        hosts: vec![FleetHost {
            id: 1,
            name: host_name.into(),
            kind: "local".into(),
            state: "connected".into(),
            ..Default::default()
        }],
        sessions: built,
        ..Default::default()
    }
}

fn create_bot(eng: &LocalEngine, host: &str, slug: &str, name: &str, role: BotRole) -> String {
    let rec = eng
        .create_bot(CreateBotInput {
            host: host.into(),
            name: name.into(),
            slug: Some(slug.into()),
            purpose: "test".into(),
            template: None,
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(role),
            default_cwd: None,
        })
        .unwrap();
    rec.home_chat_id.unwrap()
}

#[test]
fn group_mention_wakes_idle_and_closed_bot_skips_paused_and_acks() {
    let paths = temp_paths("grp_wake");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 901);

    let idle_chat = create_bot(&eng, "TT-PC-2", "idle-bot", "IdleBot", BotRole::WorkerBot);
    let _closed_chat = create_bot(&eng, "TT-PC-2", "closed-bot", "ClosedBot", BotRole::WorkerBot);
    let _paused_chat = create_bot(&eng, "TT-PC-2", "paused-bot", "PausedBot", BotRole::WorkerBot);

    let grp = eng
        .db
        .create_group(
            "WakeSquad",
            "TT-PC-2",
            &[
                ("TT-PC-2".into(), "idle-bot".into(), "IdleBot".into(), false),
                ("TT-PC-2".into(), "closed-bot".into(), "ClosedBot".into(), false),
                ("TT-PC-2".into(), "paused-bot".into(), "PausedBot".into(), false),
            ],
        )
        .unwrap();

    // Under strict-thread, bind idle-bot's dedicated group:<id> chat to live pane 501 (not home).
    let idle_bot = eng.db.get_bot_by_slug("idle-bot").unwrap().unwrap();
    let idle_grp_chat = eng
        .db
        .create_thread_chat(
            &idle_bot.id,
            "thread",
            "Group: WakeSquad",
            "omp",
            Some("bot:idle-bot".into()),
            Some(&format!("group:{}", grp.id)),
            None,
        )
        .unwrap();
    let _ = idle_chat;
    eng.db
        .update_chat_pane(&idle_grp_chat.id, Some("bot:idle-bot"), Some(501), Some("open"))
        .unwrap();
    eng.db.set_bot_paused("paused-bot", true).unwrap();

    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:idle-bot".into(),
            FleetPane {
                id: 501,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));

    bridge.take_cmds();
    let res = post_group_message(
        &hub,
        &grp.id,
        "owner",
        "owner",
        "@idle-bot @closed-bot @paused-bot please check status",
        0,
    )
    .unwrap();
    assert_eq!(res.delivered_to.len(), 3);
    assert_eq!(
        res.deliveries.get("TT-PC-2/idle-bot").map(|d| d.status.as_str()),
        Some("pushed")
    );
    assert_eq!(
        res.deliveries.get("TT-PC-2/closed-bot").map(|d| d.status.as_str()),
        Some("opened")
    );
    assert_eq!(
        res.deliveries.get("TT-PC-2/paused-bot").map(|d| d.status.as_str()),
        Some("skipped_paused")
    );

    let cmds = bridge.take_cmds();
    // idle-bot -> SendToPane(501)
    assert!(
        cmds.iter().any(|c| matches!(c, UiCommandOp::SendToPane { pane_id: 501, use_agent_ask: true, .. })),
        "expected SendToPane for idle-bot, got {cmds:?}"
    );
    // closed-bot -> OpenBotChat(focus=false)
    assert!(
        cmds.iter().any(|c| matches!(c, UiCommandOp::OpenBotChat { bot_slug, focus: false, .. } if bot_slug == "closed-bot")),
        "expected unfocused OpenBotChat for closed-bot, got {cmds:?}"
    );
    // paused-bot -> NO command at all
    assert!(
        !cmds.iter().any(|c| matches!(c, UiCommandOp::OpenBotChat { bot_slug, .. } if bot_slug == "paused-bot")),
        "paused-bot must never be auto-opened: {cmds:?}"
    );

    // Delivered group_mention mails for idle-bot & closed-bot must be acked; paused-bot stays unacked.
    let idle_unacked = eng.db.check_inbox("bot:TT-PC-2/idle-bot", &["group_mention".into()], None, 10).unwrap();
    let closed_unacked = eng.db.check_inbox("bot:TT-PC-2/closed-bot", &["group_mention".into()], None, 10).unwrap();
    let paused_unacked = eng.db.check_inbox("bot:TT-PC-2/paused-bot", &["group_mention".into()], None, 10).unwrap();
    assert!(idle_unacked.is_empty(), "idle-bot group_mention should be acked on push");
    assert!(closed_unacked.is_empty(), "closed-bot group_mention should be acked on open");
    assert_eq!(paused_unacked.len(), 1, "paused-bot group_mention should remain unacked in DB");
}

#[test]
fn busy_pane_queues_and_coalesces_wakes_until_idle() {
    let paths = temp_paths("busy_queue");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 902);

    let chat_id = create_bot(&eng, "TT-PC-2", "busy-bot", "BusyBot", BotRole::WorkerBot);
    eng.db.update_chat_pane(&chat_id, Some("bot:busy-bot"), Some(601), Some("working")).unwrap();

    // Mark pane 601 as working.
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:busy-bot".into(),
            FleetPane {
                id: 601,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("working".into()),
                busy: true,
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();

    let m1 = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "group:g1".into(),
            to_addr: "bot:TT-PC-2/busy-bot".into(),
            to_chat_id: Some(chat_id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "group_mention".into(),
            subject: "First".into(),
            body: "first wake body".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
        })
        .unwrap();
    let m2 = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "group:g1".into(),
            to_addr: "bot:TT-PC-2/busy-bot".into(),
            to_chat_id: Some(chat_id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "group_mention".into(),
            subject: "Second".into(),
            body: "second wake body".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
        })
        .unwrap();

    let r1 = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "busy-bot".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m1.id.clone()),
        mail_summary: Some(m1.clone()),
        msg_type: "group_mention".into(),
        body: "first wake body".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 1,
        timeout: Duration::from_secs(5),
    });
    let r2 = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "busy-bot".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m2.id.clone()),
        mail_summary: Some(m2.clone()),
        msg_type: "group_mention".into(),
        body: "second wake body".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 1,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(r1.status, "queued_busy");
    assert_eq!(r2.status, "queued_busy");
    assert_eq!(hub.pending_wake_count("TT-PC-2", "busy-bot"), 2);
    assert!(bridge.take_cmds().is_empty(), "must NOT push while pane is working");

    // Duplicate mail_id stays deduplicated in SQLite.
    let r_dup = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "busy-bot".into(),
        target_chat_id: Some(chat_id),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m2.id.clone()),
        mail_summary: Some(m2.clone()),
        msg_type: "group_mention".into(),
        body: "second wake body".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 1,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(r_dup.status, "queued_busy");
    assert_eq!(hub.pending_wake_count("TT-PC-2", "busy-bot"), 2);

    // Transition pane 601 to idle via TernEvent -> flushes ONE coalesced SendToPane.
    hub.handle_bridge_msg(BridgeToHub::TernEvent {
        event: "agent_state".into(),
        pane_id: Some(601),
        status: None,
        state: Some("idle".into()),
        result: None,
    });
    assert_eq!(hub.pending_wake_count("TT-PC-2", "busy-bot"), 0);
    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1, "expected 1 coalesced push, got {cmds:?}");
    match &cmds[0] {
        UiCommandOp::SendToPane { pane_id, text, .. } => {
            assert_eq!(*pane_id, 601);
            assert!(text.contains("first wake body"), "missing first wake: {text}");
            assert!(text.contains("second wake body"), "missing second wake: {text}");
        }
        other => panic!("expected SendToPane, got {other:?}"),
    }
    assert!(eng.db.is_mail_acked(&m1.id).unwrap());
    assert!(eng.db.is_mail_acked(&m2.id).unwrap());
}

#[test]
fn worker_done_wakes_idle_orchestrator_and_skips_already_acked() {
    let paths = temp_paths("worker_done_wake");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 903);

    let orch_chat = create_bot(&eng, "TT-PC-2", "orch", "Orch", BotRole::Orchestrator);
    eng.db.update_chat_pane(&orch_chat, Some("bot:orch"), Some(701), Some("open")).unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:orch".into(),
            FleetPane {
                id: 701,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));

    let run = eng
        .handle_rpc(RpcRequest {
            id: "r1".into(),
            method: "runs.create".into(),
            params: json!({ "slug": "orch", "objective": "Wake test", "cwd": "." }),
        })
        .result
        .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let task = eng
        .handle_rpc(RpcRequest {
            id: "t1".into(),
            method: "tasks.create".into(),
            params: json!({ "run_id": run, "title": "Task A", "spec": "do work" }),
        })
        .result
        .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let disp = eng
        .db
        .create_dispatch(tern_bot::db::orch::NewDispatchInput {
            id: "dsp_wake1".into(),
            run_id: run,
            task_id: task,
            creator_dispatch_id: None,
            target_host: "TT-PC-2".into(),
            ownership: "local".into(),
            remote_dispatch_id: None,
            agent: "omp".into(),
            model: None,
            effort: None,
            execution_mode: "headless".into(),
            tern_session_name: None,
            tern_pane_id: None,
            worktree_path: None,
            git_branch: None,
            prompt_file: None,
        })
        .unwrap();

    bridge.take_cmds();
    let settled = hub
        .settle_worker(&json!({
            "dispatch_id": disp.id,
            "outcome": "succeeded",
            "subject": "Task A done",
            "body": "All green",
        }))
        .unwrap();
    let mail_id = settled["mail"]["id"].as_str().unwrap().to_string();

    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(&cmds[0], UiCommandOp::SendToPane { pane_id: 701, text, .. } if text.contains("Task A done")));
    // worker_done keeps acked_at NULL (ack_on_push = false)
    assert!(!eng.db.is_mail_acked(&mail_id).unwrap());

    // Acking the mail causes a subsequent wake call to skip pushing.
    eng.db.mark_mail_delivered(&mail_id, "test", true).unwrap();
    let res = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "orch".into(),
        target_chat_id: Some(orch_chat),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(mail_id),
        mail_summary: None,
        msg_type: "worker_done".into(),
        body: "duplicate".into(),
        policy: WakePolicy::NudgeIfOpen,
        wake_mode: WakeMode::NudgeIfOpen,
        ack_on_push: false,
        queue_if_waiting: true,
        hop_count: 0,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(res.status, "skipped_acked");
    assert!(bridge.take_cmds().is_empty());
}

#[test]
fn daemon_mail_ask_and_check_wait_condvar_wakeup() {
    let paths = temp_paths("condvar");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let _ = create_bot(&eng, "TT-PC-2", "orch", "Orch", BotRole::Orchestrator);

    // 1. Test hub.mail_ask_wait instant condvar wakeup.
    let q = hub.handle_daemon_rpc(RpcRequest {
        id: "q1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "dispatch:dsp_1",
            "to": "bot:TT-PC-2/orch",
            "msg_type": "question",
            "subject": "Q",
            "body": "Which port?",
        }),
    });
    assert!(q.ok, "{:?}", q.error);
    let qid = q.result.unwrap()["mail"]["id"].as_str().unwrap().to_string();

    let hub_reply = Arc::clone(&hub);
    let qid_bg = qid.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        let r = hub_reply.handle_daemon_rpc(RpcRequest {
            id: "r1".into(),
            method: "hub.route".into(),
            params: json!({
                "host": "local",
                "method": "mail.reply",
                "params": { "id": qid_bg, "from": "orch", "body": "8080" },
            }),
        });
        assert!(r.ok, "{:?}", r.error);
    });

    let t0 = Instant::now();
    let waited = hub.handle_daemon_rpc(RpcRequest {
        id: "w1".into(),
        method: "hub.mail_ask_wait".into(),
        params: json!({ "id": qid, "timeout_ms": 5000 }),
    });
    let elapsed_ask = t0.elapsed();
    assert!(waited.ok, "{:?}", waited.error);
    assert_eq!(waited.result.unwrap()["reply"]["body"].as_str(), Some("8080"));
    assert!(elapsed_ask < Duration::from_millis(1000), "ask wait took too long: {elapsed_ask:?}");

    // 2. Test hub.mail_wait instant condvar wakeup.
    let hub_send = Arc::clone(&hub);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        let s = hub_send.handle_daemon_rpc(RpcRequest {
            id: "s1".into(),
            method: "hub.mail_send".into(),
            params: json!({
                "from": "owner",
                "to": "bot:TT-PC-2/orch",
                "msg_type": "note",
                "subject": "Ping",
                "body": "hello inbox",
            }),
        });
        assert!(s.ok, "{:?}", s.error);
    });

    let t1 = Instant::now();
    let chk = hub.handle_daemon_rpc(RpcRequest {
        id: "c1".into(),
        method: "hub.mail_wait".into(),
        params: json!({
            "to": "bot:TT-PC-2/orch",
            "types": ["note"],
            "timeout_ms": 5000,
        }),
    });
    let elapsed_chk = t1.elapsed();
    assert!(chk.ok, "{:?}", chk.error);
    let msgs = chk.result.unwrap()["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["body"].as_str(), Some("hello inbox"));
    assert!(elapsed_chk < Duration::from_millis(1000), "mail wait took too long: {elapsed_chk:?}");
}

#[test]
fn relay_transport_prefers_host_send_then_falls_back() {
    let ok_frame = format!(
        "{RPC_BEGIN_MARKER}{}{RPC_END_MARKER}",
        serde_json::to_string(&RpcResponse::ok("1", json!({ "pong": true }))).unwrap()
    );

    // Case 1: native RemoteRpcViaHostSend succeeds -> pane fallback MUST NOT be called.
    let seen_1 = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_1_c = Arc::clone(&seen_1);
    let ok_frame_c = ok_frame.clone();
    let exec_ok: RelayExecFn = Arc::new(move |op, _timeout| match op {
        UiCommandOp::RemoteRpcViaHostSend { .. } => {
            seen_1_c.lock().unwrap().push("host_send".into());
            Ok(Some(ok_frame_c.clone()))
        }
        UiCommandOp::RemoteExecViaTernPane { .. } => {
            seen_1_c.lock().unwrap().push("pane_exec".into());
            Err("should not run".into())
        }
        _ => Err("unexpected op".into()),
    });
    let tr1 = TernRelayTransport::with_remote_bin("remote-a".into(), None, exec_ok);
    let v1 = tr1.call("ping", json!({}), Duration::from_secs(5)).unwrap();
    assert_eq!(v1["pong"], json!(true));
    assert_eq!(*seen_1.lock().unwrap(), vec!["host_send"]);

    // Case 2: native fails -> falls back seamlessly to RemoteExecViaTernPane.
    let seen_2 = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_2_c = Arc::clone(&seen_2);
    let ok_frame_c2 = ok_frame.clone();
    let exec_fb: RelayExecFn = Arc::new(move |op, _timeout| match op {
        UiCommandOp::RemoteRpcViaHostSend { .. } => {
            seen_2_c.lock().unwrap().push("host_send".into());
            Err("unsupported_host_send".into())
        }
        UiCommandOp::RemoteExecViaTernPane { .. } => {
            seen_2_c.lock().unwrap().push("pane_exec".into());
            Ok(Some(ok_frame_c2.clone()))
        }
        _ => Err("unexpected op".into()),
    });
    let tr2 = TernRelayTransport::with_remote_bin("remote-b".into(), None, exec_fb);
    let v2 = tr2.call("ping", json!({}), Duration::from_secs(5)).unwrap();
    assert_eq!(v2["pong"], json!(true));
    assert_eq!(*seen_2.lock().unwrap(), vec!["host_send", "pane_exec"]);
}

#[test]
fn zero_bloat_snapshot_dedup_and_zero_wal_writes() {
    let paths = temp_paths("zero_bloat");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 904);

    let _ = create_bot(&eng, "TT-PC-2", "orch", "Orch", BotRole::Orchestrator);
    let run_id = eng
        .handle_rpc(RpcRequest {
            id: "r1".into(),
            method: "runs.create".into(),
            params: json!({ "slug": "orch", "objective": "Compact run", "cwd": "." }),
        })
        .result
        .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let big_spec = "x".repeat(40_000);
    let task_id = eng
        .handle_rpc(RpcRequest {
            id: "t1".into(),
            method: "tasks.create".into(),
            params: json!({ "run_id": run_id, "title": "Heavy task", "spec": big_spec }),
        })
        .result
        .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    eng.db
        .create_dispatch(tern_bot::db::orch::NewDispatchInput {
            id: "dsp_heavy".into(),
            run_id: run_id.clone(),
            task_id,
            creator_dispatch_id: None,
            target_host: "TT-PC-2".into(),
            ownership: "local".into(),
            remote_dispatch_id: None,
            agent: "omp".into(),
            model: None,
            effort: None,
            execution_mode: "headless".into(),
            tern_session_name: None,
            tern_pane_id: None,
            worktree_path: None,
            git_branch: None,
            prompt_file: None,
        })
        .unwrap();

    // Bridge snapshot omits agent_catalog and task spec/dispatches bloat.
    let bridge_snap = hub.build_bots_snapshot_for_bridge();
    assert!(bridge_snap.agent_catalog.is_empty());
    let encoded_bridge = serde_json::to_string(&bridge_snap).unwrap();
    assert!(encoded_bridge.len() < 8_000, "bridge snapshot too big: {} B", encoded_bridge.len());
    let r0 = &bridge_snap.runs[0];
    assert!(r0.dispatches.is_empty());
    assert!(r0.tasks[0].spec.is_empty());
    assert!(r0.tasks[0].result_summary.is_none());

    // Full run detail RPC still returns spec and dispatches.
    let detail = eng
        .handle_rpc(RpcRequest {
            id: "show".into(),
            method: "runs.show".into(),
            params: json!({ "id": run_id }),
        })
        .result
        .unwrap();
    assert_eq!(detail["run"]["tasks"][0]["spec"].as_str().unwrap().len(), 40_000);
    assert_eq!(detail["run"]["dispatches"].as_array().unwrap().len(), 1);

    // Dirty-checked remote host upsert + broadcast dedup.
    let fleet = FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                ..Default::default()
            },
            FleetHost {
                id: 2,
                name: "vpsmain".into(),
                kind: "remote".into(),
                address: Some("root@vpsmain".into()),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    hub.apply_fleet_snapshot(fleet.clone());
    // Wait briefly so initial background bridge recv completes, then sample WAL baseline.
    std::thread::sleep(Duration::from_millis(50));
    let wal_path = paths.root.join("bots.db-wal");
    let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    bridge.take_snapshot_count();

    for _ in 0..100 {
        hub.apply_fleet_snapshot(fleet.clone());
    }
    let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert_eq!(wal_after, wal_before, "100 identical FleetSnapshots must produce 0 WAL growth");
    assert_eq!(bridge.take_snapshot_count(), 0, "identical snapshots must be deduplicated");

    // Lightweight hub.status stays < 500 bytes.
    let st = hub.handle_daemon_rpc(RpcRequest {
        id: "st".into(),
        method: "hub.status".into(),
        params: json!({}),
    });
    assert!(st.ok, "{:?}", st.error);
    let st_json = serde_json::to_string(&st.result.unwrap()).unwrap();
    assert!(st_json.len() < 500, "hub.status too large: {st_json}");
}

#[test]
fn preamble_includes_event_driven_wake_guidance_for_all_roles() {
    let paths = temp_paths("preamble_wake");
    let eng = LocalEngine::open(paths).unwrap();
    eng.set_local_host_name("TT-PC-2");
    let _ = create_bot(&eng, "TT-PC-2", "worker-a", "WorkerA", BotRole::WorkerBot);
    let _ = create_bot(&eng, "TT-PC-2", "orch-a", "OrchA", BotRole::Orchestrator);

    let worker = eng.db.get_bot_by_slug("worker-a").unwrap().unwrap();
    let orch = eng.db.get_bot_by_slug("orch-a").unwrap().unwrap();

    let worker_pre = tern_bot::preamble::build_preamble(&worker, "", "", "tern-bot");
    let orch_pre = tern_bot::preamble::build_preamble(&orch, "", "", "tern-bot");

    for (label, pre) in [("worker", &worker_pre), ("orch", &orch_pre)] {
        assert!(pre.contains("mail send"), "{label} missing mail send");
        assert!(pre.contains("--nudge"), "{label} missing --nudge");
        assert!(pre.contains("mail check"), "{label} missing mail check");
        assert!(pre.contains("--wait"), "{label} missing --wait");
        assert!(pre.contains("max 4 handoff hops"), "{label} missing hop cap");
        assert!(
            pre.contains("never write `sleep` polling loops"),
            "{label} missing no-sleep-loop rule"
        );
    }
    assert!(orch_pre.contains("tern-bot fleet ls"));
    assert!(!worker_pre.contains("run create"));
}

#[test]
fn builtin_global_skill_syncs_all_harnesses_idempotently_with_lf() {
    let paths = temp_paths("builtin_skill");
    let fake_home = paths.root.join("home");
    std::fs::create_dir_all(&fake_home).unwrap();

    let warnings = tern_bot::home::sync_builtin_global_skill_into(&fake_home);
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

    let rels = [
        ".agents/skills/tern-bot/SKILL.md",
        ".gemini/skills/tern-bot/SKILL.md",
        ".omp/agent/skills/tern-bot/SKILL.md",
        ".claude/skills/tern-bot/SKILL.md",
    ];
    let mut contents = Vec::new();
    for rel in rels {
        let p = fake_home.join(rel);
        assert!(p.is_file(), "missing synced skill: {}", p.display());
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("Wake & Event-Driven Coordination"));
        assert!(!text.contains("\r\n"), "skill should use canonical LF: {rel}");
        contents.push(text);
    }
    assert!(contents.iter().all(|c| c == &contents[0]));

    // Overwrite one target with stale content and re-sync: stale copy heals, others stay exact.
    let stale_path = fake_home.join(".omp/agent/skills/tern-bot/SKILL.md");
    std::fs::write(&stale_path, "stale content").unwrap();
    let warnings2 = tern_bot::home::sync_builtin_global_skill_into(&fake_home);
    assert!(warnings2.is_empty(), "unexpected warnings: {warnings2:?}");
    let healed = std::fs::read_to_string(&stale_path).unwrap();
    assert_eq!(healed, contents[0]);
}

#[test]
fn hol_blocking_eliminated_and_strict_thread_isolates_from_home() {
    let paths = temp_paths("hol_strict");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 1201);

    // Reproduce TT-PC-2/kkworkspace-2: home closed, task pane (agy) waiting on item:28.
    let _home_id = create_bot(&eng, "TT-PC-2", "kkworkspace-2", "KKWorkspace", BotRole::WorkerBot);
    let bot = eng.db.get_bot_by_slug("kkworkspace-2").unwrap().unwrap();
    let task28 = eng
        .db
        .create_thread_chat(
            &bot.id,
            "task",
            "Task #28",
            "agy",
            Some("bot:kkworkspace-2".into()),
            Some("item:28"),
            None,
        )
        .unwrap();
    eng.db
        .update_chat_pane(&task28.id, Some("bot:kkworkspace-2"), Some(888), Some("waiting"))
        .unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:kkworkspace-2".into(),
            FleetPane {
                id: 888,
                title: "agy".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("waiting_input".into()),
                status: Some("waiting".into()),
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();

    // Send item:30 with nudge -> must NOT block on pane 888, opens dedicated item:30 chat <200ms.
    let t0 = Instant::now();
    let r1 = hub.handle_daemon_rpc(RpcRequest {
        id: "m1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kkworkspace",
            "to": "bot:TT-PC-2/kkworkspace-2",
            "item_id": 30,
            "subject": "Work Item #30",
            "body": "Start item 30",
            "nudge": true,
        }),
    });
    let elapsed = t0.elapsed();
    assert!(r1.ok, "{:?}", r1.error);
    assert!(elapsed < Duration::from_millis(500), "item:30 took too long: {elapsed:?}");
    let v1 = r1.result.unwrap();
    assert_eq!(v1["delivery"]["status"].as_str(), Some("opened"));
    assert_eq!(v1["delivery"]["thread_key"].as_str(), Some("item:30"));
    let item30_chat_id = v1["delivery"]["chat_id"].as_str().unwrap().to_string();
    assert_ne!(item30_chat_id, task28.id);
    let cmds1 = bridge.take_cmds();
    assert!(
        cmds1.iter().any(|c| matches!(c, UiCommandOp::OpenBotChat { chat_id, focus: false, .. } if chat_id == &item30_chat_id)),
        "expected dedicated OpenBotChat for item:30, got {cmds1:?}"
    );
    assert!(
        !cmds1.iter().any(|c| matches!(c, UiCommandOp::SendToPane { pane_id: 888, .. })),
        "must NEVER hijack waiting task pane 888: {cmds1:?}"
    );

    // Mark pane 1201 idle in fleet snapshot; second item:30 message must reuse pane 1201 (0 new opens).
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![
            (
                "bot:kkworkspace-2".into(),
                FleetPane {
                    id: 1201,
                    title: "omp".into(),
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("idle".into()),
                    ..Default::default()
                },
            ),
            (
                "bot:kkworkspace-2".into(),
                FleetPane {
                    id: 888,
                    title: "agy".into(),
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some("waiting_input".into()),
                    status: Some("waiting".into()),
                    ..Default::default()
                },
            ),
        ],
    ));
    bridge.take_cmds();

    let r2 = hub.handle_daemon_rpc(RpcRequest {
        id: "m2".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kkworkspace",
            "to": "bot:TT-PC-2/kkworkspace-2",
            "item_id": 30,
            "subject": "Follow-up",
            "body": "Second ping on item 30",
            "nudge": true,
        }),
    });
    assert!(r2.ok, "{:?}", r2.error);
    let v2 = r2.result.unwrap();
    assert_eq!(v2["delivery"]["status"].as_str(), Some("pushed"));
    assert_eq!(v2["delivery"]["pane_id"].as_u64(), Some(1201));
    let cmds2 = bridge.take_cmds();
    assert_eq!(cmds2.len(), 1);
    assert!(matches!(&cmds2[0], UiCommandOp::SendToPane { pane_id: 1201, .. }));

    // Strict-thread: even while home pane is Idle, a brand-new item:31 gets its own chat!
    let home_id = bot.home_chat_id.unwrap();
    eng.db.update_chat_pane(&home_id, Some("bot:kkworkspace-2"), Some(1300), Some("open")).unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:kkworkspace-2".into(),
            FleetPane {
                id: 1300,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();
    let r3 = hub.handle_daemon_rpc(RpcRequest {
        id: "m3".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kkworkspace",
            "to": "bot:TT-PC-2/kkworkspace-2",
            "item_id": 31,
            "subject": "Item 31",
            "body": "Strict thread test",
            "nudge": true,
        }),
    });
    let v3 = r3.result.unwrap();
    assert_eq!(v3["delivery"]["status"].as_str(), Some("opened"));
    assert_ne!(v3["delivery"]["chat_id"].as_str(), Some(home_id.as_str()));
}

#[test]
fn db_wake_queue_survives_pane_close_and_daemon_restart() {
    let paths = temp_paths("db_restart");
    let eng1 = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng1.set_local_host_name("TT-PC-2");
    let hub1 = Arc::new(Hub::new(Arc::clone(&eng1)));
    let _bridge1 = spawn_mock_bridge(&hub1, 1401);

    let _ = create_bot(&eng1, "TT-PC-2", "dur-bot", "DurBot", BotRole::WorkerBot);
    let bot = eng1.db.get_bot_by_slug("dur-bot").unwrap().unwrap();
    let chat30 = eng1
        .db
        .create_thread_chat(
            &bot.id,
            "thread",
            "Item #30",
            "omp",
            Some("bot:dur-bot".into()),
            Some("item:30"),
            Some("22222222-3333-4444-5555-666666666666"),
        )
        .unwrap();
    eng1.db.update_chat_pane(&chat30.id, Some("bot:dur-bot"), Some(1400), Some("working")).unwrap();
    hub1.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:dur-bot".into(),
            FleetPane {
                id: 1400,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("working".into()),
                busy: true,
                ..Default::default()
            },
        )],
    ));

    let s1 = hub1.handle_daemon_rpc(RpcRequest {
        id: "q1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kk",
            "to": "bot:TT-PC-2/dur-bot",
            "item_id": 30,
            "body": "queued msg 1",
            "nudge": true,
        }),
    });
    let s2 = hub1.handle_daemon_rpc(RpcRequest {
        id: "q2".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kk",
            "to": "bot:TT-PC-2/dur-bot",
            "item_id": 30,
            "body": "queued msg 2",
            "nudge": true,
        }),
    });
    let id1 = s1.result.as_ref().unwrap()["mail"]["id"].as_str().unwrap().to_string();
    let id2 = s2.result.as_ref().unwrap()["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(s1.result.unwrap()["delivery"]["status"].as_str(), Some("queued_busy"));
    assert_eq!(s2.result.unwrap()["delivery"]["status"].as_str(), Some("queued_busy"));

    // Simulate pane close + complete daemon restart (brand-new Engine + Hub on same SQLite DB).
    eng1.db.clear_closed_pane_id(1400).unwrap();
    drop(hub1);
    drop(eng1);

    let eng2 = Arc::new(LocalEngine::open(paths).unwrap());
    eng2.set_local_host_name("TT-PC-2");
    let hub2 = Arc::new(Hub::new(Arc::clone(&eng2)));
    let bridge2 = spawn_mock_bridge(&hub2, 1502);
    assert_eq!(hub2.pending_wake_count("TT-PC-2", "dur-bot"), 2);

    hub2.recover_and_flush_pending_wakes();
    assert_eq!(hub2.pending_wake_count("TT-PC-2", "dur-bot"), 0);
    let cmds = bridge2.take_cmds();
    assert_eq!(cmds.len(), 1, "expected 1 coalesced reopen recovery command, got {cmds:?}");
    match &cmds[0] {
        UiCommandOp::OpenBotChat {
            chat_id,
            args,
            initial_prompt,
            focus,
            ..
        } => {
            assert_eq!(chat_id, &chat30.id);
            assert!(!focus);
            assert!(
                args.iter().any(|a| a == "--session-id=22222222-3333-4444-5555-666666666666"),
                "reopened chat must resume saved session ID: {args:?}"
            );
            let p = initial_prompt.as_deref().unwrap_or("");
            assert!(p.contains("queued msg 1") && p.contains("queued msg 2"), "missing coalesced bodies: {p}");
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }
    assert!(eng2.db.is_mail_acked(&id1).unwrap());
    assert!(eng2.db.is_mail_acked(&id2).unwrap());
}

#[test]
fn pointer_envelope_preserves_3914b_utf8_and_returns_delivery_receipt() {
    let paths = temp_paths("ptr_env");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 1601);

    let _ = create_bot(&eng, "TT-PC-2", "kk2", "KK2", BotRole::WorkerBot);
    let bot = eng.db.get_bot_by_slug("kk2").unwrap().unwrap();
    let chat30 = eng
        .db
        .create_thread_chat(&bot.id, "thread", "Item #30", "agy", Some("bot:kk2".into()), Some("item:30"), None)
        .unwrap();
    eng.db.update_chat_pane(&chat30.id, Some("bot:kk2"), Some(1600), Some("open")).unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:kk2".into(),
            FleetPane {
                id: 1600,
                title: "agy".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));
    bridge.take_cmds();

    let mut body = String::from("Chào KKWorkspace — kiểm tra $id='abc' & \"quoted\"\n```ps1\nWrite-Host $x\n```\n");
    while body.len() < 3914 {
        body.push_str("Nội dung tiếng Việt dài giữ nguyên 100% $VAR 'x' \"y\"\n");
    }
    body.truncate(3914);
    while !body.is_char_boundary(3914) {
        body.pop();
    }

    let resp = hub.handle_daemon_rpc(RpcRequest {
        id: "big1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kkworkspace",
            "to": "bot:TT-PC-2/kk2",
            "item_id": 30,
            "subject": "KKAUTO-518 Phase 4 + 5 — tiếng Việt",
            "body": body,
            "nudge": true,
        }),
    });
    assert!(resp.ok, "{:?}", resp.error);
    let val = resp.result.unwrap();
    let mail_id = val["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(val["delivery"]["status"].as_str(), Some("pushed"));
    assert_eq!(val["delivery"]["thread_key"].as_str(), Some("item:30"));

    // Pane receives <= 220 B single-line ASCII pointer (never flattened 3.9 KB Markdown).
    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        UiCommandOp::SendToPane { pane_id, text, .. } => {
            assert_eq!(*pane_id, 1600);
            assert!(text.len() <= 220, "pointer exceeded 220 B: {} B ({text})", text.len());
            assert!(!text.contains('\n') && !text.contains('\r'));
            assert!(text.is_ascii());
            assert!(text.contains(&mail_id));
            assert!(text.contains("item:30"));
            assert!(text.contains("bot:devmain/kkworkspace"));
        }
        other => panic!("expected SendToPane, got {other:?}"),
    }

    // mail.get AND runtime/mail/<id>.md preserve 100% exact UTF-8 bytes.
    let read_res = eng.handle_rpc(RpcRequest {
        id: "rd".into(),
        method: "mail.get".into(),
        params: json!({ "id": mail_id }),
    });
    assert_eq!(read_res.result.unwrap()["mail"]["body"].as_str(), Some(body.as_str()));
    let mf = tern_bot::headless::mail_file_path(&paths.bot_home("kk2"), &mail_id);
    let mf_text = std::fs::read_to_string(&mf).unwrap();
    assert!(mf_text.ends_with(&body), "mail file did not match original UTF-8 body byte-for-byte");
}

#[test]
fn cross_host_mail_reply_and_headless_first_plus_session_sync_zero_wal() {
    let paths = temp_paths("reply_hl");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let spawned = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let spawned_c = Arc::clone(&spawned);
    eng.set_headless_spawner(Some(Arc::new(move |slug, chat_id, thread| {
        spawned_c.lock().unwrap().push((slug.into(), chat_id.into(), thread.into()));
        Ok(4242)
    })));
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let _ = create_bot(&eng, "TT-PC-2", "hl-bot", "HLBot", BotRole::WorkerBot);
    // Register mock remote transport for devmain.
    struct MockRemote(Arc<Mutex<Vec<(String, serde_json::Value)>>>);
    impl HostTransport for MockRemote {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(&self, method: &str, params: serde_json::Value, _timeout: Duration) -> Result<serde_json::Value, String> {
            self.0.lock().unwrap().push((method.into(), params.clone()));
            match method {
                "mail.send" => Ok(json!({
                    "mail": {
                        "id": "msg_remote_reply",
                        "from_addr": params["from"],
                        "to_addr": params["to"],
                        "msg_type": "reply",
                        "body": params["body"],
                        "thread_key": params["thread_key"],
                    }
                })),
                "bots.resolve_thread_chat" => Ok(json!({
                    "chat": {
                        "id": "chat_rem_30",
                        "bot_id": "b_rem",
                        "kind": "thread",
                        "title": "Item #30",
                        "agent": "omp",
                        "status": "open",
                        "thread_key": params["thread_key"],
                    },
                    "created": true,
                })),
                "bots.run_headless_turn" => Ok(json!({ "ok": true, "started": true, "pid": 9999 })),
                _ => Ok(json!({ "ok": true })),
            }
        }
    }
    let rem_calls = Arc::new(Mutex::new(Vec::new()));
    hub.register_transport("devmain", Arc::new(MockRemote(Arc::clone(&rem_calls))));

    // 1. Headless-first: closed local bot receives item:30 nudge -> starts headless (no GUI bridge required!).
    let s1 = hub.handle_daemon_rpc(RpcRequest {
        id: "hl1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:devmain/kkworkspace",
            "to": "bot:TT-PC-2/hl-bot",
            "item_id": 30,
            "body": "Run headless",
            "nudge": true,
        }),
    });
    let v1 = s1.result.unwrap();
    assert_eq!(v1["delivery"]["status"].as_str(), Some("headless_started"));
    assert_eq!(v1["delivery"]["mode"].as_str(), Some("headless"));
    let orig_mail_id = v1["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(spawned.lock().unwrap().len(), 1);
    assert_eq!(spawned.lock().unwrap()[0].2, "item:30");

    // 2. Cross-host hub.mail_reply inherits item:30, mirrors to devmain, triggers remote headless turn!
    let rep = hub.handle_daemon_rpc(RpcRequest {
        id: "rep1".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": orig_mail_id,
            "from": "bot:TT-PC-2/hl-bot",
            "body": "Done from TT-PC-2",
            "nudge": true,
        }),
    });
    assert!(rep.ok, "{:?}", rep.error);
    let rep_val = rep.result.unwrap();
    assert_eq!(rep_val["mail"]["thread_key"].as_str(), Some("item:30"));
    assert_eq!(rep_val["delivery"]["status"].as_str(), Some("headless_started"));
    let seen_methods: Vec<String> = rem_calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
    assert!(seen_methods.contains(&"mail.send".into()), "reply must mirror to remote host: {seen_methods:?}");
    assert!(seen_methods.contains(&"bots.run_headless_turn".into()), "remote reply must wake peer: {seen_methods:?}");

    // 3. FleetPane.provider_session_id persists once and causes 0 WAL growth on repeated identical snapshots.
    let chat30_id = v1["delivery"]["chat_id"].as_str().unwrap().to_string();
    eng.db.update_chat_pane(&chat30_id, Some("bot:hl-bot"), Some(2100), Some("open")).unwrap();
    let snap = make_fleet(
        "TT-PC-2",
        vec![(
            "bot:hl-bot".into(),
            FleetPane {
                id: 2100,
                title: "agy".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("idle".into()),
                provider_session_id: Some("conv-live-87654321".into()),
                ..Default::default()
            },
        )],
    );
    // Clear pending wakes so apply_fleet_snapshot only checks session sync.
    eng.db.mark_wakes_delivered(&[orig_mail_id], "test", true).unwrap();
    hub.apply_fleet_snapshot(snap.clone());
    assert_eq!(
        eng.db.get_chat(&chat30_id).unwrap().unwrap().provider_session_id.as_deref(),
        Some("conv-live-87654321")
    );
    let wal_path = paths.root.join("bots.db-wal");
    let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    for _ in 0..100 {
        hub.apply_fleet_snapshot(snap.clone());
    }
    let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert_eq!(wal_after, wal_before, "100 identical snapshots with provider_session_id must cause 0 WAL writes");
}

#[test]
fn gui_wake_does_not_double_deliver_when_flush_races_during_open() {
    let paths = temp_paths("race_gui");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let rec = eng
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "RaceBot".into(),
            slug: Some("race-bot".into()),
            purpose: "test".into(),
            template: None,
            agent: Some("agy".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();
    let _ = rec;

    let rx = hub.add_subscriber();
    let hub_weak = Arc::downgrade(&hub);
    let cmds = Arc::new(Mutex::new(Vec::new()));
    let cmds_bg = Arc::clone(&cmds);
    let (opened_tx, opened_rx) = std::sync::mpsc::channel();
    let bridge_handle = std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if let HubToBridge::UiCommand(cmd) = msg {
                let is_open = matches!(&cmd.op, UiCommandOp::OpenBotChat { .. });
                let pane_id = match &cmd.op {
                    UiCommandOp::OpenBotChat { .. } => Some(955),
                    UiCommandOp::SendToPane { pane_id, .. } => Some(*pane_id),
                    _ => None,
                };
                cmds_bg.lock().unwrap().push(cmd.op);
                if is_open {
                    let _ = opened_tx.send(());
                    std::thread::sleep(Duration::from_millis(80));
                }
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

    let mail = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            to_addr: "bot:TT-PC-2/race-bot".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "".into(),
            body: "Ping GUI race test".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("thread:race-gui".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("gui".into()),
        })
        .unwrap();

    let hub_flusher = Arc::clone(&hub);
    let flush_thread = std::thread::spawn(move || {
        let _ = opened_rx.recv_timeout(Duration::from_secs(2));
        // Race mid-open and again immediately after OpenBotChat settles.
        hub_flusher.flush_pending_wakes();
        std::thread::sleep(Duration::from_millis(120));
        hub_flusher.flush_pending_wakes();
    });

    let receipt = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "race-bot".into(),
        target_chat_id: None,
        thread_key: Some("thread:race-gui".into()),
        title: None,
        mail_id: Some(mail.id.clone()),
        mail_summary: Some(mail.clone()),
        msg_type: "note".into(),
        body: mail.body.clone(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Gui,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 0,
        timeout: Duration::from_secs(6),
    });
    flush_thread.join().unwrap();
    drop(hub);
    let _ = bridge_handle.join();

    assert_eq!(receipt.status, "opened");
    assert_eq!(receipt.pane_id, Some(955));
    let seen = cmds.lock().unwrap();
    let open_count = seen
        .iter()
        .filter(|c| matches!(c, UiCommandOp::OpenBotChat { .. }))
        .count();
    let send_count = seen
        .iter()
        .filter(|c| matches!(c, UiCommandOp::SendToPane { .. }))
        .count();
    assert_eq!(open_count, 1, "expected exactly 1 OpenBotChat, got {seen:?}");
    assert_eq!(send_count, 0, "expected 0 duplicate SendToPane pushes, got {seen:?}");

    let row = eng.db.get_mail(&mail.id).unwrap().unwrap();
    assert_eq!(row.wake_state.as_deref(), Some("delivered"));
    assert!(row.acked_at.is_some(), "delivered GUI wake mail must be acked");
}

#[test]
fn gui_wake_requeues_claimed_mail_when_open_fails() {
    let paths = temp_paths("gui_open_fail");
    let eng = Arc::new(LocalEngine::open(paths).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let _ = eng
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "FailBot".into(),
            slug: Some("fail-bot".into()),
            purpose: "test".into(),
            template: None,
            agent: Some("agy".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
        })
        .unwrap();

    let rx = hub.add_subscriber();
    let hub_weak = Arc::downgrade(&hub);
    let bridge_handle = std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if let HubToBridge::UiCommand(cmd) = msg {
                if let Some(h) = hub_weak.upgrade() {
                    h.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: cmd.id,
                        ok: false,
                        pane_id: None,
                        session_id: None,
                        output: None,
                        error: Some("mock_open_failed".into()),
                    }));
                } else {
                    break;
                }
            }
        }
    });

    let mail = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            to_addr: "bot:TT-PC-2/fail-bot".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "".into(),
            body: "Ping GUI fail requeue".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("thread:fail-gui".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("gui".into()),
        })
        .unwrap();

    let receipt = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "fail-bot".into(),
        target_chat_id: None,
        thread_key: Some("thread:fail-gui".into()),
        title: None,
        mail_id: Some(mail.id.clone()),
        mail_summary: Some(mail.clone()),
        msg_type: "note".into(),
        body: mail.body.clone(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Gui,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 0,
        timeout: Duration::from_secs(6),
    });
    drop(hub);
    let _ = bridge_handle.join();

    assert_eq!(receipt.status, "open_failed");
    let row = eng.db.get_mail(&mail.id).unwrap().unwrap();
    assert_eq!(row.wake_state.as_deref(), Some("pending"));
    assert_eq!(row.wake_attempts, 1);
    assert!(
        row.wake_error
            .as_deref()
            .is_some_and(|e| e.contains("mock_open_failed")),
        "expected wake_error to contain mock_open_failed, got {:?}",
        row.wake_error
    );
}
