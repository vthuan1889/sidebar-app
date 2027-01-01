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
            working_dirs: Vec::new(),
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
            from_chat_id: None,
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
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    let m2 = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "group:g1".into(),
            from_chat_id: None,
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
            urgency: tern_bot_proto::MailUrgency::Normal,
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
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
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
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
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
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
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
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: false,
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
            working_dirs: Vec::new(),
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
            from_chat_id: None,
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
            urgency: tern_bot_proto::MailUrgency::Normal,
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
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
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
            working_dirs: Vec::new(),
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
            from_chat_id: None,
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
            urgency: tern_bot_proto::MailUrgency::Normal,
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
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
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

#[test]
fn remote_gui_wake_pushed_via_sync_bundle_and_stdio_event() {
    let local_paths = temp_paths("rem_push_local");
    let remote_paths = temp_paths("rem_push_remote");
    remote_paths.ensure_base_dirs().unwrap();

    let remote_eng = LocalEngine::open(remote_paths.clone()).unwrap();
    remote_eng.set_local_host_name("TTKK1");
    create_bot(&remote_eng, "TTKK1", "studio", "Studio", BotRole::WorkerBot);
    drop(remote_eng);

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    local_eng
        .db
        .upsert_remote_host("TTKK1", Some("mock"), Some(5), tern_bot_proto::HostTransportKind::Ssh, "connected")
        .unwrap();
    local_eng.db.set_remote_host_enabled("TTKK1", true).unwrap();
    let hub = Arc::new(Hub::new(local_eng));
    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                ..Default::default()
            },
            FleetHost {
                id: 5,
                name: "TTKK1".into(),
                kind: "remote".into(),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        sessions: vec![],
        ..Default::default()
    });
    let bridge = spawn_mock_bridge(&hub, 9101);

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("--data-dir").arg(&remote_paths.root).arg("serve-stdio");
    let hub_weak = Arc::downgrade(&hub);
    let on_event: tern_bot::transport::ssh::RemoteEventFn = Arc::new(move |ev: &str| {
        if ev == "wake_pending"
            && let Some(h) = hub_weak.upgrade()
        {
            let _ = h.sync_remote_host("TTKK1");
        }
    });
    let transport = tern_bot::transport::ssh::SshStdioTransport::spawn_command_with_events(
        "TTKK1".into(),
        cmd,
        Some(on_event),
    )
    .unwrap();
    hub.register_transport("TTKK1", Arc::new(transport));
    hub.sync_remote_host("TTKK1").unwrap();

    // Simulate a bot on TTKK1 writing a GUI wake directly into TTKK1's SQLite DB (no bridge there).
    let remote_writer = LocalEngine::open(remote_paths.clone()).unwrap();
    remote_writer.set_local_host_name("TTKK1");
    let item = remote_writer
        .db
        .add_item(tern_bot::db::items::NewItemInput {
            bot_id: remote_writer.db.get_bot_by_slug("studio").unwrap().unwrap().id,
            origin_chat_id: None,
            title: "Stage Brief #01".into(),
            description: Some("Build mini-set".into()),
            done_means: Some("Clips rendered".into()),
            status: tern_bot_proto::WorkItemStatus::Planned,
            links: vec![],
        })
        .unwrap();
    let mail = remote_writer
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "video".into(),
            from_chat_id: None,
            to_addr: "bot:TTKK1/studio".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: Some(item.id),
            msg_type: "note".into(),
            subject: "Brief".into(),
            body: "Open in GUI please".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some(format!("item:{}", item.id)),
            wake_state: Some("pending".into()),
            wake_mode: Some("gui".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    drop(remote_writer);

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut delivered = false;
    while Instant::now() < deadline {
        let cmds = bridge.take_cmds();
        if cmds.iter().any(|c| {
            matches!(
                c,
                UiCommandOp::OpenBotChat {
                    host,
                    bot_slug,
                    focus: false,
                    initial_prompt: Some(p),
                    ..
                } if host == "TTKK1" && bot_slug == "studio" && p.contains("Open in GUI please")
            )
        }) {
            delivered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(delivered, "expected serve-stdio wake_pending push to trigger unfocused OpenBotChat within 4s");

    let verify_eng = LocalEngine::open(remote_paths.clone()).unwrap();
    let mark_deadline = Instant::now() + Duration::from_secs(2);
    let mut updated_mail = verify_eng.db.get_mail(&mail.id).unwrap().unwrap();
    while updated_mail.wake_state.as_deref() != Some("delivered")
        && Instant::now() < mark_deadline
    {
        std::thread::sleep(Duration::from_millis(25));
        updated_mail = verify_eng.db.get_mail(&mail.id).unwrap().unwrap();
    }
    assert_eq!(updated_mail.wake_state.as_deref(), Some("delivered"));
    assert_eq!(updated_mail.wake_attempts, 1);

    drop(verify_eng);
    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn remote_zombie_pane_self_heals_and_zero_headless_spin() {
    let paths = temp_paths("zombie_heal");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TTKK1");
    create_bot(&eng, "TTKK1", "vid", "Video", BotRole::WorkerBot);
    let bot = eng.db.get_bot_by_slug("vid").unwrap().unwrap();
    let stale_chat = eng
        .db
        .create_thread_chat(&bot.id, "thread", "Item #4", "agy", Some("bot:vid".into()), Some("item:4"), None)
        .unwrap();
    let fresh_chat = eng
        .db
        .create_thread_chat(&bot.id, "thread", "Item #5", "agy", Some("bot:vid".into()), Some("item:5"), None)
        .unwrap();
    eng.db.update_chat_pane(&stale_chat.id, Some("bot:vid"), Some(9999), Some("open")).unwrap();
    eng.db.update_chat_pane(&fresh_chat.id, Some("bot:vid"), Some(8888), Some("open")).unwrap();
    // Backdate stale_chat past the 10s grace window.
    {
        let con = rusqlite::Connection::open(paths.db_path()).unwrap();
        let old_ms = tern_bot::paths::now_unix_ms() - 30_000;
        con.execute("UPDATE bot_chats SET updated_at = ?1 WHERE id = ?2", rusqlite::params![old_ms, stale_chat.id]).unwrap();
    }
    eng.db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TTKK1/vid".into(),
            to_chat_id: Some(stale_chat.id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: Some(4),
            msg_type: "note".into(),
            subject: "".into(),
            body: "Pending auto wake".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("item:4".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();

    let spawn_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sh_bg = Arc::clone(&spawn_hits);
    eng.set_headless_spawner(Some(Arc::new(move |_s, _c, _t| {
        sh_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(4242)
    })));
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    // Remote daemon has NO bridge and stale pane_id is still set -> MUST spawn 0 headless turns!
    hub.flush_pending_wakes();
    assert_eq!(spawn_hits.load(std::sync::atomic::Ordering::SeqCst), 0, "must not spin headless when tern_pane_id is set");

    // Reconcile live panes with empty list -> clears stale_chat (>10s old) but preserves fresh_chat (<10s old).
    let bundle = eng.handle_rpc(RpcRequest {
        id: "sb1".into(),
        method: "host.sync_bundle".into(),
        params: json!({
            "reconcile_live_panes": [],
            "grace_ms": 10_000,
        }),
    });
    assert!(bundle.ok);
    let bval = bundle.result.unwrap();
    assert_eq!(bval["cleared_stale_panes"].as_u64(), Some(1));
    assert_eq!(eng.db.get_chat(&stale_chat.id).unwrap().unwrap().tern_pane_id, None);
    assert_eq!(eng.db.get_chat(&fresh_chat.id).unwrap().unwrap().tern_pane_id, Some(8888));

    // Now that stale_chat is cleared, flush_pending_wakes launches headless cleanly once.
    hub.flush_pending_wakes();
    assert_eq!(spawn_hits.load(std::sync::atomic::Ordering::SeqCst), 1);

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn remote_automation_without_bridge_runs_headless_not_phantom_ok() {
    let paths = temp_paths("rem_auto_hl");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TTKK1");
    create_bot(&eng, "TTKK1", "chan", "Channel", BotRole::WorkerBot);
    let spawn_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sh_bg = Arc::clone(&spawn_hits);
    eng.set_headless_spawner(Some(Arc::new(move |_s, _c, _t| {
        sh_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(7777)
    })));
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let mk_auto = |name: &str, mode: &str| {
        let r = eng.handle_rpc(RpcRequest {
            id: name.into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "chan",
                "name": name,
                "trigger_kind": "once",
                "trigger_spec": { "in": "1h" },
                "target_chat_mode": mode,
                "prompt": "Recheck item 16",
            }),
        });
        serde_json::from_value::<tern_bot_proto::AutomationSummary>(
            r.result.unwrap()["automation"].clone(),
        )
        .unwrap()
    };

    let auto_new = mk_auto("auto_new", "new");
    tern_bot::scheduler::execute_automation_now(&hub, &hub.scheduler_state, &auto_new).unwrap();
    assert_eq!(spawn_hits.load(std::sync::atomic::Ordering::SeqCst), 1, "new-chat remote automation must start headless");

    let auto_home = mk_auto("auto_home", "home");
    tern_bot::scheduler::execute_automation_now(&hub, &hub.scheduler_state, &auto_home).unwrap();
    assert_eq!(spawn_hits.load(std::sync::atomic::Ordering::SeqCst), 2, "home remote automation must start headless");

    // A real headless failure must return Err instead of phantom succeeded.
    eng.set_headless_spawner(Some(Arc::new(|_s, _c, _t| Err("boom_spawn".into()))));
    let auto_fail = mk_auto("auto_fail", "new");
    let res = tern_bot::scheduler::execute_automation_now(&hub, &hub.scheduler_state, &auto_fail);
    assert!(res.is_err(), "expected real error from failing headless automation, got {res:?}");

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn manual_ui_open_chat_drains_pending_wake_once() {
    let paths = temp_paths("ui_open_drain");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    create_bot(&eng, "TT-PC-2", "studio", "Studio", BotRole::WorkerBot);
    let bot = eng.db.get_bot_by_slug("studio").unwrap().unwrap();
    let item = eng
        .db
        .add_item(tern_bot::db::items::NewItemInput {
            bot_id: bot.id.clone(),
            origin_chat_id: None,
            title: "Item 18".into(),
            description: None,
            done_means: None,
            status: tern_bot_proto::WorkItemStatus::Planned,
            links: vec![],
        })
        .unwrap();
    let mail = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/studio".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: Some(item.id),
            msg_type: "note".into(),
            subject: "Brief".into(),
            body: "Single shot brief".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some(format!("item:{}", item.id)),
            wake_state: Some("pending".into()),
            wake_mode: Some("gui".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    assert_eq!(eng.db.get_item_detail(item.id).unwrap().unwrap().item.pending_wakes_count, 1);

    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 9501);
    hub.handle_bridge_msg(BridgeToHub::BotOpenChat {
        bot_ref: "TT-PC-2/studio".into(),
        chat_id: None,
        thread_key: Some(format!("item:{}", item.id)),
        title: Some(format!("Item #{}", item.id)),
        new_chat: false,
        agent: None,
    });
    let cmds = bridge.take_cmds();
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        UiCommandOp::OpenBotChat {
            initial_prompt,
            tab_title,
            ..
        } => {
            assert!(
                initial_prompt
                    .as_deref()
                    .is_some_and(|p| p.contains("Single shot brief")),
                "expected initial_prompt to carry pending mail, got {initial_prompt:?}"
            );
            assert_eq!(tab_title.as_deref(), Some("Item #1"));
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }
    let after = eng.db.get_mail(&mail.id).unwrap().unwrap();
    assert_eq!(after.wake_state.as_deref(), Some("delivered"));
    assert_eq!(eng.db.get_item_detail(item.id).unwrap().unwrap().item.pending_wakes_count, 0);

    // Subsequent flush must not duplicate delivery.
    hub.flush_pending_wakes();
    assert!(bridge.take_cmds().is_empty(), "must not double-deliver after UI open drained wake");

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn sync_remote_host_skips_noop_db_writes() {
    struct StaticBundleTransport(String);
    impl HostTransport for StaticBundleTransport {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(&self, method: &str, _params: serde_json::Value, _t: Duration) -> Result<serde_json::Value, String> {
            assert_eq!(method, "host.sync_bundle");
            Ok(json!({
                "ping": {
                    "ok": true,
                    "host": self.0,
                    "version": tern_bot::version::PKG_VERSION,
                    "build_id": tern_bot::version::BUILD_ID,
                    "os": "linux",
                    "arch": "x86_64",
                    "plugin_version": tern_bot::remote_install::local_plugin_stamp_cached(),
                    "has_tern": true,
                    "plugin_linked": true,
                    "pending_wakes_count": 0,
                },
                "bots": [],
                "items": [],
                "automations": [],
                "pending_wakes": [],
                "cleared_stale_panes": 0,
            }))
        }
    }

    let paths = temp_paths("noop_db_write");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    eng.db
        .upsert_remote_host("box1", Some("mock"), Some(2), tern_bot_proto::HostTransportKind::Ssh, "connected")
        .unwrap();
    eng.db.set_remote_host_enabled("box1", true).unwrap();
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    hub.register_transport("box1", Arc::new(StaticBundleTransport("box1".into())));

    hub.sync_remote_host("box1").unwrap();
    let upd_1 = eng.db.get_remote_host("box1").unwrap().unwrap().updated_at;
    std::thread::sleep(Duration::from_millis(25));
    hub.sync_remote_host("box1").unwrap();
    let upd_2 = eng.db.get_remote_host("box1").unwrap().unwrap().updated_at;
    assert_eq!(upd_1, upd_2, "identical second sync must skip no-op remote_hosts DB writes");

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn item_add_dispatch_and_cli_fixes() {
    let local_paths = temp_paths("item_disp_local");
    let remote_paths = temp_paths("item_disp_remote");
    let remote_eng = Arc::new(LocalEngine::open(remote_paths.clone()).unwrap());
    remote_eng.set_local_host_name("TTKK1");
    create_bot(&remote_eng, "TTKK1", "chan", "Chan", BotRole::WorkerBot);
    create_bot(&remote_eng, "TTKK1", "studio", "Studio", BotRole::WorkerBot);

    // normalize_from_addr adds bot:<host>/ for bare local bot slug.
    let sent = remote_eng.handle_rpc(RpcRequest {
        id: "m1".into(),
        method: "mail.send".into(),
        params: json!({
            "from": "chan",
            "to": "bot:TTKK1/studio",
            "body": "Hello from bare slug",
        }),
    });
    assert!(sent.ok);
    assert_eq!(
        sent.result.unwrap()["mail"]["from_addr"].as_str(),
        Some("bot:TTKK1/chan")
    );

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    create_bot(&local_eng, "TT-PC-2", "localbot", "LocalBot", BotRole::WorkerBot);
    local_eng
        .db
        .upsert_remote_host("TTKK1", Some("mock"), Some(5), tern_bot_proto::HostTransportKind::Ssh, "connected")
        .unwrap();
    local_eng.db.set_remote_host_enabled("TTKK1", true).unwrap();
    let hub = Arc::new(Hub::new(Arc::clone(&local_eng)));

    struct LocalEngTransport(Arc<LocalEngine>);
    impl HostTransport for LocalEngTransport {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(&self, method: &str, params: serde_json::Value, _t: Duration) -> Result<serde_json::Value, String> {
            let r = self.0.handle_rpc(RpcRequest {
                id: "rt".into(),
                method: method.into(),
                params,
            });
            if r.ok {
                Ok(r.result.unwrap_or(serde_json::Value::Null))
            } else {
                let e = r.error.unwrap();
                Err(format!("{}: {}", e.code, e.message))
            }
        }
    }
    hub.register_transport("TTKK1", Arc::new(LocalEngTransport(Arc::clone(&remote_eng))));

    // hub.open_chat without a bridge MUST fail with no_window_bridge.
    let no_br = hub.handle_daemon_rpc(RpcRequest {
        id: "oc1".into(),
        method: "hub.open_chat".into(),
        params: json!({ "host": "TT-PC-2", "slug": "localbot" }),
    });
    assert!(!no_br.ok);
    assert_eq!(no_br.error.unwrap().code, "no_window_bridge");

    // hub.mail_check routes to remote host TTKK1.
    let chk = hub.handle_daemon_rpc(RpcRequest {
        id: "mc1".into(),
        method: "hub.mail_check".into(),
        params: json!({ "to": "bot:TTKK1/studio" }),
    });
    assert!(chk.ok);
    let msgs = chk.result.unwrap()["messages"].as_array().unwrap().clone();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["body"].as_str(), Some("Hello from bare slug"));

    // hub.item_add with dispatch=true creates item, sends mail, and wakes GUI bridge.
    let bridge = spawn_mock_bridge(&hub, 9601);
    let added = hub.handle_daemon_rpc(RpcRequest {
        id: "ia1".into(),
        method: "hub.item_add".into(),
        params: json!({
            "host": "TT-PC-2",
            "slug": "localbot",
            "title": "Build trailer",
            "done_means": "MP4 passes QA",
            "dispatch": true,
            "wake_mode": "gui",
            "from": "owner",
        }),
    });
    assert!(added.ok, "hub.item_add failed: {:?}", added.error);
    let av = added.result.unwrap();
    assert_eq!(av["delivery"]["status"].as_str(), Some("opened"));
    assert!(bridge.take_cmds().iter().any(|c| matches!(c, UiCommandOp::OpenBotChat { bot_slug, .. } if bot_slug == "localbot")));

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn bot_a_to_bot_b_reply_returns_to_exact_origin_chat_open_busy_and_closed() {
    let paths = temp_paths("reply_origin_chat");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TTKK1");
    let spawned = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let spawned_c = Arc::clone(&spawned);
    eng.set_headless_spawner(Some(Arc::new(move |slug, chat_id, thread| {
        spawned_c
            .lock()
            .unwrap()
            .push((slug.into(), chat_id.into(), thread.into()));
        Ok(7777)
    })));
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let bridge = spawn_mock_bridge(&hub, 8801);

    create_bot(&eng, "TTKK1", "studio-a", "StudioA", BotRole::WorkerBot);
    create_bot(&eng, "TTKK1", "video-b", "VideoB", BotRole::WorkerBot);
    let bot_a = eng.db.get_bot_by_slug("studio-a").unwrap().unwrap();
    let bot_b = eng.db.get_bot_by_slug("video-b").unwrap().unwrap();

    let task_chat_a = eng
        .db
        .create_thread_chat(
            &bot_a.id,
            "task",
            "Task Ep01",
            "agy",
            Some("bot:studio-a".into()),
            None,
            Some("conv-a-origin-1234"),
        )
        .unwrap();
    let chat_b = eng
        .db
        .create_thread_chat(
            &bot_b.id,
            "task",
            "Task Video",
            "agy",
            Some("bot:video-b".into()),
            None,
            Some("conv-b-origin-5678"),
        )
        .unwrap();

    // Case 1: GUI Open Idle Task Chat + custom --thread -> reply pushes straight into task_chat_a's pane.
    let pane_a: u64 = 4855443931267207; // low 20 bits = 7
    let pane_b: u64 = 4855443931267208;
    eng.db
        .update_chat_pane(&task_chat_a.id, Some("bot:studio-a"), Some(pane_a), Some("open"))
        .unwrap();
    eng.db
        .update_chat_pane(&chat_b.id, Some("bot:video-b"), Some(pane_b), Some("open"))
        .unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TTKK1",
        vec![
            (
                "bot:studio-a".into(),
                FleetPane {
                    id: pane_a,
                    title: "agy".into(),
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some("idle".into()),
                    ..Default::default()
                },
            ),
            (
                "bot:video-b".into(),
                FleetPane {
                    id: pane_b,
                    title: "agy".into(),
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some("idle".into()),
                    ..Default::default()
                },
            ),
        ],
    ));
    bridge.take_cmds();

    let chats_a_before = eng.db.list_chats(&bot_a.id, false).unwrap().len();
    let s1 = hub.handle_daemon_rpc(RpcRequest {
        id: "s1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TTKK1/studio-a",
            "from_chat_id": task_chat_a.id,
            "to": "bot:TTKK1/video-b",
            "thread_key": "ep01-khach-duong",
            "body": "Question from task_chat_a",
            "nudge": true,
        }),
    });
    assert!(s1.ok, "{:?}", s1.error);
    let m1 = s1.result.unwrap();
    let m1_id = m1["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(m1["mail"]["from_chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    bridge.take_cmds();

    let r1 = hub.handle_daemon_rpc(RpcRequest {
        id: "r1".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": m1_id,
            "from": "bot:TTKK1/video-b",
            "from_chat_id": chat_b.id,
            "body": "Answer from chat_b",
            "nudge": true,
        }),
    });
    assert!(r1.ok, "{:?}", r1.error);
    let rv1 = r1.result.unwrap();
    let r1_id = rv1["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(rv1["mail"]["to_chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    assert_eq!(rv1["mail"]["from_chat_id"].as_str(), Some(chat_b.id.as_str()));
    assert_eq!(rv1["delivery"]["status"].as_str(), Some("pushed"));
    assert_eq!(rv1["delivery"]["pane_id"].as_u64(), Some(pane_a));
    assert_eq!(eng.db.list_chats(&bot_a.id, false).unwrap().len(), chats_a_before);
    let mail_file_a = tern_bot::headless::mail_file_path(&paths.bot_home("studio-a"), &r1_id);
    assert!(mail_file_a.is_file(), "expected mail file at {}", mail_file_a.display());
    let cmds1 = bridge.take_cmds();
    assert_eq!(cmds1.len(), 1);
    assert!(matches!(&cmds1[0], UiCommandOp::SendToPane { pane_id, .. } if *pane_id == pane_a));

    // Case 4: Bidirectional follow-up -> Bot A replies to Bot B's reply -> routes back to chat_b!
    let r2 = hub.handle_daemon_rpc(RpcRequest {
        id: "r2".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": r1_id,
            "from": "bot:TTKK1/studio-a",
            "from_chat_id": task_chat_a.id,
            "body": "Follow-up back to chat_b",
            "nudge": true,
        }),
    });
    assert!(r2.ok, "{:?}", r2.error);
    let rv2 = r2.result.unwrap();
    assert_eq!(rv2["mail"]["to_chat_id"].as_str(), Some(chat_b.id.as_str()));
    assert_eq!(rv2["delivery"]["status"].as_str(), Some("pushed"));
    assert_eq!(rv2["delivery"]["pane_id"].as_u64(), Some(pane_b));
    bridge.take_cmds();

    // Case 2: GUI Open Working -> Idle -> queued_busy then flush pushes directly to task_chat_a's pane.
    hub.apply_fleet_snapshot(make_fleet(
        "TTKK1",
        vec![(
            "bot:studio-a".into(),
            FleetPane {
                id: pane_a,
                title: "agy".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("working".into()),
                busy: true,
                ..Default::default()
            },
        )],
    ));
    let r_busy = hub.handle_daemon_rpc(RpcRequest {
        id: "rb".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": m1_id,
            "from": "bot:TTKK1/video-b",
            "from_chat_id": chat_b.id,
            "body": "Reply while A is busy",
            "nudge": true,
        }),
    });
    let r_busy_v = r_busy.result.unwrap();
    assert_eq!(r_busy_v["delivery"]["status"].as_str(), Some("queued_busy"));
    assert_eq!(r_busy_v["delivery"]["pane_id"].as_u64(), Some(pane_a));
    bridge.take_cmds();

    hub.apply_fleet_snapshot(make_fleet(
        "TTKK1",
        vec![(
            "bot:studio-a".into(),
            FleetPane {
                id: pane_a,
                title: "agy".into(),
                is_agent: true,
                agent_kind: Some("agy".into()),
                agent_state: Some("idle".into()),
                ..Default::default()
            },
        )],
    ));
    hub.flush_pending_wakes();
    let cmds_flush = bridge.take_cmds();
    assert_eq!(cmds_flush.len(), 1);
    assert!(matches!(&cmds_flush[0], UiCommandOp::SendToPane { pane_id, .. } if *pane_id == pane_a));
    assert_eq!(eng.db.list_chats(&bot_a.id, false).unwrap().len(), chats_a_before);

    // Case 3: Closed chat -> headless-first resumes task_chat_a (no new chat created).
    eng.db.clear_closed_pane_id(pane_a).unwrap();
    hub.apply_fleet_snapshot(make_fleet("TTKK1", vec![]));
    spawned.lock().unwrap().clear();
    let r_hl = hub.handle_daemon_rpc(RpcRequest {
        id: "rhl".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": m1_id,
            "from": "bot:TTKK1/video-b",
            "from_chat_id": chat_b.id,
            "body": "Reply while A is closed",
            "nudge": true,
        }),
    });
    let r_hl_v = r_hl.result.unwrap();
    assert_eq!(r_hl_v["delivery"]["status"].as_str(), Some("headless_started"));
    assert_eq!(r_hl_v["delivery"]["chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    assert_eq!(spawned.lock().unwrap().len(), 1);
    assert_eq!(spawned.lock().unwrap()[0].1, task_chat_a.id);
    assert_eq!(eng.db.list_chats(&bot_a.id, false).unwrap().len(), chats_a_before);
    let _ = eng.db.mark_wakes_delivered(&[r_hl_v["mail"]["id"].as_str().unwrap().to_string()], "test", true);

    // Case 5: DM reply thread_key flip (dm:<host>/studio-a -> dm:<host>/video-b).
    let s_dm = hub.handle_daemon_rpc(RpcRequest {
        id: "sdm".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TTKK1/studio-a",
            "from_chat_id": task_chat_a.id,
            "to": "bot:TTKK1/video-b",
            "body": "DM without explicit thread",
        }),
    });
    let dm_id = s_dm.result.as_ref().unwrap()["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        s_dm.result.as_ref().unwrap()["mail"]["thread_key"].as_str(),
        Some("dm:ttkk1/studio-a")
    );
    let r_dm = hub.handle_daemon_rpc(RpcRequest {
        id: "rdm".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": dm_id,
            "from": "bot:TTKK1/video-b",
            "from_chat_id": chat_b.id,
            "body": "DM reply",
        }),
    });
    let r_dm_v = r_dm.result.unwrap();
    assert_eq!(r_dm_v["mail"]["to_chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    assert_eq!(r_dm_v["mail"]["thread_key"].as_str(), Some("dm:ttkk1/video-b"));

    // Case 8: Bot B uses mail send (without reply_to_id) on same thread -> infers to_chat_id = task_chat_a.
    spawned.lock().unwrap().clear();
    let s_inf = hub.handle_daemon_rpc(RpcRequest {
        id: "sinf".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TTKK1/video-b",
            "from_chat_id": chat_b.id,
            "to": "bot:TTKK1/studio-a",
            "thread_key": "ep01-khach-duong",
            "body": "Direct send reply on same thread",
            "nudge": true,
        }),
    });
    let s_inf_v = s_inf.result.unwrap();
    assert_eq!(s_inf_v["mail"]["to_chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    assert_eq!(s_inf_v["delivery"]["chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    let _ = eng.db.mark_wakes_delivered(&[s_inf_v["mail"]["id"].as_str().unwrap().to_string()], "test", true);

    // Case 9: Low-20-bit TERN_PANE resolution (4855443931267207 & 0xFFFFF == 7).
    eng.db
        .update_chat_pane(&task_chat_a.id, Some("bot:studio-a"), Some(pane_a), Some("open"))
        .unwrap();
    let s_low = hub.handle_daemon_rpc(RpcRequest {
        id: "slow".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TTKK1/studio-a",
            "from_pane_id": pane_a & 0xF_FFFF,
            "to": "bot:TTKK1/video-b",
            "body": "From low20 pane id",
        }),
    });
    assert!(s_low.ok, "{:?}", s_low.error);
    assert_eq!(
        s_low.result.unwrap()["mail"]["from_chat_id"].as_str(),
        Some(task_chat_a.id.as_str())
    );

    // Case 6: Deleted/Closed target chat falls back cleanly to thread_key resolution.
    eng.db.set_chat_status(&task_chat_a.id, "closed", None).unwrap();
    spawned.lock().unwrap().clear();
    let r_fb = hub.handle_daemon_rpc(RpcRequest {
        id: "rfb".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": m1_id,
            "from": "bot:TTKK1/video-b",
            "body": "Fallback after task_chat_a closed",
            "nudge": true,
        }),
    });
    assert!(r_fb.ok, "{:?}", r_fb.error);
    let r_fb_v = r_fb.result.unwrap();
    assert_eq!(r_fb_v["delivery"]["status"].as_str(), Some("headless_started"));
    assert_ne!(r_fb_v["delivery"]["chat_id"].as_str(), Some(task_chat_a.id.as_str()));
    assert_eq!(r_fb_v["delivery"]["thread_key"].as_str(), Some("ep01-khach-duong"));

    // Case 7: Cross-host reply preserves from_chat_id -> to_chat_id.
    struct CaptureRemote(Arc<Mutex<Vec<(String, serde_json::Value)>>>);
    impl HostTransport for CaptureRemote {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(&self, method: &str, params: serde_json::Value, _t: Duration) -> Result<serde_json::Value, String> {
            self.0.lock().unwrap().push((method.into(), params.clone()));
            match method {
                "mail.send" => Ok(json!({
                    "mail": {
                        "id": "msg_rem_chat_reply",
                        "from_addr": params["from"],
                        "from_chat_id": params["from_chat_id"],
                        "to_addr": params["to"],
                        "to_chat_id": params["to_chat_id"],
                        "msg_type": "reply",
                        "body": params["body"],
                        "thread_key": params["thread_key"],
                    }
                })),
                "bots.list_chats" => Ok(json!({
                    "chats": [{
                        "id": "chat_remote_a",
                        "bot_id": "b_rem",
                        "kind": "task",
                        "title": "Remote A Task",
                        "agent": "agy",
                        "status": "open",
                    }]
                })),
                "bots.run_headless_turn" => Ok(json!({ "ok": true, "started": true, "pid": 9001 })),
                _ => Ok(json!({ "ok": true })),
            }
        }
    }
    let rem_calls = Arc::new(Mutex::new(Vec::new()));
    hub.register_transport("devmain", Arc::new(CaptureRemote(Arc::clone(&rem_calls))));
    let incoming_rem = eng
        .handle_rpc(RpcRequest {
            id: "ir1".into(),
            method: "mail.send".into(),
            params: json!({
                "from": "bot:devmain/alpha",
                "from_chat_id": "chat_remote_a",
                "to": "bot:TTKK1/video-b",
                "thread_key": "cross-topic",
                "body": "Cross-host question",
            }),
        })
        .result
        .unwrap();
    let incoming_rem_id = incoming_rem["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(incoming_rem["mail"]["from_chat_id"].as_str(), Some("chat_remote_a"));

    let r_xh = hub.handle_daemon_rpc(RpcRequest {
        id: "rxh".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": incoming_rem_id,
            "from": "bot:TTKK1/video-b",
            "from_chat_id": chat_b.id,
            "body": "Cross-host reply to chat_remote_a",
            "nudge": true,
        }),
    });
    assert!(r_xh.ok, "{:?}", r_xh.error);
    let r_xh_v = r_xh.result.unwrap();
    assert_eq!(r_xh_v["delivery"]["status"].as_str(), Some("headless_started"));
    assert_eq!(r_xh_v["delivery"]["chat_id"].as_str(), Some("chat_remote_a"));
    let calls = rem_calls.lock().unwrap();
    let fwd_send = calls
        .iter()
        .find(|(m, _)| m == "mail.send")
        .map(|(_, p)| p)
        .expect("expected forwarded mail.send");
    assert_eq!(fwd_send["to_chat_id"].as_str(), Some("chat_remote_a"));
    assert_eq!(fwd_send["from_chat_id"].as_str(), Some(chat_b.id.as_str()));
    let run_hl = calls
        .iter()
        .find(|(m, _)| m == "bots.run_headless_turn")
        .map(|(_, p)| p)
        .expect("expected remote bots.run_headless_turn");
    assert_eq!(run_hl["chat_id"].as_str(), Some("chat_remote_a"));
    drop(calls);

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn spoke_ttkk1_and_spoke_ttkk2_communicate_and_reply_to_exact_chat_via_hub_relay() {
    struct EngineTransport(Arc<LocalEngine>);
    impl HostTransport for EngineTransport {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(
            &self,
            method: &str,
            params: serde_json::Value,
            _t: Duration,
        ) -> Result<serde_json::Value, String> {
            let resp = self.0.handle_rpc(RpcRequest {
                id: "relay".into(),
                method: method.into(),
                params,
            });
            if resp.ok {
                Ok(resp.result.unwrap_or(serde_json::Value::Null))
            } else {
                let e = resp.error.unwrap();
                Err(format!("{}: {}", e.code, e.message))
            }
        }
    }

    let p_spoke1 = temp_paths("spoke_ttkk1");
    let p_spoke2 = temp_paths("spoke_ttkk2");
    let p_hub = temp_paths("central_hub");

    let eng1 = Arc::new(LocalEngine::open(p_spoke1.clone()).unwrap());
    eng1.set_local_host_name("TTKK1");
    create_bot(&eng1, "TTKK1", "studio", "Studio", BotRole::WorkerBot);
    let bot1 = eng1.db.get_bot_by_slug("studio").unwrap().unwrap();
    let task_chat_a = eng1
        .db
        .create_thread_chat(
            &bot1.id,
            "task",
            "Task Scene 08",
            "agy",
            Some("bot:studio".into()),
            None,
            Some("conv-spoke1-a-1234"),
        )
        .unwrap();
    let pane_a: u64 = 4855443931267299;
    eng1.db
        .update_chat_pane(&task_chat_a.id, Some("bot:studio"), Some(pane_a), Some("open"))
        .unwrap();
    let spoke1_hub = Arc::new(Hub::new(Arc::clone(&eng1)));

    let eng2 = Arc::new(LocalEngine::open(p_spoke2.clone()).unwrap());
    eng2.set_local_host_name("TTKK2");
    let spoke2_spawned = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    let s2c = Arc::clone(&spoke2_spawned);
    eng2.set_headless_spawner(Some(Arc::new(move |slug, chat_id, thread| {
        s2c.lock()
            .unwrap()
            .push((slug.into(), chat_id.into(), thread.into()));
        Ok(8888)
    })));
    create_bot(&eng2, "TTKK2", "render", "Render", BotRole::WorkerBot);
    let bot2 = eng2.db.get_bot_by_slug("render").unwrap().unwrap();
    let chat_b = eng2
        .db
        .create_thread_chat(
            &bot2.id,
            "task",
            "Render Task",
            "agy",
            Some("bot:render".into()),
            None,
            Some("conv-spoke2-b-5678"),
        )
        .unwrap();
    let spoke2_hub = Arc::new(Hub::new(Arc::clone(&eng2)));

    let eng_hub = Arc::new(LocalEngine::open(p_hub.clone()).unwrap());
    eng_hub.set_local_host_name("TT-PC-2");
    for (hname, hid) in [("TTKK1", 10u64), ("TTKK2", 11u64)] {
        eng_hub
            .db
            .upsert_remote_host(
                hname,
                Some("mock"),
                Some(hid),
                tern_bot_proto::HostTransportKind::Ssh,
                "connected",
            )
            .unwrap();
        eng_hub.db.set_remote_host_enabled(hname, true).unwrap();
    }
    let central_hub = Arc::new(Hub::new(Arc::clone(&eng_hub)));
    let bridge = spawn_mock_bridge(&central_hub, 9901);
    central_hub.register_transport("TTKK1", Arc::new(EngineTransport(Arc::clone(&eng1))));
    central_hub.register_transport("TTKK2", Arc::new(EngineTransport(Arc::clone(&eng2))));
    central_hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                ..Default::default()
            },
            FleetHost {
                id: 10,
                name: "TTKK1".into(),
                kind: "remote".into(),
                state: "connected".into(),
                ..Default::default()
            },
            FleetHost {
                id: 11,
                name: "TTKK2".into(),
                kind: "remote".into(),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        sessions: vec![tern_bot_proto::FleetSession {
            id: 100,
            host_id: 10,
            host_name: "TTKK1".into(),
            host_kind: "remote".into(),
            name: "bot:studio".into(),
            tabs: vec![tern_bot_proto::FleetTab {
                id: 200,
                title: "Task Scene 08".into(),
                panes: vec![FleetPane {
                    id: pane_a,
                    title: "agy".into(),
                    is_agent: true,
                    agent_kind: Some("agy".into()),
                    agent_state: Some("idle".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    bridge.take_cmds();

    // Step A: TTKK1/studio sends to TTKK2/render (TTKK1 has no route to TTKK2 -> queued_hub_relay).
    let s1 = spoke1_hub.handle_daemon_rpc(RpcRequest {
        id: "sp1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TTKK1/studio",
            "from_chat_id": task_chat_a.id,
            "to": "bot:TTKK2/render",
            "thread_key": "scene-08",
            "body": "Render frame 42 please",
            "nudge": true,
        }),
    });
    assert!(s1.ok, "{:?}", s1.error);
    let s1_v = s1.result.unwrap();
    let outbox1_id = s1_v["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(s1_v["delivery"]["status"].as_str(), Some("queued_hub_relay"));
    assert_eq!(s1_v["mail"]["wake_state"].as_str(), Some("pending"));

    // spoke1's own flush MUST leave the outbox mail untouched (0 attempts).
    spoke1_hub.flush_pending_wakes();
    let outbox1_after = eng1.db.get_mail(&outbox1_id).unwrap().unwrap();
    assert_eq!(outbox1_after.wake_state.as_deref(), Some("pending"));
    assert_eq!(outbox1_after.wake_attempts, 0);

    // Step B: central_hub syncs TTKK1, relays to TTKK2, and starts headless on TTKK2/render.
    central_hub.sync_remote_host("TTKK1").unwrap();
    let deadline_b = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline_b {
        if !spoke2_spawned.lock().unwrap().is_empty()
            && eng1.db.get_mail(&outbox1_id).unwrap().unwrap().delivery_id.as_deref()
                == Some("relay:TTKK2")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let outbox1_relayed = eng1.db.get_mail(&outbox1_id).unwrap().unwrap();
    assert_eq!(outbox1_relayed.delivery_id.as_deref(), Some("relay:TTKK2"));
    assert_eq!(spoke2_spawned.lock().unwrap().len(), 1);
    assert_eq!(spoke2_spawned.lock().unwrap()[0].0, "render");

    let inbox2 = eng2
        .db
        .check_inbox("bot:TTKK2/render", &[], None, 10)
        .unwrap();
    assert_eq!(inbox2.len(), 1);
    let msg_on_spoke2 = &inbox2[0];
    assert_eq!(msg_on_spoke2.from_chat_id.as_deref(), Some(task_chat_a.id.as_str()));

    // Step C: TTKK2/render replies to TTKK1/studio (TTKK2 has no route to TTKK1 -> queued_hub_relay).
    let chats_a_before = eng1.db.list_chats(&bot1.id, false).unwrap().len();
    let r2 = spoke2_hub.handle_daemon_rpc(RpcRequest {
        id: "sp2".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": msg_on_spoke2.id,
            "from": "bot:TTKK2/render",
            "from_chat_id": chat_b.id,
            "body": "Frame 42 rendered ok",
            "nudge": true,
        }),
    });
    assert!(r2.ok, "{:?}", r2.error);
    let r2_v = r2.result.unwrap();
    let outbox2_id = r2_v["mail"]["id"].as_str().unwrap().to_string();
    assert_eq!(r2_v["delivery"]["status"].as_str(), Some("queued_hub_relay"));
    assert_eq!(r2_v["mail"]["to_chat_id"].as_str(), Some(task_chat_a.id.as_str()));

    spoke2_hub.flush_pending_wakes();
    let outbox2_after = eng2.db.get_mail(&outbox2_id).unwrap().unwrap();
    assert_eq!(outbox2_after.wake_state.as_deref(), Some("pending"));
    assert_eq!(outbox2_after.wake_attempts, 0);

    // Step D: central_hub syncs TTKK2, relays reply to TTKK1, pushes directly into pane_a!
    central_hub.sync_remote_host("TTKK2").unwrap();
    let deadline_d = Instant::now() + Duration::from_secs(3);
    let mut pushed_to_a = false;
    while Instant::now() < deadline_d {
        let cmds = bridge.take_cmds();
        if cmds
            .iter()
            .any(|c| matches!(c, UiCommandOp::SendToPane { pane_id, .. } if *pane_id == pane_a))
        {
            pushed_to_a = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(pushed_to_a, "expected central_hub to push TTKK2's reply straight into TTKK1 pane_a");
    let outbox2_relayed = eng2.db.get_mail(&outbox2_id).unwrap().unwrap();
    assert_eq!(outbox2_relayed.delivery_id.as_deref(), Some("relay:TTKK1"));
    assert_eq!(eng1.db.list_chats(&bot1.id, false).unwrap().len(), chats_a_before);

    let reply_on_spoke1 = eng1
        .db
        .list_pending_wakes(Some("bot:TTKK1/studio"), None, 5, 10)
        .unwrap();
    let _ = reply_on_spoke1;
    let found_reply = eng1
        .db
        .check_inbox("bot:TTKK1/studio", &["reply".into()], None, 10)
        .unwrap();
    // Delivered reply is already acked on push, so verify via raw SQLite query.
    let conn = rusqlite::Connection::open(p_spoke1.db_path()).unwrap();
    let (to_cid, from_cid): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT to_chat_id, from_chat_id FROM mail_messages WHERE to_addr = 'bot:TTKK1/studio' AND msg_type = 'reply' ORDER BY created_at DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(to_cid.as_deref(), Some(task_chat_a.id.as_str()));
    assert_eq!(from_cid.as_deref(), Some(chat_b.id.as_str()));
    let _ = found_reply;

    drop(spoke1_hub);
    drop(spoke2_hub);
    drop(central_hub);
    let _ = std::fs::remove_dir_all(&p_spoke1.root);
    let _ = std::fs::remove_dir_all(&p_spoke2.root);
    let _ = std::fs::remove_dir_all(&p_hub.root);
}

#[test]
fn observer_subscriber_does_not_masquerade_as_window_bridge() {
    let paths = temp_paths("obs_no_ui");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("devmain");
    create_bot(&eng, "devmain", "studio-hub", "Studio Hub", BotRole::WorkerBot);
    create_bot(&eng, "devmain", "core-config", "Core Config", BotRole::WorkerBot);
    let studio = eng.db.get_bot_by_slug("studio-hub").unwrap().unwrap();
    let studio_chat = eng
        .db
        .create_thread_chat(
            &studio.id,
            "thread",
            "Studio Hard Cutover",
            "agy",
            Some("bot:studio-hub".into()),
            Some("tailscale-acl-baseline-20261231"),
            None,
        )
        .unwrap();
    let pane_id = 4_925_812_246_577_200u64;
    eng.db
        .update_chat_pane(&studio_chat.id, Some("bot:studio-hub"), Some(pane_id), Some("open"))
        .unwrap();

    let spawn_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sh_bg = Arc::clone(&spawn_hits);
    eng.set_headless_spawner(Some(Arc::new(move |_s, _c, _t| {
        sh_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(5555)
    })));
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let obs_rx = hub.add_observer_subscriber();
    assert!(hub.has_any_subscriber());
    assert!(!hub.has_bridge_subscriber());

    hub.broadcast_snapshot();
    match obs_rx.recv_timeout(Duration::from_secs(1)) {
        Ok(HubToBridge::BotsSnapshot { .. }) => {}
        other => panic!("expected BotsSnapshot for observer, got {other:?}"),
    }

    let ui_err = hub
        .execute_ui_command(
            UiCommandOp::ClosePane { pane_id },
            Duration::from_secs(1),
        )
        .unwrap_err();
    assert!(
        ui_err.starts_with("no_window_bridge"),
        "expected no_window_bridge, got {ui_err}"
    );
    assert!(
        obs_rx.try_recv().is_err(),
        "observer must not receive UiCommand messages"
    );

    let orig_mail = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "bot:devmain/studio-hub".into(),
            from_chat_id: Some(studio_chat.id.clone()),
            to_addr: "bot:devmain/core-config".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "Tailscale ACL baseline".into(),
            body: "Handover".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("tailscale-acl-baseline-20261231".into()),
            wake_state: None,
            wake_mode: None,
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();

    for mode in ["auto", "headless"] {
        let t0 = Instant::now();
        let resp = hub.handle_daemon_rpc(RpcRequest {
            id: format!("rep_{mode}"),
            method: "hub.mail_reply".into(),
            params: json!({
                "id": orig_mail.id,
                "from": "bot:devmain/core-config",
                "body": format!("Ack ({mode})"),
                "nudge": true,
                "wake_mode": mode,
            }),
        });
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "mail_reply ({mode}) took too long: {:?}",
            t0.elapsed()
        );
        assert!(resp.ok, "mail_reply ({mode}) failed: {:?}", resp.error);
        let val = resp.result.unwrap();
        assert_eq!(
            val["delivery"]["status"].as_str(),
            Some("queued_no_bridge"),
            "unexpected delivery status for {mode}: {val}"
        );
        assert_eq!(
            val["delivery"]["mode"].as_str(),
            Some("queued"),
            "unexpected delivery mode for {mode}: {val}"
        );
        let reply_id = val["mail"]["id"].as_str().unwrap();
        let stored = eng.db.get_mail(reply_id).unwrap().unwrap();
        assert_eq!(stored.wake_state.as_deref(), Some("pending"));
        assert_eq!(stored.wake_attempts, 0);
    }

    while let Ok(msg) = obs_rx.try_recv() {
        assert!(
            !matches!(msg, HubToBridge::UiCommand(_)),
            "observer received unexpected UiCommand: {msg:?}"
        );
    }

    let auto_r = eng.handle_rpc(RpcRequest {
        id: "mk_auto".into(),
        method: "auto.create".into(),
        params: json!({
            "slug": "core-config",
            "name": "daily-fleet-config-check",
            "trigger_kind": "once",
            "trigger_spec": { "in": "1h" },
            "target_chat_mode": "new",
            "prompt": "Check fleet",
        }),
    });
    assert!(auto_r.ok);
    let auto: tern_bot_proto::AutomationSummary =
        serde_json::from_value(auto_r.result.unwrap()["automation"].clone()).unwrap();
    tern_bot::scheduler::execute_automation_now(&hub, &hub.scheduler_state, &auto).unwrap();
    assert_eq!(
        spawn_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "new-chat automation with observer attached must run headless"
    );

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn shift_left_mail_contract_cli_defaults_validation_and_cross_host_cleanup() {
    let paths = temp_paths("shift_left_mail");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let _ = create_bot(&eng, "TT-PC-2", "orch", "Orch", BotRole::Orchestrator);

    // 1. CLI wake-by-default, legacy --nudge alias, and --no-wake opt-out.
    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let run_cli = |args: &[&str]| -> serde_json::Value {
        let out = std::process::Command::new(bin)
            .env("TERN_BOT_DATA_DIR", &paths.root)
            .args(args)
            .output()
            .expect("spawn tern-bot cli");
        assert!(
            out.status.success(),
            "cli {:?} failed: stdout={} stderr={}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("valid cli json")
    };

    // Default mail send wakes (wake_state = pending).
    let def_v = run_cli(&[
        "mail", "send", "--to", "orch", "--from", "owner", "--body", "Wake by default", "--json",
    ]);
    assert_eq!(def_v["mail"]["to_addr"].as_str(), Some("bot:TT-PC-2/orch"));
    assert_eq!(def_v["mail"]["wake_state"].as_str(), Some("pending"));

    // Legacy --nudge flag still accepted as alias.
    let nud_v = run_cli(&[
        "mail", "send", "--to", "TT-PC-2/orch", "--from", "owner", "--body", "Alias nudge", "--nudge", "--json",
    ]);
    assert_eq!(nud_v["mail"]["to_addr"].as_str(), Some("bot:TT-PC-2/orch"));
    assert_eq!(nud_v["mail"]["wake_state"].as_str(), Some("pending"));

    // --no-wake stores passively with wake_mode = passive & wake_state = null.
    let nw_v = run_cli(&[
        "mail", "send", "--to", "bot:TT-PC-2/orch", "--from", "owner", "--body", "FYI passive", "--no-wake", "--json",
    ]);
    assert_eq!(nw_v["mail"]["wake_state"].as_str(), None);
    assert_eq!(nw_v["mail"]["wake_mode"].as_str(), Some("passive"));

    // Hub raw RPC with nudge=false returns explicit stored_passive_no_wake receipt.
    let pas_r = hub.handle_daemon_rpc(RpcRequest {
        id: "pas1".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "owner",
            "to": "TT-PC-2/orch",
            "body": "Passive via hub",
            "nudge": false,
        }),
    });
    assert!(pas_r.ok, "{:?}", pas_r.error);
    let pas_v = pas_r.result.unwrap();
    assert_eq!(pas_v["delivery"]["status"].as_str(), Some("stored_passive_no_wake"));
    assert_eq!(pas_v["mail"]["wake_state"].as_str(), None);
    assert_eq!(pas_v["mail"]["wake_mode"].as_str(), Some("passive"));

    // 2. Fail-closed recipient validation leaves DB row count unchanged.
    let before_cnt = eng.db.list_bot_mails("bot:TT-PC-2/orch", "bot:local/orch", 100).unwrap().len();
    for bad_to in [
        "phim-truong-dxs-ghost",
        "bot:TT-PC-2/ghost",
        "auto:auto_123",
        "group:grp_123",
        "item:42",
    ] {
        let r = hub.handle_daemon_rpc(RpcRequest {
            id: format!("bad_{bad_to}"),
            method: "hub.mail_send".into(),
            params: json!({ "from": "owner", "to": bad_to, "body": "Should fail" }),
        });
        assert!(!r.ok, "expected failure for recipient '{bad_to}': {r:?}");
    }
    let after_cnt = eng.db.list_bot_mails("bot:TT-PC-2/orch", "bot:local/orch", 100).unwrap().len();
    assert_eq!(before_cnt, after_cnt);

    // 3. Reply guard rejects auto:/group:/item: senders and envelope omits Reply hint for auto:*.
    for (src, msg_type) in [("auto:auto_1", "automation"), ("group:grp_1", "group_mention"), ("item:9", "item")] {
        let m = eng
            .db
            .send_mail(tern_bot::db::mail::NewMailInput {
                from_addr: src.into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/orch".into(),
                to_chat_id: None,
                run_id: None,
                dispatch_id: None,
                item_id: None,
                msg_type: msg_type.into(),
                subject: "Sys".into(),
                body: "Trigger".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("home".into()),
                wake_state: None,
                wake_mode: None,
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();
        let rep = hub.handle_daemon_rpc(RpcRequest {
            id: format!("rep_{src}"),
            method: "hub.mail_reply".into(),
            params: json!({ "id": m.id, "from": "bot:TT-PC-2/orch", "body": "No!" }),
        });
        assert!(!rep.ok, "expected reply rejection for '{src}': {rep:?}");
        if src.starts_with("auto:") {
            let env = tern_bot::headless::format_wake_envelope(&[m], "TT-PC-2/orch");
            assert!(!env.contains("mail reply"), "auto envelope must omit mail reply hint: {env}");
        }
    }

    // 4. Cross-host hub.mail_reply marks origin DB copy acked + relayed after remote forward.
    struct OkRemote;
    impl HostTransport for OkRemote {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(&self, method: &str, _params: serde_json::Value, _timeout: Duration) -> Result<serde_json::Value, String> {
            match method {
                "mail.send" => Ok(json!({
                    "mail": {
                        "id": "msg_remote_rep_1",
                        "from_addr": "bot:TT-PC-2/orch",
                        "to_addr": "bot:REMOTE1/peer",
                        "msg_type": "reply",
                        "subject": "Re: Hi",
                        "body": "ok",
                        "thread_key": "dm:tt-pc-2/orch",
                        "created_at": 1
                    }
                })),
                _ => Ok(json!({})),
            }
        }
    }
    hub.register_transport("REMOTE1", Arc::new(OkRemote));
    let incoming_xh = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "bot:REMOTE1/peer".into(),
            from_chat_id: Some("chat_peer_1".into()),
            to_addr: "bot:TT-PC-2/orch".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "Hi".into(),
            body: "Hello cross-host".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("dm:remote1/peer".into()),
            wake_state: None,
            wake_mode: None,
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    let xh_rep = hub.handle_daemon_rpc(RpcRequest {
        id: "xh_rep_1".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": incoming_xh.id,
            "from": "bot:TT-PC-2/orch",
            "body": "Got it",
            "nudge": false,
        }),
    });
    assert!(xh_rep.ok, "{:?}", xh_rep.error);
    let xh_val = xh_rep.result.unwrap();
    let local_rep_id = xh_val["mail"]["id"].as_str().unwrap();
    let stored_rep = eng.db.get_mail(local_rep_id).unwrap().unwrap();
    assert_eq!(stored_rep.wake_state.as_deref(), Some("relayed"));
    assert!(stored_rep.acked_at.is_some());
    assert_eq!(xh_val["delivery"]["status"].as_str(), Some("stored_passive_no_wake"));

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn mail_badges_snapshot_overhead_lazy_fetch_wake_retry_and_ack() {
    let paths = temp_paths("mail_badges_lazy");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    for i in 0..30 {
        let _ = create_bot(&eng, "TT-PC-2", &format!("bot-{i}"), &format!("Bot {i}"), BotRole::WorkerBot);
    }
    let body_1k = "x".repeat(1024);
    for i in 0..250 {
        let target = format!("bot:TT-PC-2/bot-{}", i % 30);
        let _ = eng.db.send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: target,
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: if i % 5 == 0 { "automation" } else { "note" }.into(),
            subject: format!("Mail {i}"),
            body: body_1k.clone(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: if i % 10 == 0 { Some("failed".into()) } else { None },
            wake_mode: if i % 5 == 0 { None } else { Some("passive".into()) },
            urgency: tern_bot_proto::MailUrgency::Normal,
        });
    }

    // Measure GROUP BY aggregation speed (< 5 ms target, typically < 1 ms).
    let t0 = Instant::now();
    let badges = eng.db.count_mail_badges_by_bot().unwrap();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(!badges.is_empty());
    assert!(elapsed_ms < 50.0, "badge query unexpectedly slow: {elapsed_ms:.2} ms");

    // Verify snapshot payload delta stays tiny (< 1.5 KB for 30 bots with nonzero counts).
    let snap_with = hub.build_bots_snapshot();
    let bytes_with = serde_json::to_vec(&snap_with).unwrap().len();
    let mut snap_zero = snap_with.clone();
    for b in &mut snap_zero.bots {
        b.unread_mail_count = 0;
        b.failed_mail_count = 0;
    }
    let bytes_zero = serde_json::to_vec(&snap_zero).unwrap().len();
    let delta = bytes_with.saturating_sub(bytes_zero);
    assert!(delta < 1536, "BotsSnapshot mail badge delta too large: {delta} B");

    // Failed mail retry resets wake_attempts = 0, and BotAckMail clears unread badge.
    let retry_bot = "TT-PC-2/bot-0";
    let failed_mail = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: format!("bot:{retry_bot}"),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "Retry me".into(),
            body: "Failed previously".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: Some("failed".into()),
            wake_mode: Some("auto".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    for _ in 0..5 {
        let _ = eng.db.set_mail_wake_state(&failed_mail.id, "pending", None, None);
        let _ = eng.db.claim_pending_wakes(&[failed_mail.id.clone()]);
        let _ = eng.db.requeue_or_fail_wakes(&[failed_mail.id.clone()], "timeout", 5);
    }
    assert_eq!(eng.db.get_mail(&failed_mail.id).unwrap().unwrap().wake_attempts, 5);
    assert_eq!(eng.db.get_mail(&failed_mail.id).unwrap().unwrap().wake_state.as_deref(), Some("failed"));

    let rx = hub.add_observer_subscriber();
    hub.handle_bridge_msg(BridgeToHub::BotRequestMail {
        bot_ref: retry_bot.into(),
        limit: Some(20),
    });
    let mut got_mail = false;
    while let Ok(msg) = rx.recv_timeout(Duration::from_millis(500)) {
        if let HubToBridge::BotMail { bot_ref, messages } = msg {
            assert_eq!(bot_ref, retry_bot);
            assert!(messages.iter().any(|m| m.id == failed_mail.id));
            got_mail = true;
            break;
        }
    }
    assert!(got_mail, "expected HubToBridge::BotMail response");

    hub.handle_bridge_msg(BridgeToHub::BotWakeMail {
        bot_ref: retry_bot.into(),
        mail_id: failed_mail.id.clone(),
        wake_mode: Some("auto".into()),
    });
    let armed = eng.db.get_mail(&failed_mail.id).unwrap().unwrap();
    assert_eq!(armed.wake_attempts, 0, "BotWakeMail must reset wake_attempts");
    assert_eq!(armed.wake_state.as_deref(), Some("pending"));
    assert_eq!(armed.wake_error, None);

    hub.handle_bridge_msg(BridgeToHub::BotAckMail {
        bot_ref: retry_bot.into(),
        mail_id: failed_mail.id.clone(),
    });
    let acked = eng.db.get_mail(&failed_mail.id).unwrap().unwrap();
    assert!(acked.acked_at.is_some());
    assert_eq!(acked.wake_state.as_deref(), Some("delivered"));

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn passive_fyi_piggybacks_on_next_wake_and_acks_only_on_success() {
    let paths = temp_paths("passive_piggyback");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let home_chat_id = create_bot(&eng, "TT-PC-2", "pbot", "PBot", BotRole::WorkerBot);

    let pane_id = 4242u64;
    eng.db
        .update_chat_pane(&home_chat_id, Some("bot:pbot"), Some(pane_id), Some("open"))
        .unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:pbot".into(),
            FleetPane {
                id: pane_id,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                status: Some("read".into()),
                busy: false,
                ..Default::default()
            },
        )],
    ));

    // Seed 1 passive FYI note.
    let fyi = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "bot:TT-PC-2/sender".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/pbot".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "FYI".into(),
            body: "Cluster 5-lane ready".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: None,
            wake_mode: Some("passive".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();

    // 1. Failing bridge must NOT ack the passive FYI note.
    let (fail_sub_id, rx_fail) = hub.register_subscriber(true);
    let hub_weak = Arc::downgrade(&hub);
    let fail_thread = std::thread::spawn(move || {
        while let Ok(msg) = rx_fail.recv() {
            if let HubToBridge::UiCommand(cmd) = msg {
                if let Some(h) = hub_weak.upgrade() {
                    h.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: cmd.id,
                        ok: false,
                        pane_id: None,
                        session_id: None,
                        output: None,
                        error: Some("pane_busy_fail".into()),
                    }));
                } else {
                    break;
                }
            }
        }
    });
    let r_fail = hub.handle_daemon_rpc(RpcRequest {
        id: "w_fail".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "owner",
            "to": "bot:TT-PC-2/pbot",
            "body": "Urgent task 1",
            "nudge": true,
            "wake_mode": "gui",
        }),
    });
    assert!(r_fail.ok);
    hub.remove_subscriber(fail_sub_id);
    let _ = fail_thread.join();
    assert!(
        eng.db.get_mail(&fyi.id).unwrap().unwrap().acked_at.is_none(),
        "failed delivery must keep passive FYI unacked"
    );

    // 2. Successful push injects [Passive FYI (1): ...], writes mail file, and acks FYI.
    let bridge = spawn_mock_bridge(&hub, pane_id);
    let r_ok = hub.handle_daemon_rpc(RpcRequest {
        id: "w_ok".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "owner",
            "to": "bot:TT-PC-2/pbot",
            "body": "Urgent task 2",
            "nudge": true,
        }),
    });
    assert!(r_ok.ok, "{:?}", r_ok.error);
    let cmds = bridge.take_cmds();
    let pushed_text = cmds
        .iter()
        .find_map(|c| match c {
            UiCommandOp::SendToPane { text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("expected SendToPane push");
    assert!(
        pushed_text.contains("[Passive FYI (1):") && pushed_text.contains(&fyi.id) && pushed_text.contains(&format!("runtime/mail/{}.md", fyi.id)),
        "passive digest missing from prompt: {pushed_text}"
    );
    let disk_path = eng.paths.bot_home("pbot").join("runtime").join("mail").join(format!("{}.md", fyi.id));
    assert!(disk_path.is_file(), "expected passive FYI mail file at {}", disk_path.display());
    assert!(
        eng.db.get_mail(&fyi.id).unwrap().unwrap().acked_at.is_some(),
        "successful delivery must ack piggybacked passive FYI"
    );

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn shift_left_wake_architecture_invariants() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let read_prod = |rel: &str| -> String {
        let raw = std::fs::read_to_string(manifest_dir.join(rel))
            .unwrap_or_else(|e| panic!("failed to read {rel}: {e}"))
            .replace("\r\n", "\n");
        raw.split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(&raw)
            .to_string()
    };

    // 1. tern_headless.rs must delegate turn payload prep and delivery ack to headless.rs SSOT.
    let tern_hl = read_prod("src/tern_headless.rs");
    assert!(
        tern_hl.contains("prepare_headless_turn_payload("),
        "tern_headless.rs must call prepare_headless_turn_payload("
    );
    assert!(
        tern_hl.contains("complete_headless_turn_delivery("),
        "tern_headless.rs must call complete_headless_turn_delivery("
    );
    assert!(
        !tern_hl.contains("format_wake_envelope("),
        "tern_headless.rs must not bypass prepare_headless_turn_payload by calling format_wake_envelope("
    );
    assert!(
        !tern_hl.contains("mark_wakes_delivered("),
        "tern_headless.rs must not bypass complete_headless_turn_delivery by calling mark_wakes_delivered("
    );
    assert!(
        !tern_hl.contains("const LEASE_HEARTBEAT_INTERVAL"),
        "tern_headless.rs must import LEASE_HEARTBEAT_INTERVAL from headless.rs instead of re-declaring it"
    );

    // 2. headless.rs must own the shared constants and SSOT helpers.
    let hl = read_prod("src/headless.rs");
    assert!(
        hl.contains("pub const LEASE_HEARTBEAT_INTERVAL"),
        "headless.rs must define pub const LEASE_HEARTBEAT_INTERVAL"
    );
    assert!(
        hl.contains("fn prepare_headless_turn_payload("),
        "headless.rs must define prepare_headless_turn_payload("
    );
    assert!(
        hl.contains("fn complete_headless_turn_delivery("),
        "headless.rs must define complete_headless_turn_delivery("
    );

    // 3. hub.rs must funnel wake prompt construction through passive-FYI-aware helpers.
    let hub = read_prod("src/hub.rs");
    assert!(
        hub.contains("fn build_claimed_wake_prompt_with_passive("),
        "hub.rs must define fn build_claimed_wake_prompt_with_passive("
    );
    let hub_fmt_count = hub.matches("format_wake_envelope(").count();
    assert!(
        hub_fmt_count <= 2,
        "hub.rs has {hub_fmt_count} format_wake_envelope( calls in production code (expected <= 2: deliver_bot_wake and build_claimed_wake_prompt_with_passive)"
    );

    // 4. db/mail.rs must expose only the safe active_chat_ids-aware recover_stale_in_flight_wakes.
    let mail_db = read_prod("src/db/mail.rs");
    let sig_start = mail_db
        .find("fn recover_stale_in_flight_wakes(")
        .expect("db/mail.rs must define fn recover_stale_in_flight_wakes(");
    let sig_end = mail_db[sig_start..]
        .find(')')
        .map(|off| sig_start + off)
        .expect("missing closing paren on recover_stale_in_flight_wakes");
    let sig = &mail_db[sig_start..=sig_end];
    assert!(
        sig.contains("active_chat_ids"),
        "recover_stale_in_flight_wakes signature must require active_chat_ids, got: {sig}"
    );
    assert!(
        !mail_db.contains("recover_stale_in_flight_wakes_excluding"),
        "db/mail.rs must not keep duplicate recover_stale_in_flight_wakes_excluding"
    );

    // 5. plugin/ui/ov_bots.luau must label passive FYI neutrally, not as 'Chưa wake (passive)'.
    let ov_bots = std::fs::read_to_string(manifest_dir.join("../../plugin/ui/ov_bots.luau"))
        .expect("failed to read plugin/ui/ov_bots.luau");
    assert!(
        !ov_bots.contains("Chưa wake (passive)"),
        "ov_bots.luau must not use misleading 'Chưa wake (passive)' label"
    );
    assert!(
        ov_bots.contains("FYI (không wake)") && ov_bots.contains("\"ov-badge total\""),
        "ov_bots.luau must render passive FYI with 'FYI (không wake)' and neutral 'ov-badge total'"
    );

    // 6. Defect #3 SSOT: all mail wake/urgency resolution funnels through LocalEngine::resolve_mail_urgency
    //    (which delegates to resolve_mail_wake_requested), and CLI mail commands forward `"no_wake"` & `"urgency"`.
    let hub_get_nudge = hub.matches(".get(\"nudge\")").count();
    let hub_resolve = hub.matches("resolve_mail_urgency(").count();
    assert_eq!(
        hub_get_nudge, 0,
        "hub.rs must not read .get(\"nudge\") directly (found {hub_get_nudge}); use LocalEngine::resolve_mail_urgency("
    );
    assert!(
        hub_resolve >= 2,
        "hub.rs must call LocalEngine::resolve_mail_urgency( in both hub.mail_send and hub.mail_reply (found {hub_resolve})"
    );
    let eng_rs = read_prod("src/engine.rs");
    let eng_get_nudge = eng_rs.matches(".get(\"nudge\")").count();
    let eng_resolve_urg = eng_rs.matches("resolve_mail_urgency(").count();
    let eng_resolve_wake = eng_rs.matches("resolve_mail_wake_requested(").count();
    assert_eq!(
        eng_get_nudge, 1,
        "engine.rs must only read .get(\"nudge\") inside resolve_mail_wake_requested (found {eng_get_nudge})"
    );
    assert!(
        eng_resolve_urg >= 2,
        "engine.rs must call resolve_mail_urgency( in mail.send and mail.reply (found {eng_resolve_urg})"
    );
    assert!(
        eng_resolve_wake >= 2,
        "engine.rs must define resolve_mail_wake_requested( and delegate to it from resolve_mail_urgency (found {eng_resolve_wake})"
    );
    let main_rs = read_prod("src/main.rs");
    let no_wake_forwards = main_rs.matches("\"no_wake\": no_wake").count();
    let urgency_forwards = main_rs.matches("\"urgency\": urgency").count();
    assert!(
        no_wake_forwards >= 3 && urgency_forwards >= 3,
        "main.rs must forward no_wake and urgency in send/ask/reply (no_wake={no_wake_forwards}, urgency={urgency_forwards})"
    );
}

#[test]
fn flush_pending_wakes_and_open_chat_drain_piggyback_and_ack_passive_fyi() {
    let paths = temp_paths("flush_drain_passive");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let home_chat_id = create_bot(&eng, "TT-PC-2", "pflush", "PFlush", BotRole::WorkerBot);

    let pane_id = 4301u64;
    eng.db
        .update_chat_pane(&home_chat_id, Some("bot:pflush"), Some(pane_id), Some("open"))
        .unwrap();
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "bot:pflush".into(),
            FleetPane {
                id: pane_id,
                title: "omp".into(),
                is_agent: true,
                agent_kind: Some("omp".into()),
                agent_state: Some("idle".into()),
                status: Some("read".into()),
                busy: false,
                ..Default::default()
            },
        )],
    ));
    let bridge = spawn_mock_bridge(&hub, 9601);

    let seed_passive = |body: &str| {
        eng.db
            .send_mail(tern_bot::db::mail::NewMailInput {
                from_addr: "bot:TT-PC-2/sender".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/pflush".into(),
                to_chat_id: None,
                run_id: None,
                dispatch_id: None,
                item_id: None,
                msg_type: "note".into(),
                subject: "FYI".into(),
                body: body.into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("home".into()),
                wake_state: None,
                wake_mode: Some("passive".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap()
    };

    // Case A: flush_pending_wakes -> idle pane push.
    let fyi1 = seed_passive("Passive note A");
    eng.db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/pflush".into(),
            to_chat_id: Some(home_chat_id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "Wake A".into(),
            body: "Task A".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    hub.flush_pending_wakes();
    let cmds_a = bridge.take_cmds();
    let pushed_a = cmds_a
        .iter()
        .find_map(|c| match c {
            UiCommandOp::SendToPane { text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("Case A expected SendToPane");
    assert!(
        pushed_a.contains("[Passive FYI (1):") && pushed_a.contains(&fyi1.id),
        "Case A missing passive FYI digest: {pushed_a}"
    );
    assert!(
        eng.db.get_mail(&fyi1.id).unwrap().unwrap().acked_at.is_some(),
        "Case A must ack passive FYI after successful push"
    );

    // Case B: flush_pending_wakes -> GUI open (pane closed, fleet populated with another session).
    hub.apply_fleet_snapshot(make_fleet(
        "TT-PC-2",
        vec![(
            "unrelated".into(),
            FleetPane {
                id: 9999,
                title: "shell".into(),
                is_agent: false,
                ..Default::default()
            },
        )],
    ));
    let fyi2 = seed_passive("Passive note B");
    eng.db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/pflush".into(),
            to_chat_id: Some(home_chat_id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "Wake B".into(),
            body: "Task B".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("gui".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    hub.flush_pending_wakes();
    let cmds_b = bridge.take_cmds();
    let opened_b = cmds_b
        .iter()
        .find_map(|c| match c {
            UiCommandOp::OpenBotChat {
                initial_prompt: Some(p),
                ..
            } => Some(p.clone()),
            _ => None,
        })
        .expect("Case B expected OpenBotChat with initial_prompt");
    assert!(
        opened_b.contains("[Passive FYI (1):") && opened_b.contains(&fyi2.id),
        "Case B missing passive FYI digest: {opened_b}"
    );
    assert!(
        eng.db.get_mail(&fyi2.id).unwrap().unwrap().acked_at.is_some(),
        "Case B must ack passive FYI after successful GUI open"
    );

    // Case C: BotOpenChat wake drain on thread item:99.
    let fyi3 = seed_passive("Passive note C");
    eng.db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/pflush".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: Some(99),
            msg_type: "note".into(),
            subject: "Wake C".into(),
            body: "Task C".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("item:99".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("gui".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    hub.handle_bridge_msg(BridgeToHub::BotOpenChat {
        bot_ref: "TT-PC-2/pflush".into(),
        chat_id: None,
        thread_key: Some("item:99".into()),
        title: Some("Item #99".into()),
        new_chat: false,
        agent: None,
    });
    let cmds_c = bridge.take_cmds();
    let opened_c = cmds_c
        .iter()
        .find_map(|c| match c {
            UiCommandOp::OpenBotChat {
                initial_prompt: Some(p),
                ..
            } => Some(p.clone()),
            _ => None,
        })
        .expect("Case C expected OpenBotChat with initial_prompt");
    assert!(
        opened_c.contains("[Passive FYI (1):") && opened_c.contains(&fyi3.id),
        "Case C missing passive FYI digest: {opened_c}"
    );
    assert!(
        eng.db.get_mail(&fyi3.id).unwrap().unwrap().acked_at.is_some(),
        "Case C must ack passive FYI after successful BotOpenChat drain"
    );

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn hub_recover_stale_wakes_protects_live_headless_lock_and_recovers_dead_lock() {
    let paths = temp_paths("hub_recover_lock");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let _home = create_bot(&eng, "TT-PC-2", "rbot", "RBot", BotRole::WorkerBot);
    let bot = eng.db.get_bot_by_slug("rbot").unwrap().unwrap();
    let live_chat = eng
        .db
        .create_thread_chat(&bot.id, "thread", "Live", "omp", Some("bot:rbot".into()), Some("item:10"), None)
        .unwrap();
    let dead_chat = eng
        .db
        .create_thread_chat(&bot.id, "thread", "Dead", "omp", Some("bot:rbot".into()), Some("item:11"), None)
        .unwrap();

    let bot_home = eng.paths.bot_home(&bot.slug);
    let hl_dir = tern_bot::headless::headless_dir(&bot_home);
    std::fs::create_dir_all(&hl_dir).unwrap();
    let live_lock = tern_bot::headless::HeadlessLockInfo {
        pid: std::process::id(),
        child_pid: None,
        tern_pane_id: None,
        tern_session_name: None,
        started_at: tern_bot::paths::now_unix_ms(),
        agent: "omp".into(),
        thread_key: "item:10".into(),
    };
    let dead_lock = tern_bot::headless::HeadlessLockInfo {
        pid: 999_999_999,
        child_pid: None,
        tern_pane_id: None,
        tern_session_name: None,
        started_at: tern_bot::paths::now_unix_ms(),
        agent: "omp".into(),
        thread_key: "item:11".into(),
    };
    std::fs::write(
        tern_bot::headless::headless_lock_path(&bot_home, &live_chat.id),
        serde_json::to_string(&live_lock).unwrap(),
    )
    .unwrap();
    std::fs::write(
        tern_bot::headless::headless_lock_path(&bot_home, &dead_chat.id),
        serde_json::to_string(&dead_lock).unwrap(),
    )
    .unwrap();

    let m_live = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/rbot".into(),
            to_chat_id: Some(live_chat.id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: Some(10),
            msg_type: "note".into(),
            subject: "Live".into(),
            body: "running".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("item:10".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("headless".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    let m_dead = eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/rbot".into(),
            to_chat_id: Some(dead_chat.id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: Some(11),
            msg_type: "note".into(),
            subject: "Dead".into(),
            body: "crashed".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("item:11".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("headless".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    eng.db
        .claim_pending_wakes(&[m_live.id.clone(), m_dead.id.clone()])
        .unwrap();
    let old_ts = tern_bot::paths::now_unix_ms() - tern_bot::headless::STALE_IN_FLIGHT_MS - 60_000;
    {
        let conn = rusqlite::Connection::open(paths.db_path()).unwrap();
        conn.execute("UPDATE mail_messages SET leased_at = ?1", [old_ts])
            .unwrap();
    }

    let recovered = hub.recover_stale_wakes();
    assert_eq!(recovered, 1);
    assert_eq!(
        eng.db.get_mail(&m_live.id).unwrap().unwrap().wake_state.as_deref(),
        Some("in_flight")
    );
    assert_eq!(
        eng.db.get_mail(&m_dead.id).unwrap().unwrap().wake_state.as_deref(),
        Some("pending")
    );

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn hub_mail_wake_resolution_protects_against_legacy_cli_downgrade() {
    let paths = temp_paths("legacy_cli_wake");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let _ = create_bot(&eng, "TT-PC-2", "sender-bot", "Sender", BotRole::WorkerBot);
    let _ = create_bot(&eng, "TT-PC-2", "target-bot", "Target", BotRole::WorkerBot);

    // 1. Legacy CLI payload (`nudge: false, wake_mode: "auto"`, no `no_wake`) MUST still wake.
    let leg_r = hub.handle_daemon_rpc(RpcRequest {
        id: "leg_send".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TT-PC-2/sender-bot",
            "to": "bot:TT-PC-2/target-bot",
            "body": "Legacy CLI send",
            "nudge": false,
            "wake_mode": "auto",
        }),
    });
    assert!(leg_r.ok, "{:?}", leg_r.error);
    let leg_v = leg_r.result.unwrap();
    let leg_id = leg_v["mail"]["id"].as_str().unwrap();
    let leg_mail = eng.db.get_mail(leg_id).unwrap().unwrap();
    assert_eq!(
        leg_mail.wake_state.as_deref(),
        Some("pending"),
        "legacy cli nudge=false with wake_mode=auto must wake: {leg_v}"
    );
    assert_ne!(
        leg_v["delivery"]["status"].as_str(),
        Some("stored_passive_no_wake")
    );

    // 2. Explicit passive (`no_wake: true, wake_mode: "passive"`) stays passive.
    let exp_r = hub.handle_daemon_rpc(RpcRequest {
        id: "exp_passive".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TT-PC-2/sender-bot",
            "to": "bot:TT-PC-2/target-bot",
            "body": "Explicit passive FYI",
            "no_wake": true,
            "nudge": false,
            "wake_mode": "passive",
        }),
    });
    assert!(exp_r.ok, "{:?}", exp_r.error);
    let exp_v = exp_r.result.unwrap();
    assert_eq!(exp_v["delivery"]["status"].as_str(), Some("stored_passive_no_wake"));
    let exp_mail = eng.db.get_mail(exp_v["mail"]["id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(exp_mail.wake_state.as_deref(), None);
    assert_eq!(exp_mail.wake_mode.as_deref(), Some("passive"));

    // 3. Raw RPC omitting nudge/no_wake/wake_mode wakes by default.
    let def_r = hub.handle_daemon_rpc(RpcRequest {
        id: "def_send".into(),
        method: "hub.mail_send".into(),
        params: json!({
            "from": "bot:TT-PC-2/sender-bot",
            "to": "bot:TT-PC-2/target-bot",
            "body": "Default wake RPC",
        }),
    });
    assert!(def_r.ok, "{:?}", def_r.error);
    let def_v = def_r.result.unwrap();
    let def_mail = eng.db.get_mail(def_v["mail"]["id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(def_mail.wake_state.as_deref(), Some("pending"));

    // 4. hub.mail_reply with legacy CLI (`nudge: false, wake_mode: "auto"`) wakes sender;
    //    omitting flags also wakes sender; explicit `no_wake: true` stays passive;
    //    raw RPC `nudge: false` (no wake_mode) stays passive.
    let orig = eng.db.get_mail(leg_id).unwrap().unwrap();
    let leg_rep = hub.handle_daemon_rpc(RpcRequest {
        id: "leg_rep".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": orig.id,
            "from": "bot:TT-PC-2/target-bot",
            "body": "Legacy reply",
            "nudge": false,
            "wake_mode": "auto",
        }),
    });
    assert!(leg_rep.ok, "{:?}", leg_rep.error);
    let leg_rep_v = leg_rep.result.unwrap();
    assert_ne!(
        leg_rep_v["delivery"]["status"].as_str(),
        Some("stored_passive_no_wake")
    );
    assert_eq!(
        eng.db.get_mail(leg_rep_v["mail"]["id"].as_str().unwrap()).unwrap().unwrap().wake_state.as_deref(),
        Some("pending")
    );

    let def_rep = hub.handle_daemon_rpc(RpcRequest {
        id: "def_rep".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": orig.id,
            "from": "bot:TT-PC-2/target-bot",
            "body": "Default wake reply",
        }),
    });
    assert!(def_rep.ok, "{:?}", def_rep.error);
    let def_rep_v = def_rep.result.unwrap();
    assert_eq!(
        eng.db.get_mail(def_rep_v["mail"]["id"].as_str().unwrap()).unwrap().unwrap().wake_state.as_deref(),
        Some("pending")
    );

    let pas_rep = hub.handle_daemon_rpc(RpcRequest {
        id: "pas_rep".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": orig.id,
            "from": "bot:TT-PC-2/target-bot",
            "body": "Raw passive reply",
            "nudge": false,
        }),
    });
    assert!(pas_rep.ok, "{:?}", pas_rep.error);
    let pas_rep_v = pas_rep.result.unwrap();
    assert_eq!(pas_rep_v["delivery"]["status"].as_str(), Some("stored_passive_no_wake"));

    let nw_rep = hub.handle_daemon_rpc(RpcRequest {
        id: "nw_rep".into(),
        method: "hub.mail_reply".into(),
        params: json!({
            "id": orig.id,
            "from": "bot:TT-PC-2/target-bot",
            "body": "No wake reply",
            "no_wake": true,
            "wake_mode": "auto",
        }),
    });
    assert!(nw_rep.ok, "{:?}", nw_rep.error);
    let nw_rep_v = nw_rep.result.unwrap();
    assert_eq!(nw_rep_v["delivery"]["status"].as_str(), Some("stored_passive_no_wake"));

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn sync_bundle_unchanged_reuses_cache_and_refetches_on_change_disable_or_race() {
    type Hook = Arc<dyn Fn(&str, &serde_json::Value) + Send + Sync>;
    struct ForwardHost {
        eng: Arc<LocalEngine>,
        methods: Arc<Mutex<Vec<String>>>,
        sync_params: Arc<Mutex<Vec<serde_json::Value>>>,
        hook: Arc<Mutex<Option<Hook>>>,
    }
    impl HostTransport for ForwardHost {
        fn transport_kind(&self) -> tern_bot_proto::HostTransportKind {
            tern_bot_proto::HostTransportKind::Ssh
        }
        fn is_online(&self) -> bool {
            true
        }
        fn call(
            &self,
            method: &str,
            params: serde_json::Value,
            _t: Duration,
        ) -> Result<serde_json::Value, String> {
            self.methods.lock().unwrap().push(method.to_string());
            if method == "host.sync_bundle" {
                self.sync_params.lock().unwrap().push(params.clone());
            }
            if let Some(hook) = self.hook.lock().unwrap().clone() {
                hook(method, &params);
            }
            let r = self.eng.handle_rpc(RpcRequest {
                id: "rt".into(),
                method: method.into(),
                params,
            });
            if r.ok {
                Ok(r.result.unwrap_or(serde_json::Value::Null))
            } else {
                let e = r.error.unwrap();
                Err(format!("{}: {}", e.code, e.message))
            }
        }
    }

    let local_paths = temp_paths("sync_rev_local");
    let remote_paths = temp_paths("sync_rev_remote");
    let remote_eng = Arc::new(LocalEngine::open(remote_paths.clone()).unwrap());
    remote_eng.set_local_host_name("TTKK1");
    create_bot(&remote_eng, "TTKK1", "studio", "Studio", BotRole::WorkerBot);

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    local_eng
        .db
        .upsert_remote_host(
            "TTKK1",
            Some("mock"),
            Some(5),
            tern_bot_proto::HostTransportKind::Ssh,
            "connected",
        )
        .unwrap();
    local_eng.db.set_remote_host_enabled("TTKK1", true).unwrap();
    let hub = Arc::new(Hub::new(Arc::clone(&local_eng)));
    hub.apply_fleet_snapshot(FleetSnapshot {
        hosts: vec![
            FleetHost {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                ..Default::default()
            },
            FleetHost {
                id: 5,
                name: "TTKK1".into(),
                kind: "remote".into(),
                address: Some("mock".into()),
                state: "connected".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    let methods = Arc::new(Mutex::new(Vec::new()));
    let sync_params = Arc::new(Mutex::new(Vec::new()));
    let hook_slot: Arc<Mutex<Option<Hook>>> = Arc::new(Mutex::new(None));
    let transport: Arc<dyn HostTransport> = Arc::new(ForwardHost {
        eng: Arc::clone(&remote_eng),
        methods: Arc::clone(&methods),
        sync_params: Arc::clone(&sync_params),
        hook: Arc::clone(&hook_slot),
    });
    hub.register_transport("TTKK1", Arc::clone(&transport));

    hub.sync_remote_host("TTKK1").unwrap();
    assert_eq!(sync_params.lock().unwrap().len(), 1);
    assert!(sync_params.lock().unwrap()[0].get("known_rev").unwrap().is_null());
    let snap = hub.build_bots_snapshot();
    assert!(snap.bots.iter().any(|b| b.slug == "studio" && b.host_name == "TTKK1"));

    remote_eng
        .db
        .send_mail(tern_bot::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "owner".into(),
            to_chat_id: None,
            run_id: None,
            dispatch_id: None,
            item_id: None,
            msg_type: "note".into(),
            subject: "".into(),
            body: "pending wake".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        })
        .unwrap();
    hub.sync_remote_host("TTKK1").unwrap();
    assert_eq!(sync_params.lock().unwrap().len(), 2);
    let rev1 = sync_params.lock().unwrap()[1]
        .get("known_rev")
        .and_then(serde_json::Value::as_str)
        .expect("second sync must send known_rev")
        .to_string();
    let snap = hub.build_bots_snapshot();
    assert!(
        snap.bots.iter().any(|b| b.slug == "studio"),
        "unchanged reply must keep cached bots"
    );
    let flush_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < flush_deadline
        && !methods
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "mail.pending_wakes")
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        methods
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "mail.pending_wakes"),
        "pending_wakes from unchanged reply must reach flush_pending_wakes"
    );

    create_bot(&remote_eng, "TTKK1", "render", "Render", BotRole::WorkerBot);
    hub.sync_remote_host("TTKK1").unwrap();
    assert_eq!(sync_params.lock().unwrap().len(), 3);
    assert_eq!(
        sync_params.lock().unwrap()[2]["known_rev"].as_str(),
        Some(rev1.as_str())
    );
    let snap = hub.build_bots_snapshot();
    assert!(
        snap.bots.iter().any(|b| b.slug == "render"),
        "changed payload must replace cache"
    );

    hub.set_host_enabled("TTKK1", false).unwrap();
    assert!(hub.build_bots_snapshot().bots.is_empty());
    hub.engine.db.set_remote_host_enabled("TTKK1", true).unwrap();
    hub.register_transport("TTKK1", Arc::clone(&transport));
    hub.sync_remote_host("TTKK1").unwrap();
    assert_eq!(sync_params.lock().unwrap().len(), 4);
    assert!(sync_params.lock().unwrap()[3].get("known_rev").unwrap().is_null());
    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.bots.len(), 2);

    let hub_weak = Arc::downgrade(&hub);
    let fired = Arc::new(Mutex::new(false));
    let fired_bg = Arc::clone(&fired);
    *hook_slot.lock().unwrap() = Some(Arc::new(move |method, params| {
        if method == "host.sync_bundle"
            && params
                .get("known_rev")
                .and_then(serde_json::Value::as_str)
                .is_some()
            && !*fired_bg.lock().unwrap()
        {
            *fired_bg.lock().unwrap() = true;
            if let Some(h) = hub_weak.upgrade() {
                h.clear_remote_cache_disabled("TTKK1");
            }
        }
    }));
    let before = sync_params.lock().unwrap().len();
    hub.sync_remote_host("TTKK1").unwrap();
    let after = sync_params.lock().unwrap().len();
    assert_eq!(after, before + 2, "race must trigger one full refetch");
    assert!(
        sync_params.lock().unwrap()[after - 1]
            .get("known_rev")
            .and_then(serde_json::Value::as_str)
            .is_none(),
        "full refetch must not send known_rev"
    );
    let snap = hub.build_bots_snapshot();
    assert_eq!(snap.bots.len(), 2, "full refetch must restore cached bots");
    assert!(snap.hosts.iter().any(|h| h.host_name == "TTKK1" && h.online));
    *hook_slot.lock().unwrap() = None;

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn rtt_only_change_does_not_rebroadcast_snapshot() {
    let paths = temp_paths("rtt_dedup");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let rx = hub.add_observer_subscriber();
    let fleet = |rtt: f64| FleetSnapshot {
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
                rtt_ms: Some(rtt),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    hub.apply_fleet_snapshot(fleet(10.0));
    match rx.recv_timeout(Duration::from_secs(1)).expect("initial snapshot") {
        HubToBridge::BotsSnapshot { snapshot } => {
            assert_eq!(snapshot.hosts[1].rtt_ms, Some(10.0));
        }
        other => panic!("expected BotsSnapshot, got {other:?}"),
    }

    hub.apply_fleet_snapshot(fleet(25.0));
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "rtt-only change must not rebroadcast"
    );

    create_bot(&eng, "TT-PC-2", "orch", "Orch", BotRole::Orchestrator);
    hub.broadcast_snapshot();
    match rx.recv_timeout(Duration::from_secs(1)).expect("real change snapshot") {
        HubToBridge::BotsSnapshot { snapshot } => {
            assert_eq!(
                snapshot.hosts[1].rtt_ms,
                Some(25.0),
                "rtt must still be sent in payload"
            );
            assert!(snapshot.bots.iter().any(|b| b.slug == "orch"));
        }
        other => panic!("expected BotsSnapshot, got {other:?}"),
    }

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn serve_stdio_wake_pending_is_reannounced_after_throttle() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let paths = temp_paths("stdio_wake_throttle");
    paths.ensure_base_dirs().unwrap();
    {
        let eng = LocalEngine::open(paths.clone()).unwrap();
        eng.set_local_host_name("TTKK1");
        create_bot(&eng, "TTKK1", "studio", "Studio", BotRole::WorkerBot);
    }

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir")
        .arg(&paths.root)
        .arg("serve-stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });

    let writer = LocalEngine::open(paths.clone()).unwrap();
    writer.set_local_host_name("TTKK1");
    let send = |body: &str| {
        writer
            .db
            .send_mail(tern_bot::db::mail::NewMailInput {
                from_addr: "owner".into(),
                from_chat_id: None,
                to_addr: "bot:TTKK1/studio".into(),
                to_chat_id: None,
                run_id: None,
                dispatch_id: None,
                item_id: None,
                msg_type: "note".into(),
                subject: "".into(),
                body: body.into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("home".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("auto".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();
    };
    let wait_wake = |timeout: Duration| -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match rx.recv_timeout(remaining) {
                Ok(line) => {
                    if line.contains(r#""event":"wake_pending""#) {
                        return true;
                    }
                }
                Err(_) => return false,
            }
        }
    };

    send("first wake");
    assert!(wait_wake(Duration::from_secs(3)), "first wake_pending not announced");
    std::thread::sleep(Duration::from_millis(100));
    send("second wake");
    let t0 = Instant::now();
    assert!(
        wait_wake(Duration::from_millis(1300)),
        "second wake_pending must be announced within 1.3s of commit"
    );
    assert!(
        t0.elapsed() < Duration::from_millis(1300),
        "second wake took {:?}",
        t0.elapsed()
    );

    drop(child.stdin.take());
    let _ = child.kill();
    let _ = child.wait();
    drop(writer);
    let _ = std::fs::remove_dir_all(&paths.root);
}
