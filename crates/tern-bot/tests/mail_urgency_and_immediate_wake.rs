use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_bot::adapters::{LaunchOverrides, build_headless_launch_spec, build_launch_spec_with_overrides};
use tern_bot::daemon::read_daemon_endpoint;
use tern_bot::db::Db;
use tern_bot::db::mail::NewMailInput;
use tern_bot::db::migrations::apply_all;
use tern_bot::engine::LocalEngine;
use tern_bot::headless::{MAX_POINTER_BYTES, format_wake_envelope};
use tern_bot::hub::{Hub, WakeMode, WakePolicy, WakeRequest};
use tern_bot::omp_mail_bridge::ensure_extension_path;
use tern_bot::paths::{Paths, now_unix_ms};
use tern_bot_proto::{
    BotRole, BridgeToHub, CreateBotInput, FleetHost, FleetPane, FleetSession, FleetSnapshot,
    FleetTab, HubToBridge, MailMessageSummary, MailUrgency, RpcRequest, RpcResponse, UiCommandAck,
    UiCommandOp,
};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_urgency_{tag}_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    Paths { root: dir }
}

fn daemon_rpc(hub: &Arc<Hub>, method: &str, params: Value) -> RpcResponse {
    hub.handle_daemon_rpc(RpcRequest {
        id: uuid::Uuid::new_v4().to_string(),
        method: method.into(),
        params,
    })
}

fn make_bot(eng: &LocalEngine, slug: &str, agent: &str) -> (String, String) {
    let bot = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: slug.to_string(),
            slug: Some(slug.to_string()),
            purpose: "test".into(),
            template: Some("coder".into()),
            agent: Some(agent.to_string()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    (bot.id, bot.home_chat_id.unwrap())
}

fn spawn_mock_bridge(hub: &Arc<Hub>) -> Arc<Mutex<Vec<UiCommandOp>>> {
    let rx = hub.add_subscriber();
    let hub_weak = Arc::downgrade(hub);
    let cmds = Arc::new(Mutex::new(Vec::new()));
    let cmds_bg = Arc::clone(&cmds);
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            if let HubToBridge::UiCommand(cmd) = msg {
                let pane_id = match &cmd.op {
                    UiCommandOp::SendToPane { pane_id, .. } => Some(*pane_id),
                    UiCommandOp::InterruptPane { pane_id } => Some(*pane_id),
                    _ => None,
                };
                cmds_bg.lock().unwrap().push(cmd.op);
                if let Some(h) = hub_weak.upgrade() {
                    h.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: cmd.id,
                        ok: true,
                        pane_id,
                        session_id: None,
                        output: Some("ask:accepted".into()),
                        error: None,
                    }));
                } else {
                    break;
                }
            }
        }
    });
    cmds
}

fn fleet_with_pane(host_name: &str, sess: &str, pane: FleetPane) -> FleetSnapshot {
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
        sessions: vec![FleetSession {
            id: 100,
            name: sess.into(),
            host_id: 1,
            host_name: host_name.into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: true,
            busy: pane.busy,
            tabs: vec![FleetTab {
                id: 1000,
                pos: 1,
                title: pane.title.clone(),
                name: None,
                cwd: pane.cwd.clone(),
                active: true,
                busy: pane.busy,
                panes: vec![pane],
            }],
        }],
        focused_pane: None,
        focused_tab: None,
        focused_session: None,
    }
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn migration_v12_to_v13_adds_urgency_column_backfills_passive_and_index() {
    let paths = temp_paths("mig_v13");
    std::fs::create_dir_all(&paths.root).unwrap();
    let db_path = paths.db_path();
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
         INSERT INTO schema_migrations(version, applied_at) VALUES (12, 1000);
         CREATE TABLE mail_messages (
             id TEXT PRIMARY KEY,
             from_addr TEXT NOT NULL,
             from_chat_id TEXT,
             to_addr TEXT NOT NULL,
             to_chat_id TEXT,
             run_id TEXT,
             dispatch_id TEXT,
             item_id INTEGER,
             msg_type TEXT NOT NULL,
             subject TEXT NOT NULL DEFAULT '',
             body TEXT NOT NULL,
             payload_json TEXT,
             reply_to_id TEXT,
             thread_key TEXT,
             wake_state TEXT,
             wake_mode TEXT,
             wake_attempts INTEGER NOT NULL DEFAULT 0,
             wake_error TEXT,
             delivery_id TEXT,
             leased_at INTEGER,
             acked_at INTEGER,
             created_at INTEGER NOT NULL
         );
         INSERT INTO mail_messages(id, from_addr, to_addr, msg_type, body, wake_state, wake_mode, created_at)
         VALUES ('m_pass', 'bot:H/a', 'bot:H/b', 'note', 'thanks', NULL, 'passive', 100),
                ('m_norm', 'bot:H/a', 'bot:H/b', 'note', 'do work', 'pending', 'auto', 101);",
    )
    .unwrap();

    apply_all(&conn).unwrap();
    let ver: i64 = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 13);

    let pass_u: String = conn
        .query_row("SELECT urgency FROM mail_messages WHERE id='m_pass'", [], |r| r.get(0))
        .unwrap();
    let norm_u: String = conn
        .query_row("SELECT urgency FROM mail_messages WHERE id='m_norm'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pass_u, "passive");
    assert_eq!(norm_u, "normal");

    let idx_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_mail_wake_urgency'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(idx_exists, 1);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn urgency_parsing_and_fail_closed_validation() {
    for alias in ["immediate", "urgent", "wake_now", "now", "steer", "high", "URGENT"] {
        assert_eq!(MailUrgency::from_str_strict(alias).unwrap(), MailUrgency::Immediate);
    }
    assert_eq!(MailUrgency::from_str_strict("passive").unwrap(), MailUrgency::Passive);
    assert_eq!(MailUrgency::from_str_strict("normal").unwrap(), MailUrgency::Normal);
    assert_eq!(MailUrgency::from_str_strict("interrupt").unwrap(), MailUrgency::Interrupt);
    assert!(MailUrgency::from_str_strict("bogus").is_err());

    // Fail-closed conflicts
    assert!(
        LocalEngine::resolve_mail_urgency(
            &json!({ "no_wake": true, "urgent": true }),
            true,
            MailUrgency::Normal
        )
        .is_err()
    );
    assert!(
        LocalEngine::resolve_mail_urgency(
            &json!({ "wake_mode": "passive", "interrupt": true }),
            true,
            MailUrgency::Normal
        )
        .is_err()
    );
    assert!(
        LocalEngine::resolve_mail_urgency(
            &json!({ "urgency": "passive", "wake_now": true }),
            true,
            MailUrgency::Normal
        )
        .is_err()
    );
    assert!(
        LocalEngine::resolve_mail_urgency(
            &json!({ "urgency": "unknown_tier" }),
            true,
            MailUrgency::Normal
        )
        .is_err()
    );
    assert_eq!(
        LocalEngine::resolve_mail_urgency(&json!({ "urgent": true }), true, MailUrgency::Normal)
            .unwrap(),
        MailUrgency::Immediate
    );
    assert_eq!(
        LocalEngine::resolve_mail_urgency(&json!({ "interrupt": true }), true, MailUrgency::Normal)
            .unwrap(),
        MailUrgency::Interrupt
    );
    assert_eq!(
        LocalEngine::resolve_mail_urgency(&json!({ "no_wake": true }), true, MailUrgency::Immediate)
            .unwrap(),
        MailUrgency::Passive
    );
}

#[test]
fn smart_reply_defaults_and_anti_ping_pong_loop_guard() {
    let paths = temp_paths("reply_and_loop");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let _ = make_bot(&eng, "alpha", "omp");
    let _ = make_bot(&eng, "beta", "agy");

    // Question -> reply defaults to immediate
    let q = daemon_rpc(
        &hub,
        "hub.mail_send",
        json!({
            "from": "bot:TT-PC-2/alpha",
            "to": "bot:TT-PC-2/beta",
            "msg_type": "question",
            "subject": "Need timing",
            "body": "When is voice ready?",
            "thread_key": "ep01"
        }),
    );
    assert!(q.ok);
    let q_id = q.result.unwrap()["mail"]["id"].as_str().unwrap().to_string();

    let qr = daemon_rpc(
        &hub,
        "hub.mail_reply",
        json!({
            "id": q_id,
            "from": "bot:TT-PC-2/beta",
            "body": "Ready now"
        }),
    );
    assert!(qr.ok);
    assert_eq!(qr.result.unwrap()["mail"]["urgency"].as_str(), Some("immediate"));

    // Note -> reply defaults to normal, explicit --no-wake -> passive
    let n = daemon_rpc(
        &hub,
        "hub.mail_send",
        json!({
            "from": "bot:TT-PC-2/alpha",
            "to": "bot:TT-PC-2/beta",
            "msg_type": "note",
            "subject": "Update",
            "body": "FYI",
            "thread_key": "ep02"
        }),
    );
    let n_id = n.result.unwrap()["mail"]["id"].as_str().unwrap().to_string();
    let nr = daemon_rpc(
        &hub,
        "hub.mail_reply",
        json!({ "id": n_id, "from": "bot:TT-PC-2/beta", "body": "Got it" }),
    );
    assert_eq!(nr.result.unwrap()["mail"]["urgency"].as_str(), Some("normal"));

    let np = daemon_rpc(
        &hub,
        "hub.mail_reply",
        json!({ "id": n_id, "from": "bot:TT-PC-2/beta", "body": "Thanks", "no_wake": true }),
    );
    assert_eq!(np.result.unwrap()["mail"]["urgency"].as_str(), Some("passive"));

    // Anti-ping-pong loop guard: 3 bot->bot immediate mails on same thread allowed, 4th auto-downgrades to normal.
    let mut urgencies = Vec::new();
    for i in 0..4 {
        let r = daemon_rpc(
            &hub,
            "hub.mail_send",
            json!({
                "from": "bot:TT-PC-2/alpha",
                "to": "bot:TT-PC-2/beta",
                "msg_type": "note",
                "body": format!("burst {i}"),
                "thread_key": "loop_ep",
                "urgent": true
            }),
        );
        assert!(r.ok);
        urgencies.push(r.result.unwrap()["mail"]["urgency"].as_str().unwrap().to_string());
    }
    assert_eq!(urgencies, vec!["immediate", "immediate", "immediate", "normal"]);

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn hub_working_waiting_state_matrix_and_mixed_flush() {
    let paths = temp_paths("state_matrix");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let cmds = spawn_mock_bridge(&hub);
    let (_bot_id, chat_id) = make_bot(&eng, "director", "agy");

    let _ = eng.handle_rpc(RpcRequest {
        id: "bind1".into(),
        method: "bots.bind_chat_pane".into(),
        params: json!({ "chat_id": chat_id, "pane_id": 9101, "session_name": "bot:director" }),
    });

    // Seed an unacked passive note to verify mid-turn immediate pushes DO NOT bundle passive notes.
    let passive_note = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/peer".into(),
            to_addr: "bot:TT-PC-2/director".into(),
            msg_type: "note".into(),
            subject: "Passive".into(),
            body: "FYI passive should wait".into(),
            thread_key: Some("home".into()),
            wake_state: None,
            wake_mode: Some("passive".into()),
            urgency: MailUrgency::Passive,
            ..Default::default()
        })
        .unwrap();

    // 1. Working pane
    hub.apply_fleet_snapshot(fleet_with_pane(
        "TT-PC-2",
        "bot:director",
        FleetPane {
            id: 9101,
            title: "agy — director".into(),
            program: "agy".into(),
            kind: "agent".into(),
            is_agent: true,
            agent_kind: Some("agy".into()),
            agent_state: Some("working".into()),
            status: Some("working".into()),
            busy: true,
            ..Default::default()
        },
    ));

    // 1a. Working + normal -> queued_busy (0 UI cmds)
    cmds.lock().unwrap().clear();
    let m_norm = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/peer".into(),
            to_addr: "bot:TT-PC-2/director".into(),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "normal task".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    let r_norm = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "director".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m_norm.id.clone()),
        mail_summary: Some(m_norm.clone()),
        msg_type: "note".into(),
        body: "normal task".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: MailUrgency::Normal,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(3),
    });
    assert_eq!(r_norm.status, "queued_busy");
    assert!(cmds.lock().unwrap().is_empty());

    // 1b. Working + immediate -> pushed_while_working, allow_when_working=true, NO passive note bundled!
    let m_imm = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/voice".into(),
            to_addr: "bot:TT-PC-2/director".into(),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "Voice ready now".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Immediate,
            ..Default::default()
        })
        .unwrap();
    let r_imm = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "director".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m_imm.id.clone()),
        mail_summary: Some(m_imm.clone()),
        msg_type: "note".into(),
        body: "Voice ready now".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: MailUrgency::Immediate,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(3),
    });
    assert_eq!(r_imm.status, "pushed_while_working");
    {
        let recorded = cmds.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            UiCommandOp::SendToPane {
                pane_id,
                text,
                allow_when_working,
                ..
            } => {
                assert_eq!(*pane_id, 9101);
                assert!(*allow_when_working);
                assert!(text.contains("[URGENT Mail"));
                assert!(
                    !text.contains(&passive_note.id),
                    "mid-turn immediate wake must NOT bundle passive FYI notes"
                );
            }
            other => panic!("expected SendToPane, got {other:?}"),
        }
    }
    assert!(eng.db.get_mail(&passive_note.id).unwrap().unwrap().acked_at.is_none());

    // 1c. Working + interrupt -> InterruptPane then SendToPane(allow_when_working=true)
    cmds.lock().unwrap().clear();
    let m_int = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "owner".into(),
            to_addr: "bot:TT-PC-2/director".into(),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "ABORT render".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Interrupt,
            ..Default::default()
        })
        .unwrap();
    let r_int = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "director".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m_int.id.clone()),
        mail_summary: Some(m_int.clone()),
        msg_type: "note".into(),
        body: "ABORT render".into(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: MailUrgency::Interrupt,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(3),
    });
    assert_eq!(r_int.status, "pushed_while_working");
    {
        let recorded = cmds.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert!(matches!(recorded[0], UiCommandOp::InterruptPane { pane_id: 9101 }));
        assert!(matches!(
            recorded[1],
            UiCommandOp::SendToPane {
                pane_id: 9101,
                allow_when_working: true,
                ..
            }
        ));
    }

    // 1d. Mixed flush_pending_wakes while Working: delivers ONLY immediate, leaves m_norm pending!
    cmds.lock().unwrap().clear();
    let m_imm2 = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/voice".into(),
            to_addr: "bot:TT-PC-2/director".into(),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "Second urgent".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Immediate,
            ..Default::default()
        })
        .unwrap();
    hub.flush_pending_wakes();
    assert_eq!(
        eng.db.get_mail(&m_imm2.id).unwrap().unwrap().wake_state.as_deref(),
        Some("delivered")
    );
    assert_eq!(
        eng.db.get_mail(&m_norm.id).unwrap().unwrap().wake_state.as_deref(),
        Some("pending"),
        "normal mail must remain pending while pane is Working"
    );

    // 2. Waiting pane blocks ALL urgencies (normal, immediate, interrupt) with 0 UI commands!
    cmds.lock().unwrap().clear();
    hub.apply_fleet_snapshot(fleet_with_pane(
        "TT-PC-2",
        "bot:director",
        FleetPane {
            id: 9101,
            title: "agy — director".into(),
            program: "agy".into(),
            kind: "agent".into(),
            is_agent: true,
            agent_kind: Some("agy".into()),
            agent_state: Some("waiting_input".into()),
            status: Some("waiting".into()),
            busy: false,
            ..Default::default()
        },
    ));
    for urg in [MailUrgency::Normal, MailUrgency::Immediate, MailUrgency::Interrupt] {
        let mw = eng
            .db
            .send_mail(NewMailInput {
                from_addr: "owner".into(),
                to_addr: "bot:TT-PC-2/director".into(),
                to_chat_id: Some(chat_id.clone()),
                msg_type: "note".into(),
                body: "wait test".into(),
                thread_key: Some("home".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("auto".into()),
                urgency: urg,
                ..Default::default()
            })
            .unwrap();
        let rw = hub.deliver_bot_wake(WakeRequest {
            host: "TT-PC-2".into(),
            bot_slug: "director".into(),
            target_chat_id: Some(chat_id.clone()),
            thread_key: Some("home".into()),
            title: None,
            mail_id: Some(mw.id.clone()),
            mail_summary: Some(mw),
            msg_type: "note".into(),
            body: "wait test".into(),
            policy: WakePolicy::AutoOpen,
            wake_mode: WakeMode::Auto,
            urgency: urg,
            ack_on_push: true,
            hop_count: 0,
            timeout: Duration::from_secs(3),
        });
        assert_eq!(rw.status, "queued_waiting");
    }
    hub.flush_pending_wakes();
    assert!(
        cmds.lock().unwrap().is_empty(),
        "Waiting pane must NEVER receive any UI command regardless of urgency"
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn atomic_claim_race_prevents_double_delivery_with_omp_listener() {
    let paths = temp_paths("atomic_race");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let cmds = spawn_mock_bridge(&hub);
    let (_bot_id, chat_id) = make_bot(&eng, "studio", "omp");
    let _ = eng.handle_rpc(RpcRequest {
        id: "bind2".into(),
        method: "bots.bind_chat_pane".into(),
        params: json!({ "chat_id": chat_id, "pane_id": 9202, "session_name": "bot:studio" }),
    });
    hub.apply_fleet_snapshot(fleet_with_pane(
        "TT-PC-2",
        "bot:studio",
        FleetPane {
            id: 9202,
            title: "omp — studio".into(),
            program: "omp".into(),
            kind: "agent".into(),
            is_agent: true,
            agent_kind: Some("omp".into()),
            agent_state: Some("working".into()),
            status: Some("working".into()),
            busy: true,
            ..Default::default()
        },
    ));

    let hub_wait = Arc::clone(&hub);
    let chat_wait = chat_id.clone();
    let waiter = std::thread::spawn(move || {
        daemon_rpc(
            &hub_wait,
            "hub.mail_wait_immediate",
            json!({
                "bot_slug": "studio",
                "chat_id": chat_wait,
                "timeout_ms": 2000
            }),
        )
    });

    // Wait briefly for listener registration
    let deadline = Instant::now() + Duration::from_secs(1);
    while !hub.has_fresh_omp_mail_listener("studio", &chat_id) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(hub.has_fresh_omp_mail_listener("studio", &chat_id));

    let m = daemon_rpc(
        &hub,
        "hub.mail_send",
        json!({
            "from": "bot:TT-PC-2/voice",
            "to": "bot:TT-PC-2/studio",
            "to_chat_id": chat_id,
            "thread_key": "home",
            "body": "audio done",
            "urgent": true
        }),
    );
    assert!(m.ok);
    let dlv_status = m.result.as_ref().unwrap()["delivery"]["status"].as_str().unwrap().to_string();
    let mail_id = m.result.as_ref().unwrap()["mail"]["id"].as_str().unwrap().to_string();

    let wait_resp = waiter.join().unwrap();
    assert!(wait_resp.ok);
    let claimed_ids: Vec<String> = wait_resp.result.unwrap()["mail_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();

    assert!(
        matches!(dlv_status.as_str(), "pushed_direct_omp" | "already_in_flight"),
        "expected pushed_direct_omp or already_in_flight (listener won claim in <1ms), got {dlv_status}"
    );
    assert_eq!(claimed_ids, vec![mail_id.clone()]);
    assert!(
        cmds.lock().unwrap().is_empty(),
        "GUI bridge must NOT send duplicate command when OMP extension claimed the mail"
    );

    // Confirm delivery
    let conf = daemon_rpc(
        &hub,
        "hub.mail_confirm_direct_delivery",
        json!({ "mail_ids": [mail_id], "chat_id": chat_id, "ok": true, "ack": true }),
    );
    assert!(conf.ok);
    let row = eng.db.get_mail(&mail_id).unwrap().unwrap();
    assert_eq!(row.wake_state.as_deref(), Some("delivered"));
    assert_eq!(row.delivery_id.as_deref(), Some(format!("omp_ext:{chat_id}").as_str()));

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn tcp_mail_wait_immediate_same_process_cross_process_and_requeue() {
    let paths = temp_paths("tcp_wait");
    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let child = Command::new(bin)
        .args(["--data-dir", paths.root.to_str().unwrap(), "daemon"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _guard = ChildGuard(child);

    let ep = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(info) = read_daemon_endpoint(&paths) {
                break info;
            }
            assert!(Instant::now() < deadline, "daemon failed to write daemon.json");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    let rpc_tcp = |method: &str, params: Value| -> RpcResponse {
        let mut s = TcpStream::connect(&ep.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        writeln!(s, "{}", json!({ "token": ep.token })).unwrap();
        writeln!(s, "{}", json!({ "id": "r1", "method": method, "params": params })).unwrap();
        s.flush().unwrap();
        let mut r = BufReader::new(s);
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    // Create bot via daemon RPC
    let created = rpc_tcp(
        "hub.route",
        json!({
            "host": "local",
            "method": "bots.create",
            "params": { "host": "local", "name": "tcpbot", "slug": "tcpbot", "agent": "omp" }
        }),
    );
    assert!(created.ok, "bots.create failed: {:?}", created.error);
    let chat_id = created.result.unwrap()["bot"]["home_chat_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Same-process wake < 150ms
    let addr = ep.addr.clone();
    let tok = ep.token.clone();
    let cid1 = chat_id.clone();
    let t_wait = std::thread::spawn(move || {
        let mut s = TcpStream::connect(&addr).unwrap();
        writeln!(s, "{}", json!({ "token": tok })).unwrap();
        writeln!(
            s,
            "{}",
            json!({
                "id": "w1",
                "method": "hub.mail_wait_immediate",
                "params": { "bot_slug": "tcpbot", "chat_id": cid1, "timeout_ms": 3000 }
            })
        )
        .unwrap();
        s.flush().unwrap();
        let mut r = BufReader::new(s);
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str::<RpcResponse>(&line).unwrap()
    });
    std::thread::sleep(Duration::from_millis(80));
    let t0 = Instant::now();
    let send1 = rpc_tcp(
        "hub.mail_send",
        json!({
            "from": "owner",
            "to": "bot:local/tcpbot",
            "to_chat_id": chat_id,
            "body": "fast wake",
            "urgent": true
        }),
    );
    assert!(send1.ok);
    let w1 = t_wait.join().unwrap();
    let elapsed_same = t0.elapsed();
    assert!(w1.ok);
    let id1 = w1.result.unwrap()["mail_ids"][0].as_str().unwrap().to_string();
    assert!(
        elapsed_same < Duration::from_millis(150),
        "same-process wake too slow: {elapsed_same:?}"
    );

    // Failed confirm requeues cleanly back to pending
    let fail_conf = rpc_tcp(
        "hub.mail_confirm_direct_delivery",
        json!({ "mail_ids": [id1], "chat_id": chat_id, "ok": false, "error": "boom" }),
    );
    assert!(fail_conf.ok);
    assert_eq!(fail_conf.result.unwrap()["requeued"].as_u64(), Some(1));

    // Confirm delivery after re-claim
    let w1b = rpc_tcp(
        "hub.mail_wait_immediate",
        json!({ "bot_slug": "tcpbot", "chat_id": chat_id, "timeout_ms": 1000 }),
    );
    assert_eq!(w1b.result.unwrap()["mail_ids"][0].as_str(), Some(id1.as_str()));
    let ok_conf = rpc_tcp(
        "hub.mail_confirm_direct_delivery",
        json!({ "mail_ids": [id1], "chat_id": chat_id, "ok": true, "ack": true }),
    );
    assert!(ok_conf.ok);

    // 2. Cross-process direct SQLite insert wakes < 600ms
    let addr2 = ep.addr.clone();
    let tok2 = ep.token.clone();
    let cid2 = chat_id.clone();
    let t_wait2 = std::thread::spawn(move || {
        let mut s = TcpStream::connect(&addr2).unwrap();
        writeln!(s, "{}", json!({ "token": tok2 })).unwrap();
        writeln!(
            s,
            "{}",
            json!({
                "id": "w2",
                "method": "hub.mail_wait_immediate",
                "params": { "bot_slug": "tcpbot", "chat_id": cid2, "timeout_ms": 3000 }
            })
        )
        .unwrap();
        s.flush().unwrap();
        let mut r = BufReader::new(s);
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str::<RpcResponse>(&line).unwrap()
    });
    std::thread::sleep(Duration::from_millis(80));
    let t1 = Instant::now();
    let other_db = Db::open(&paths.db_path()).unwrap();
    let local_host = other_db
        .get_bot_by_slug("tcpbot")
        .unwrap()
        .unwrap()
        .host_name;
    let m_xproc = other_db
        .send_mail(NewMailInput {
            from_addr: "owner".into(),
            to_addr: format!("bot:{local_host}/tcpbot"),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "cross process urgent".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Immediate,
            ..Default::default()
        })
        .unwrap();
    let w2 = t_wait2.join().unwrap();
    let elapsed_xproc = t1.elapsed();
    let stored = other_db.get_mail(&m_xproc.id).unwrap();
    assert!(w2.ok, "w2 failed: {w2:?}");
    assert_eq!(
        w2.result.as_ref().unwrap()["mail_ids"][0].as_str(),
        Some(m_xproc.id.as_str()),
        "w2={w2:?}, elapsed={elapsed_xproc:?}, local_host={local_host}, m_xproc={m_xproc:?}, stored={stored:?}"
    );
    assert!(
        elapsed_xproc < Duration::from_millis(600),
        "cross-process wake too slow: {elapsed_xproc:?}"
    );

    let _ = rpc_tcp("daemon.shutdown", json!({}));
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn omp_mail_bridge_materialization_kill_switch_and_adapter_scoping() {
    let paths = temp_paths("ext_scope");
    let ext = ensure_extension_path(&paths).unwrap().unwrap();
    assert!(ext.is_file());
    let src = std::fs::read_to_string(&ext).unwrap();
    assert!(src.contains("hub.mail_wait_immediate"));
    assert!(src.contains("deliverAs: \"steer\""));

    let eng = LocalEngine::open(paths.clone()).unwrap();
    let bot_omp = eng
        .create_bot(CreateBotInput {
            host: "local".into(),
            name: "OmpBot".into(),
            slug: Some("ompbot".into()),
            purpose: "test".into(),
            template: Some("coder".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    let chat_omp = eng.db.get_chat(bot_omp.home_chat_id.as_deref().unwrap()).unwrap().unwrap();
    let rec_omp = eng.db.get_bot_by_slug("ompbot").unwrap().unwrap();
    let overrides = LaunchOverrides {
        omp_mail_extension_file: Some(ext.clone()),
        ..Default::default()
    };

    // Interactive OMP gets --extension <mail_bridge>
    let interactive = build_launch_spec_with_overrides(
        &rec_omp,
        &chat_omp,
        Path::new("."),
        Path::new("preamble.md"),
        &paths.root,
        None,
        &overrides,
    );
    assert!(interactive.args.iter().any(|a| a == "--extension"));
    assert!(interactive.args.iter().any(|a| a.contains("omp-mail-bridge")));

    // Headless OMP MUST NOT load mail bridge extension
    let headless = build_headless_launch_spec(
        &rec_omp,
        &chat_omp,
        Path::new("."),
        Path::new("preamble.md"),
        &paths.root,
        "hi",
        false,
        &overrides,
    )
    .unwrap();
    assert!(!headless.args.iter().any(|a| a.contains("omp-mail-bridge")));

    // Interactive AGY MUST NOT load omp mail bridge extension
    let mut agy_overrides = overrides.clone();
    agy_overrides.agent = Some("agy".into());
    let agy_spec = build_launch_spec_with_overrides(
        &rec_omp,
        &chat_omp,
        Path::new("."),
        Path::new("preamble.md"),
        &paths.root,
        None,
        &agy_overrides,
    );
    assert!(!agy_spec.args.iter().any(|a| a.contains("omp-mail-bridge")));

    // prepare_open_chat_with_options wires extension automatically for OMP
    let prep = eng.prepare_open_chat("ompbot", None, false, None, None, false).unwrap();
    match prep.op {
        UiCommandOp::OpenBotChat { args, .. } => {
            assert!(args.iter().any(|a| a.contains("omp-mail-bridge")));
        }
        other => panic!("expected OpenBotChat, got {other:?}"),
    }

    // Kill-switch check (guarded with serial env restore)
    unsafe {
        std::env::set_var("TERN_OMP_MAIL_BRIDGE_DISABLE", "1");
    }
    let disabled = ensure_extension_path(&paths).unwrap();
    unsafe {
        std::env::remove_var("TERN_OMP_MAIL_BRIDGE_DISABLE");
    }
    assert!(disabled.is_none());

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn wake_envelope_tags_and_pointer_bounds() {
    let mk = |body: &str, subj: &str, urg: &str, from: &str| MailMessageSummary {
        id: "msg_abc123def456".into(),
        from_addr: from.into(),
        to_addr: "bot:TTKK1/studio".into(),
        msg_type: "note".into(),
        subject: subj.into(),
        body: body.into(),
        thread_key: Some("ep01-very-long-thread-name-for-boundary-check".into()),
        urgency: urg.into(),
        created_at: now_unix_ms(),
        ..Default::default()
    };

    let inline_urg = format_wake_envelope(
        &[mk("Voice ready", "Ep01", "immediate", "bot:TTKK1/voice")],
        "TTKK1/studio",
    );
    assert!(inline_urg.starts_with("[URGENT Mail "));
    assert!(inline_urg.contains("--no-wake if ack only"));

    let inline_int = format_wake_envelope(
        &[mk("Stop now", "Alert", "interrupt", "owner")],
        "TTKK1/studio",
    );
    assert!(inline_int.starts_with("[INTERRUPT Mail "));

    let ptr = format_wake_envelope(
        &[mk(
            "line1\nline2\nlong body",
            "Subject tiếng Việt rất dài",
            "immediate",
            "bot:VERY-LONG-REMOTE-HOSTNAME/extremely-verbose-bot-slug-name",
        )],
        "TTKK1/studio",
    );
    assert!(ptr.is_ascii());
    assert!(!ptr.contains('\n') && !ptr.contains('\r'));
    assert!(ptr.len() <= MAX_POINTER_BYTES, "pointer exceeded budget: {} > {MAX_POINTER_BYTES}: {ptr}", ptr.len());
}

#[test]
fn ensure_mail_pending_if_unclaimed_never_clobbers_in_flight_or_delivered() {
    let paths = temp_paths("monotonic_pending");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    let (_bot_id, chat_id) = make_bot(&eng, "guardbot", "omp");
    let m = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/voice".into(),
            to_addr: "bot:TT-PC-2/guardbot".into(),
            to_chat_id: Some(chat_id),
            msg_type: "note".into(),
            body: "monotonic guard".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Immediate,
            ..Default::default()
        })
        .unwrap();

    // Unclaimed pending row stays eligible.
    assert!(eng.db.ensure_mail_pending_if_unclaimed(&m.id, Some("auto")).unwrap());

    // Once claimed (`in_flight`), guard MUST refuse to reset back to `pending`.
    let claimed = eng.db.claim_pending_wakes(&[m.id.clone()]).unwrap();
    assert_eq!(claimed.len(), 1);
    assert!(!eng.db.ensure_mail_pending_if_unclaimed(&m.id, Some("auto")).unwrap());
    assert_eq!(
        eng.db.get_mail(&m.id).unwrap().unwrap().wake_state.as_deref(),
        Some("in_flight")
    );

    // Once delivered, guard MUST refuse to reset back to `pending`.
    eng.db
        .mark_wakes_delivered(&[m.id.clone()], "omp_ext:guard", true)
        .unwrap();
    assert!(!eng.db.ensure_mail_pending_if_unclaimed(&m.id, Some("auto")).unwrap());
    assert_eq!(
        eng.db.get_mail(&m.id).unwrap().unwrap().wake_state.as_deref(),
        Some("delivered")
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn queued_busy_and_waiting_record_diagnostic_and_clear_on_claim() {
    let paths = temp_paths("queued_diag_note");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    let _cmds = spawn_mock_bridge(&hub);
    let (_bot_id, chat_id) = make_bot(&eng, "diagbot", "omp");
    let pane_id = 910_001u64;
    let _ = eng.handle_rpc(RpcRequest {
        id: "bind_diag".into(),
        method: "bots.bind_chat_pane".into(),
        params: json!({ "chat_id": chat_id, "pane_id": pane_id, "session_name": "bot:diagbot" }),
    });

    hub.apply_fleet_snapshot(fleet_with_pane(
        "TT-PC-2",
        "bot:diagbot",
        FleetPane {
            id: pane_id,
            title: "omp — diagbot".into(),
            program: "omp".into(),
            kind: "agent".into(),
            is_agent: true,
            agent_kind: Some("omp".into()),
            agent_state: Some("working".into()),
            status: Some("working".into()),
            busy: true,
            ..Default::default()
        },
    ));

    let m_busy = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/sender".into(),
            to_addr: "bot:TT-PC-2/diagbot".into(),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "wait while busy".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();

    let receipt = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "diagbot".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m_busy.id.clone()),
        mail_summary: Some(m_busy.clone()),
        msg_type: "note".into(),
        body: m_busy.body.clone(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: MailUrgency::Normal,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(3),
    });
    assert_eq!(receipt.status, "queued_busy");
    let after_busy = eng.db.get_mail(&m_busy.id).unwrap().unwrap();
    assert_eq!(after_busy.wake_state.as_deref(), Some("pending"));
    assert_eq!(after_busy.wake_attempts, 0);
    assert_eq!(
        after_busy.wake_error.as_deref(),
        Some(format!("queued_busy:pane:{pane_id}").as_str())
    );

    // Claiming clears queued_* diagnostic note.
    let claimed = eng.db.claim_pending_wakes(&[m_busy.id.clone()]).unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].wake_error, None);

    // Waiting pane records queued_waiting:pane:<pid>.
    hub.apply_fleet_snapshot(fleet_with_pane(
        "TT-PC-2",
        "bot:diagbot",
        FleetPane {
            id: pane_id,
            title: "omp — diagbot".into(),
            program: "omp".into(),
            kind: "agent".into(),
            is_agent: true,
            agent_kind: Some("omp".into()),
            agent_state: Some("waiting_input".into()),
            status: Some("waiting".into()),
            busy: false,
            ..Default::default()
        },
    ));
    let m_wait = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/sender".into(),
            to_addr: "bot:TT-PC-2/diagbot".into(),
            to_chat_id: Some(chat_id.clone()),
            msg_type: "note".into(),
            body: "wait while waiting".into(),
            thread_key: Some("home".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    let r_wait = hub.deliver_bot_wake(WakeRequest {
        host: "TT-PC-2".into(),
        bot_slug: "diagbot".into(),
        target_chat_id: Some(chat_id.clone()),
        thread_key: Some("home".into()),
        title: None,
        mail_id: Some(m_wait.id.clone()),
        mail_summary: Some(m_wait.clone()),
        msg_type: "note".into(),
        body: m_wait.body.clone(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: MailUrgency::Normal,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(3),
    });
    assert_eq!(r_wait.status, "queued_waiting");
    let after_wait = eng.db.get_mail(&m_wait.id).unwrap().unwrap();
    assert_eq!(
        after_wait.wake_error.as_deref(),
        Some(format!("queued_waiting:pane:{pane_id}").as_str())
    );

    // Real retry errors (non queued_*) are preserved across claim.
    eng.db
        .set_mail_wake_state(
            &m_wait.id,
            "pending",
            Some("auto"),
            Some("recovered_stale_in_flight"),
        )
        .unwrap();
    let claimed_wait = eng.db.claim_pending_wakes(&[m_wait.id.clone()]).unwrap();
    assert_eq!(claimed_wait.len(), 1);
    assert_eq!(
        claimed_wait[0].wake_error.as_deref(),
        Some("recovered_stale_in_flight")
    );

    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn dm_reply_from_unrelated_task_chat_does_not_hijack_thread_chat() {
    let paths = temp_paths("dm_reply_no_hijack");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TTKK1");
    let (bot_a_id, _a_home) = make_bot(&eng, "minato", "omp");
    let (bot_b_id, _b_home) = make_bot(&eng, "studio-ddk", "omp");

    let a_dm_chat = eng
        .db
        .create_thread_chat(
            &bot_a_id,
            "thread",
            "DM: ttkk1/studio-ddk",
            "omp",
            Some("bot:minato".into()),
            Some("dm:ttkk1/studio-ddk"),
            None,
        )
        .unwrap();
    let b_dm_chat = eng
        .db
        .create_thread_chat(
            &bot_b_id,
            "thread",
            "DM: ttkk1/minato",
            "omp",
            Some("bot:studio-ddk".into()),
            Some("dm:ttkk1/minato"),
            None,
        )
        .unwrap();
    let b_task_chat = eng
        .db
        .create_chat(&bot_b_id, "task", "Busy Task", "omp", Some("bot:studio-ddk".into()))
        .unwrap();

    // Case 1: Dedicated DM mail lands on b_dm_chat, reply sent from unrelated b_task_chat.
    let dm_orig = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TTKK1/minato".into(),
            from_chat_id: Some(a_dm_chat.id.clone()),
            to_addr: "bot:TTKK1/studio-ddk".into(),
            to_chat_id: Some(b_dm_chat.id.clone()),
            msg_type: "note".into(),
            body: "QA note".into(),
            thread_key: Some("dm:ttkk1/minato".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    let reply_from_task = eng
        .db
        .reply_to_mail_with_chat(&dm_orig.id, "bot:TTKK1/studio-ddk", Some(&b_task_chat.id), "noted")
        .unwrap();
    assert_eq!(reply_from_task.from_chat_id.as_deref(), Some(b_dm_chat.id.as_str()));

    let followup = eng
        .db
        .reply_to_mail_with_chat(&reply_from_task.id, "bot:TTKK1/minato", Some(&a_dm_chat.id), "follow-up")
        .unwrap();
    assert_eq!(followup.to_chat_id.as_deref(), Some(b_dm_chat.id.as_str()));

    // Case 2: Replying from the SAME task chat that owns a custom thread preserves from_chat_id.
    let custom_orig = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TTKK1/minato".into(),
            from_chat_id: Some(a_dm_chat.id.clone()),
            to_addr: "bot:TTKK1/studio-ddk".into(),
            to_chat_id: Some(b_task_chat.id.clone()),
            msg_type: "note".into(),
            body: "custom thread".into(),
            thread_key: Some("ep01-khach-duong".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    let custom_reply = eng
        .db
        .reply_to_mail_with_chat(&custom_orig.id, "bot:TTKK1/studio-ddk", Some(&b_task_chat.id), "same chat reply")
        .unwrap();
    assert_eq!(custom_reply.from_chat_id.as_deref(), Some(b_task_chat.id.as_str()));

    // Case 3: Dedicated thread_key with to_chat_id=None replied from unrelated task chat clears from_chat_id.
    let unbound_dm = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TTKK1/minato".into(),
            from_chat_id: Some(a_dm_chat.id.clone()),
            to_addr: "bot:TTKK1/studio-ddk".into(),
            to_chat_id: None,
            msg_type: "note".into(),
            body: "unbound dm".into(),
            thread_key: Some("dm:ttkk1/minato".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    let unbound_reply = eng
        .db
        .reply_to_mail_with_chat(&unbound_dm.id, "bot:TTKK1/studio-ddk", Some(&b_task_chat.id), "reply")
        .unwrap();
    assert_eq!(unbound_reply.from_chat_id, None);

    let _ = std::fs::remove_dir_all(&paths.root);
}
