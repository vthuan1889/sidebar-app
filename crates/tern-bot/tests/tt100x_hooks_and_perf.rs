use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tern_bot::engine::LocalEngine;
use tern_bot::groups::post_group_message;
use tern_bot::hub::{Hub, WakePolicy, WakeRequest};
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

    eng.db.update_chat_pane(&idle_chat, Some("bot:idle-bot"), Some(501), Some("open")).unwrap();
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
        })
        .unwrap();

    let r1 = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "busy-bot".into(),
        target_chat_id: Some(chat_id.clone()),
        mail_id: Some(m1.id.clone()),
        msg_type: "group_mention".into(),
        body: "first wake body".into(),
        policy: WakePolicy::AutoOpen,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 1,
        timeout: Duration::from_secs(5),
    });
    let r2 = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "busy-bot".into(),
        target_chat_id: Some(chat_id.clone()),
        mail_id: Some(m2.id.clone()),
        msg_type: "group_mention".into(),
        body: "second wake body".into(),
        policy: WakePolicy::AutoOpen,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 1,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(r1, "queued_busy");
    assert_eq!(r2, "queued_busy");
    assert_eq!(hub.pending_wake_count("TT-PC-2", "busy-bot"), 2);
    assert!(bridge.take_cmds().is_empty(), "must NOT push while pane is working");

    // Duplicate mail_id should be deduplicated.
    let r_dup = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "busy-bot".into(),
        target_chat_id: Some(chat_id),
        mail_id: Some(m2.id.clone()),
        msg_type: "group_mention".into(),
        body: "second wake body".into(),
        policy: WakePolicy::AutoOpen,
        ack_on_push: true,
        queue_if_waiting: true,
        hop_count: 1,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(r_dup, "queued_busy");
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
        mail_id: Some(mail_id),
        msg_type: "worker_done".into(),
        body: "duplicate".into(),
        policy: WakePolicy::NudgeIfOpen,
        ack_on_push: false,
        queue_if_waiting: true,
        hop_count: 0,
        timeout: Duration::from_secs(5),
    });
    assert_eq!(res, "skipped_acked");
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
