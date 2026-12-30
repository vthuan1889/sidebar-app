use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_bot::connectors::webhook::{
    bind_webhook_listener, handle_webhook_http_connection, sign_webhook_payload,
};
use tern_bot::cron::{next_cron_run_ms, parse_duration_ms};
use tern_bot::engine::LocalEngine;
use tern_bot::groups::{MAX_GROUP_HANDOFFS, post_group_message};
use tern_bot::home::read_home_files;
use tern_bot::hub::Hub;
use tern_bot::paths::{Paths, now_unix_ms};
use tern_bot::scheduler::execute_automation_now;
use tern_bot::transport::HostTransport;
use tern_bot::transport::ssh::SshStdioTransport;
use tern_bot_proto::{
    BotRole, CreateBotInput, FleetHost, FleetSnapshot, RpcRequest,
};

fn temp_paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_ext_{tag}_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    Paths { root: dir }
}

fn git_in(dir: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().expect("run git in test");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn orch_dag_worktree_and_mailbox() {
    let paths = temp_paths("orch_dag");
    let repo_dir = paths.root.join("sample_repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    git_in(&repo_dir, &["init"]);
    git_in(&repo_dir, &["config", "user.email", "bot@tern.local"]);
    git_in(&repo_dir, &["config", "user.name", "Tern Bot Test"]);
    std::fs::write(repo_dir.join("README.md"), "# Test Repo\n").unwrap();
    git_in(&repo_dir, &["add", "README.md"]);
    git_in(&repo_dir, &["commit", "-m", "init"]);

    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    eng.create_bot(CreateBotInput {
        host: "TT-PC-2".into(),
        name: "Orch".into(),
        slug: Some("orch".into()),
        purpose: "Coordinator".into(),
        template: Some("orchestrator".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::Orchestrator),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    let run_resp = eng.handle_rpc(RpcRequest {
        id: "r1".into(),
        method: "runs.create".into(),
        params: json!({
            "slug": "orch",
            "objective": "Ship DAG feature",
            "cwd": repo_dir.to_string_lossy(),
        }),
    });
    assert!(run_resp.ok, "{:?}", run_resp.error);
    let run_id = run_resp.result.unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Unknown dependency must fail.
    let bad_dep = eng.handle_rpc(RpcRequest {
        id: "t0".into(),
        method: "tasks.create".into(),
        params: json!({ "run_id": run_id, "spec": "Bad", "deps": ["tsk_nonexistent"] }),
    });
    assert!(!bad_dep.ok);
    assert_eq!(bad_dep.error.unwrap().code, "unknown_dependency");

    // Create Task A (ready) and Task B depending on A (pending).
    let task_a = eng
        .handle_rpc(RpcRequest {
            id: "t1".into(),
            method: "tasks.create".into(),
            params: json!({
                "run_id": run_id,
                "title": "Step A",
                "spec": "Implement module A",
                "repo_path": repo_dir.to_string_lossy(),
                "worktree_mode": "new",
            }),
        })
        .result
        .unwrap()["task"]
        .clone();
    assert_eq!(task_a["status"].as_str(), Some("ready"));
    let tid_a = task_a["id"].as_str().unwrap().to_string();

    let task_b = eng
        .handle_rpc(RpcRequest {
            id: "t2".into(),
            method: "tasks.create".into(),
            params: json!({
                "run_id": run_id,
                "title": "Step B",
                "spec": "Wire B after A",
                "deps": [tid_a],
            }),
        })
        .result
        .unwrap()["task"]
        .clone();
    assert_eq!(task_b["status"].as_str(), Some("pending"));
    let tid_b = task_b["id"].as_str().unwrap().to_string();

    // Adding A -> B dependency must reject cycle!
    let cycle = eng.handle_rpc(RpcRequest {
        id: "t3".into(),
        method: "tasks.add_dep".into(),
        params: json!({ "task_id": tid_a, "dep_task_id": tid_b }),
    });
    assert!(!cycle.ok);
    assert_eq!(cycle.error.unwrap().code, "dependency_cycle");

    // Dispatch Task A with no_wait_ui=true so status stays tern_pane/reclaimable lifecycle.
    let started = hub
        .start_worker(&json!({
            "run_id": run_id,
            "task_id": tid_a,
            "worktree": "new",
            "mode": "tern_pane",
            "no_wait_ui": true,
        }))
        .unwrap();
    let disp_id = started["dispatch"]["id"].as_str().unwrap().to_string();
    let wt_path = started["dispatch"]["worktree_path"]
        .as_str()
        .unwrap()
        .to_string();
    let branch = started["dispatch"]["git_branch"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(Path::new(&wt_path).exists());
    let exclude_txt = std::fs::read_to_string(repo_dir.join(".git/info/exclude")).unwrap();
    assert!(exclude_txt.contains(".tern-bots/"));

    // A failed create_dispatch must remove the worktree it just created.
    let wt_base = repo_dir.join(".tern-bots").join("worktrees");
    let before_worktrees = std::fs::read_dir(&wt_base).unwrap().count();
    let duplicate_start = hub.start_worker(&json!({
        "run_id": run_id,
        "task_id": tid_a,
        "worktree": "new",
        "mode": "tern_pane",
        "no_wait_ui": true,
    }));
    assert!(duplicate_start.is_err());
    assert_eq!(
        std::fs::read_dir(&wt_base).unwrap().count(),
        before_worktrees
    );

    // Dirty the worktree to verify dirty preservation on release.
    std::fs::write(Path::new(&wt_path).join("wip.txt"), "uncommitted change\n").unwrap();

    // FIFO Leased Mailbox: worker asks question, coordinator checks & replies from another thread.
    let q_msg = eng
        .handle_rpc(RpcRequest {
            id: "m1".into(),
            method: "mail.send".into(),
            params: json!({
                "from": format!("dispatch:{disp_id}"),
                "to": "bot:TT-PC-2/orch",
                "dispatch_id": disp_id,
                "msg_type": "question",
                "subject": "DB",
                "body": "SQLite or Postgres?"
            }),
        })
        .result
        .unwrap()["mail"]
        .clone();
    let qid = q_msg["id"].as_str().unwrap().to_string();

    let inbox = eng
        .handle_rpc(RpcRequest {
            id: "m2".into(),
            method: "mail.check".into(),
            params: json!({ "to": "bot:TT-PC-2/orch", "types": ["question"] }),
        })
        .result
        .unwrap()["messages"]
        .clone();
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert!(inbox[0]["delivery_id"].as_str().is_some());

    let reply_res = eng.handle_rpc(RpcRequest {
        id: "m3".into(),
        method: "mail.reply".into(),
        params: json!({ "id": qid, "from": "bot:TT-PC-2/orch", "body": "sqlite" }),
    });
    assert!(reply_res.ok);
    let found_reply = eng
        .handle_rpc(RpcRequest {
            id: "m4".into(),
            method: "mail.find_reply".into(),
            params: json!({ "id": qid }),
        })
        .result
        .unwrap();
    assert_eq!(found_reply["reply"]["body"].as_str(), Some("sqlite"));

    // Settle worker A -> promotes Task B from pending to ready!
    let settled = hub
        .settle_worker(&json!({
            "dispatch_id": disp_id,
            "outcome": "succeeded",
            "body": "Step A completed",
        }))
        .unwrap();
    assert_eq!(settled["task"]["status"].as_str(), Some("succeeded"));
    assert_eq!(settled["newly_ready_tasks"].as_array().unwrap().len(), 1);
    assert_eq!(
        settled["newly_ready_tasks"][0]["id"].as_str(),
        Some(tid_b.as_str())
    );

    // Run complete must refuse while worker A is reclaimable (unreleased).
    let premature_complete = eng.handle_rpc(RpcRequest {
        id: "r2".into(),
        method: "runs.complete".into(),
        params: json!({ "id": run_id }),
    });
    assert!(!premature_complete.ok);
    assert_eq!(
        premature_complete.error.unwrap().code,
        "unreleased_workers_remain"
    );

    // Releasing without force must preserve dirty worktree!
    let rel_dirty = hub.release_worker(&disp_id, "released", false, false).unwrap();
    assert_eq!(rel_dirty["worktree_preserved_dirty"], json!(true));
    assert!(Path::new(&wt_path).exists());

    // Releasing with force + delete_branch removes worktree and branch.
    let rel_force = hub.release_worker(&disp_id, "released", true, true).unwrap();
    assert_eq!(rel_force["released"], json!(true));
    assert!(!Path::new(&wt_path).exists());
    let _ = branch;

    // Replying to a mail from an ended dispatch is refused.
    let late_reply = eng.handle_rpc(RpcRequest {
        id: "m5".into(),
        method: "mail.reply".into(),
        params: json!({ "id": qid, "from": "bot:TT-PC-2/orch", "body": "too late" }),
    });
    assert!(!late_reply.ok);
    assert_eq!(late_reply.error.unwrap().code, "dispatch_inactive");

    // Now run complete succeeds cleanly.
    let done_run = eng.handle_rpc(RpcRequest {
        id: "r3".into(),
        method: "runs.complete".into(),
        params: json!({ "id": run_id, "status": "completed" }),
    });
    assert!(done_run.ok);
    assert_eq!(
        done_run.result.unwrap()["run"]["status"].as_str(),
        Some("completed")
    );

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn failed_worker_start_settles_dispatch_and_task() {
    use tern_bot_proto::{BridgeToHub, HubToBridge, UiCommandAck};

    let paths = temp_paths("fail_start");
    let repo_dir = paths.root.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    git_in(&repo_dir, &["init"]);
    git_in(&repo_dir, &["config", "user.email", "bot@tern.local"]);
    git_in(&repo_dir, &["config", "user.name", "Tern Bot Test"]);
    std::fs::write(repo_dir.join("README.md"), "# Test Repo\n").unwrap();
    git_in(&repo_dir, &["add", "README.md"]);
    git_in(&repo_dir, &["commit", "-m", "init"]);

    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    eng.create_bot(CreateBotInput {
        host: "TT-PC-2".into(),
        name: "Orch".into(),
        slug: Some("orch".into()),
        purpose: "Coordinator".into(),
        template: Some("orchestrator".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::Orchestrator),
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();
    let run_id = eng
        .handle_rpc(RpcRequest {
            id: "r1".into(),
            method: "runs.create".into(),
            params: json!({
                "slug": "orch",
                "objective": "Retry a failed worker start",
                "cwd": repo_dir.to_string_lossy(),
            }),
        })
        .result
        .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let tid = eng
        .handle_rpc(RpcRequest {
            id: "t1".into(),
            method: "tasks.create".into(),
            params: json!({
                "run_id": run_id,
                "title": "Step A",
                "spec": "Implement module A",
                "repo_path": repo_dir.to_string_lossy(),
                "worktree_mode": "new",
            }),
        })
        .result
        .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let rx = hub.add_subscriber();
    let hub_ack = Arc::clone(&hub);
    let responder = std::thread::spawn(move || {
        while let Ok(msg) = rx.recv_timeout(Duration::from_secs(5)) {
            if let HubToBridge::UiCommand(cmd) = msg {
                hub_ack.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                    id: cmd.id,
                    ok: false,
                    pane_id: None,
                    session_id: None,
                    output: None,
                    error: Some("spawn failed".into()),
                }));
                break;
            }
        }
    });

    let started = hub.start_worker(&json!({
        "run_id": run_id,
        "task_id": tid,
        "worktree": "new",
        "mode": "tern_pane",
    }));
    assert!(started.is_err(), "expected spawn failure");
    assert!(started.unwrap_err().contains("spawn failed"));
    responder.join().unwrap();

    let dispatches = eng
        .db
        .list_dispatches(Some(run_id.as_str()), false)
        .unwrap();
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].status, "settled");
    let task = eng.db.get_task(&tid).unwrap().unwrap();
    assert_eq!(task.status, "failed");

    // The task can be retried right away.
    let retry = hub.start_worker(&json!({
        "run_id": run_id,
        "task_id": tid,
        "worktree": "keep",
        "mode": "tern_pane",
        "no_wait_ui": true,
    }));
    assert!(retry.is_ok(), "{retry:?}");

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn cron_scheduler_and_memory_upkeep() {
    let now = now_unix_ms();
    let next_5 = next_cron_run_ms("*/5 * * * *", now).unwrap();
    assert!(next_5 > now);
    assert_eq!(parse_duration_ms("15m").unwrap(), 900_000);
    assert_eq!(parse_duration_ms("2h").unwrap(), 7_200_000);
    assert!(next_cron_run_ms("bad expr", now).is_err());

    let paths = temp_paths("auto_upkeep");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));
    eng.create_bot(CreateBotInput {
        host: "local".into(),
        name: "Keeper".into(),
        slug: Some("keeper".into()),
        purpose: "Keep memory tidy".into(),
        template: Some("ops".into()),
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: None,
        default_cwd: None,
        working_dirs: Vec::new(),
    })
    .unwrap();

    // Seed MEMORY.md with 135 entries + duplicates so upkeep triggers archiving.
    let home = paths.bot_home("keeper");
    let mut mem_lines = vec!["# Memory Index — Keeper".to_string()];
    for i in 0..130 {
        mem_lines.push(format!("- [2026-12-10] Fact line #{i}"));
    }
    // Add exact duplicate.
    mem_lines.push("- [2026-12-10] Fact line #1".into());
    let original_mem = format!("{}\n", mem_lines.join("\n"));
    std::fs::write(home.join("MEMORY.md"), &original_mem).unwrap();

    // Once automation auto-disables after execution.
    let once_auto = serde_json::from_value::<tern_bot_proto::AutomationSummary>(
        eng.handle_rpc(RpcRequest {
            id: "a1".into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "keeper",
                "name": "One-shot check",
                "trigger_kind": "once",
                "trigger_spec": { "in": "10s" },
                "prompt": "Check logs",
            }),
        })
        .result
        .unwrap()["automation"]
            .clone(),
    )
    .unwrap();
    execute_automation_now(&hub, &hub.scheduler_state, &once_auto).unwrap();
    let after_once = eng.db.get_automation(&once_auto.id).unwrap().unwrap();
    assert!(!after_once.enabled);

    // Memory upkeep archives overflow beyond 120 lines and records history for undo.
    let upkeep_auto = serde_json::from_value::<tern_bot_proto::AutomationSummary>(
        eng.handle_rpc(RpcRequest {
            id: "a2".into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "keeper",
                "name": "Nightly Memory Upkeep",
                "trigger_kind": "memory_upkeep",
                "trigger_spec": { "expr": "15 3 * * *" },
                "prompt": "Compact memory",
            }),
        })
        .result
        .unwrap()["automation"]
            .clone(),
    )
    .unwrap();
    let summary = execute_automation_now(&hub, &hub.scheduler_state, &upkeep_auto).unwrap();
    assert!(summary.contains("archived"));

    let (_, compacted) = read_home_files(&home);
    assert!(compacted.lines().count() <= 122);
    let arch_files: Vec<_> = std::fs::read_dir(home.join("memory"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(!arch_files.is_empty());

    // memory.undo must restore exact original content!
    let undo = eng.handle_rpc(RpcRequest {
        id: "u1".into(),
        method: "memory.undo".into(),
        params: json!({ "slug": "keeper" }),
    });
    assert!(undo.ok);
    let (_, restored) = read_home_files(&home);
    assert_eq!(restored.lines().count(), original_mem.lines().count());

    // Look-around runs once with digest, then returns NO_REPLY when unchanged.
    let look_auto = serde_json::from_value::<tern_bot_proto::AutomationSummary>(
        eng.handle_rpc(RpcRequest {
            id: "a3".into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "keeper",
                "name": "Idle Look-Around",
                "trigger_kind": "look_around",
                "trigger_spec": { "every": "15m" },
                "prompt": "Look around",
            }),
        })
        .result
        .unwrap()["automation"]
            .clone(),
    )
    .unwrap();
    let look_1 = execute_automation_now(&hub, &hub.scheduler_state, &look_auto).unwrap();
    assert!(look_1.starts_with("Look-Around:"));
    let look_2 = execute_automation_now(&hub, &hub.scheduler_state, &look_auto).unwrap();
    assert_eq!(look_2, "quiet");

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn cross_host_bot_group_and_handoff_cap() {
    let local_paths = temp_paths("grp_local");
    let remote_paths = temp_paths("grp_remote");
    remote_paths.ensure_base_dirs().unwrap();

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir").arg(&remote_paths.root).arg("serve-stdio")
        .env("TERN_BOT_DISABLE_HEADLESS", "1");
    cmd.env("TERN_BOT_HOST_NAME", "linux-prod");
    let transport: Arc<dyn HostTransport> =
        Arc::new(SshStdioTransport::spawn_command("linux-prod".into(), cmd).unwrap());
    hub.register_transport("linux-prod", transport);
    hub.engine.db.set_remote_host_enabled("linux-prod", true).unwrap();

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
                rtt_ms: Some(15.0),
            },
        ],
        ..Default::default()
    });

    hub.engine
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "Orch".into(),
            slug: Some("orch".into()),
            purpose: "Local lead".into(),
            template: Some("orchestrator".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::Orchestrator),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    hub.route_rpc(
        "linux-prod",
        "bots.create",
        json!({ "host": "linux-prod", "name": "Ops", "slug": "ops-bot", "agent": "claude" }),
    )
    .unwrap();

    let grp = hub
        .engine
        .handle_rpc(RpcRequest {
            id: "g1".into(),
            method: "groups.create".into(),
            params: json!({
                "name": "Release Squad",
                "members": ["TT-PC-2/orch", "linux-prod/ops-bot"],
            }),
        })
        .result
        .unwrap()["group"]
        .clone();
    let gid = grp["id"].as_str().unwrap().to_string();

    // Owner mentions remote ops-bot -> routed across SSH stdio transport to remote mailbox!
    let post1 =
        post_group_message(&hub, &gid, "owner", "owner", "@ops-bot check staging logs", 0).unwrap();
    assert_eq!(post1.delivered_to, vec!["linux-prod/ops-bot".to_string()]);
    assert!(!post1.handoff_capped);

    let remote_inbox = hub
        .route_rpc(
            "linux-prod",
            "mail.check",
            json!({ "to": "bot:linux-prod/ops-bot", "types": ["group_mention"] }),
        )
        .unwrap();
    assert_eq!(remote_inbox["messages"].as_array().unwrap().len(), 1);

    // Bot-to-bot @all must NOT expand, and handoff at MAX_GROUP_HANDOFFS must be capped!
    let post_all = post_group_message(&hub, &gid, "bot", "TT-PC-2/orch", "@all ping", 0).unwrap();
    assert!(post_all.delivered_to.is_empty());

    let post_cap = post_group_message(
        &hub,
        &gid,
        "bot",
        "TT-PC-2/orch",
        "@ops-bot ping again",
        MAX_GROUP_HANDOFFS,
    )
    .unwrap();
    assert!(post_cap.handoff_capped);
    assert!(post_cap.delivered_to.is_empty());

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn webhook_hmac_replay_and_allowlist_redaction() {
    let paths = temp_paths("webhook");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(Arc::clone(&eng)));

    let bot = eng
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "Support".into(),
            slug: Some("support".into()),
            purpose: "External gateway".into(),
            template: Some("ops".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();

    let secret = "super-secret-hmac-key-9876";
    let con = eng
        .db
        .create_connector(
            &bot.id,
            "webhook",
            json!({ "listen": "127.0.0.1:0", "secret": secret }),
        )
        .unwrap();

    // Redaction check: ConnectorSummary must NEVER expose secret.
    let listed = eng.handle_rpc(RpcRequest {
        id: "c1".into(),
        method: "connectors.list".into(),
        params: json!({}),
    });
    let summary_json = listed.result.unwrap();
    let encoded_list = serde_json::to_string(&summary_json).unwrap();
    assert!(!encoded_list.contains(secret));
    assert!(encoded_list.contains("***redacted***"));

    // Bind real TCP listener & serve requests synchronously via thread helper.
    let (listener, addr) = bind_webhook_listener(&con.config).unwrap();
    listener.set_nonblocking(false).ok();

    let send_req = |ts: i64, sig: String, body_bytes: &[u8]| -> (u16, Value) {
        let mut s = TcpStream::connect(addr).unwrap();
        let req = format!(
            "POST /hook HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Tern-Timestamp: {ts}\r\nX-Tern-Signature: {sig}\r\n\r\n",
            body_bytes.len()
        );
        s.write_all(req.as_bytes()).unwrap();
        s.write_all(body_bytes).unwrap();
        s.flush().unwrap();

        let (stream_srv, _) = listener.accept().unwrap();
        handle_webhook_http_connection(stream_srv, &hub, &con).unwrap();

        let mut resp_buf = String::new();
        s.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let _ = s.read_to_string(&mut resp_buf);
        let status_line = resp_buf.lines().next().unwrap_or("");
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse().ok())
            .unwrap_or(0);
        let json_part = resp_buf.split("\r\n\r\n").nth(1).unwrap_or("{}");
        let parsed: Value = serde_json::from_str(json_part).unwrap_or(Value::Null);
        (code, parsed)
    };

    let now_secs = now_unix_ms().div_euclid(1000);
    let body = serde_json::to_vec(&json!({
        "sender_id": "u_alice",
        "sender_name": "Alice",
        "text": "Deploy staging now"
    }))
    .unwrap();

    // 1. Bad signature -> 401
    let (c_bad, _) = send_req(now_secs, "sha256=deadbeef".into(), &body);
    assert_eq!(c_bad, 401);

    // 2. Stale timestamp -> 401
    let stale_ts = now_secs - 600;
    let stale_sig = sign_webhook_payload(secret, stale_ts, &body).unwrap();
    let (c_stale, _) = send_req(stale_ts, stale_sig, &body);
    assert_eq!(c_stale, 401);

    // 3. Valid HMAC from unknown sender -> 202 pending_approval (no NeedsYou item created)
    let good_sig = sign_webhook_payload(secret, now_secs, &body).unwrap();
    let (c_pend, j_pend) = send_req(now_secs, good_sig, &body);
    assert_eq!(c_pend, 202);
    assert_eq!(j_pend["pending_approval"], json!(true));
    let member_id = j_pend["member_id"].as_str().unwrap().to_string();

    let items = eng.db.list_items(None, false).unwrap();
    assert!(items.is_empty(), "pending member must not create NeedsYou work item");

    // Approve member directly via members.set_allowed.
    let approve = eng.handle_rpc(RpcRequest {
        id: "allow1".into(),
        method: "members.set_allowed".into(),
        params: json!({ "id": member_id, "allowed": true }),
    });
    assert!(approve.ok, "{:?}", approve.error);

    // 4. Subsequent valid webhook from approved Alice -> 200 delivered!
    let now_secs2 = now_unix_ms().div_euclid(1000);
    let good_sig2 = sign_webhook_payload(secret, now_secs2, &body).unwrap();
    let (c_ok, j_ok) = send_req(now_secs2, good_sig2, &body);
    assert_eq!(c_ok, 200);
    assert_eq!(j_ok["delivered"], json!(true));

    let inbox = eng
        .handle_rpc(RpcRequest {
            id: "chk".into(),
            method: "mail.check".into(),
            params: json!({ "to": "bot:TT-PC-2/support", "types": ["external_message"] }),
        })
        .result
        .unwrap();
    let msgs = inbox["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1);
    assert!(
        msgs[0]["body"]
            .as_str()
            .unwrap()
            .contains("untrusted user input")
    );

    drop(hub);
    let _ = std::fs::remove_dir_all(&paths.root);
}

#[test]
fn automation_update_and_remote_sync() {
    let local_paths = temp_paths("auto_upd_local");
    let remote_paths = temp_paths("auto_upd_remote");
    remote_paths.ensure_base_dirs().unwrap();

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    hub.engine
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "Orch".into(),
            slug: Some("orch".into()),
            purpose: "Local lead".into(),
            template: Some("orchestrator".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::Orchestrator),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();

    let created = hub
        .engine
        .handle_rpc(RpcRequest {
            id: "a1".into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "orch",
                "name": "Morning Audit",
                "trigger_kind": "cron",
                "trigger_spec": { "expr": "0 8 * * *" },
                "prompt": "Check overnight logs",
                "target_chat_mode": "home",
            }),
        })
        .result
        .unwrap()["automation"]
        .clone();
    let aid = created["id"].as_str().unwrap().to_string();
    let orig_next = created["next_run_at"].as_i64().unwrap();
    assert_eq!(created["bot_ref"].as_str(), Some("TT-PC-2/orch"));

    // 1. Metadata-only update preserves next_run_at and updates fields.
    let meta_upd = hub.engine.handle_rpc(RpcRequest {
        id: "a2".into(),
        method: "auto.update".into(),
        params: json!({
            "id": aid,
            "name": "Morning Audit v2",
            "prompt": "Check logs and failing tests",
            "target_chat_mode": "new",
        }),
    });
    assert!(meta_upd.ok, "{:?}", meta_upd.error);
    let updated_auto = &meta_upd.result.unwrap()["automation"];
    assert_eq!(updated_auto["name"].as_str(), Some("Morning Audit v2"));
    assert_eq!(
        updated_auto["prompt"].as_str(),
        Some("Check logs and failing tests")
    );
    assert_eq!(updated_auto["target_chat_mode"].as_str(), Some("new"));
    assert_eq!(updated_auto["next_run_at"].as_i64(), Some(orig_next));
    assert_eq!(updated_auto["enabled"].as_bool(), Some(true));

    // 2. Schedule change recalculates next_run_at.
    let sched_upd = hub.engine.handle_rpc(RpcRequest {
        id: "a3".into(),
        method: "auto.update".into(),
        params: json!({
            "id": aid,
            "trigger_kind": "interval",
            "trigger_spec": { "every": "5m" },
        }),
    });
    assert!(sched_upd.ok, "{:?}", sched_upd.error);
    let sched_auto = &sched_upd.result.unwrap()["automation"];
    assert_eq!(sched_auto["trigger_kind"].as_str(), Some("interval"));
    assert_eq!(sched_auto["trigger_spec"], json!({ "every": "5m" }));
    assert!(sched_auto["next_run_at"].as_i64().is_some());

    // 3. Invalid cron or empty name must fail and leave DB intact.
    let bad_cron = hub.engine.handle_rpc(RpcRequest {
        id: "a4".into(),
        method: "auto.update".into(),
        params: json!({
            "id": aid,
            "trigger_kind": "cron",
            "trigger_spec": { "expr": "bad cron" },
        }),
    });
    assert!(!bad_cron.ok);
    let bad_name = hub.engine.handle_rpc(RpcRequest {
        id: "a5".into(),
        method: "auto.update".into(),
        params: json!({
            "id": aid,
            "name": "   ",
        }),
    });
    assert!(!bad_name.ok);
    let persisted = hub.engine.db.get_automation(&aid).unwrap().unwrap();
    assert_eq!(persisted.name, "Morning Audit v2");
    assert_eq!(persisted.trigger_kind, "interval");

    // 4. Remote host sync & remote auto.update via SshStdioTransport.
    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir").arg(&remote_paths.root).arg("serve-stdio")
        .env("TERN_BOT_DISABLE_HEADLESS", "1");
    cmd.env("TERN_BOT_HOST_NAME", "linux-prod");
    let transport: Arc<dyn HostTransport> =
        Arc::new(SshStdioTransport::spawn_command("linux-prod".into(), cmd).unwrap());
    hub.register_transport("linux-prod", transport);
    hub.engine
        .db
        .set_remote_host_enabled("linux-prod", true)
        .unwrap();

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
                rtt_ms: Some(12.0),
            },
        ],
        ..Default::default()
    });

    hub.route_rpc(
        "linux-prod",
        "bots.create",
        json!({ "host": "linux-prod", "name": "Ops", "slug": "ops-bot", "agent": "claude" }),
    )
    .unwrap();
    let rem_created = hub
        .route_rpc(
            "linux-prod",
            "auto.create",
            json!({
                "slug": "ops-bot",
                "name": "Disk Watch",
                "trigger_kind": "interval",
                "trigger_spec": { "every": "15m" },
                "prompt": "Check disk space",
            }),
        )
        .unwrap();
    let rem_aid = rem_created["automation"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    hub.sync_remote_host("linux-prod").unwrap();
    let snap1 = hub.build_bots_snapshot();
    let rem_in_snap = snap1
        .automations
        .iter()
        .find(|a| a.id == rem_aid)
        .expect("remote automation present in snapshot");
    assert_eq!(rem_in_snap.bot_ref, "linux-prod/ops-bot");
    assert_eq!(rem_in_snap.name, "Disk Watch");

    hub.route_rpc(
        "linux-prod",
        "auto.update",
        json!({
            "id": rem_aid,
            "name": "Disk & Memory Watch",
            "prompt": "Check df -h and free -m",
            "target_chat_mode": "new",
        }),
    )
    .unwrap();
    hub.sync_remote_host("linux-prod").unwrap();
    let snap2 = hub.build_bots_snapshot();
    let rem_updated = snap2
        .automations
        .iter()
        .find(|a| a.id == rem_aid)
        .expect("updated remote automation present in snapshot");
    assert_eq!(rem_updated.name, "Disk & Memory Watch");
    assert_eq!(rem_updated.prompt, "Check df -h and free -m");
    assert_eq!(rem_updated.target_chat_mode, "new");

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}

#[test]
fn automation_exec_profiles_defaults_bot_override_and_report() {
    let paths = temp_paths("auto_cfg_report");
    {
        let eng = LocalEngine::open(paths.clone()).unwrap();

        let defs = eng.handle_rpc(tern_bot_proto::RpcRequest {
            id: "1".into(),
            method: "auto.defaults_get".into(),
            params: json!({}),
        });
        assert!(defs.ok, "defaults_get failed: {:?}", defs.error);
        let d0: tern_bot_proto::AutomationExecConfig =
            serde_json::from_value(defs.result.unwrap()["defaults"].clone()).unwrap();
        assert_eq!(d0.coordinator.agent.as_deref(), Some("omp"));
        assert_eq!(d0.worker.agent.as_deref(), Some("omp"));
        assert_eq!(d0.swarm_enabled, Some(true));

        let updated = eng.handle_rpc(tern_bot_proto::RpcRequest {
            id: "2".into(),
            method: "auto.defaults_set".into(),
            params: json!({
                "config": {
                    "coordinator": { "agent": "agy", "model": "gemini-2.5-pro", "effort": "high" },
                    "worker": { "agent": "omp", "model": "claude-sonnet-4-6", "effort": "medium" },
                    "swarm_enabled": true
                }
            }),
        });
        assert!(updated.ok, "defaults_set failed: {:?}", updated.error);

        let bot = eng.create_bot(tern_bot_proto::CreateBotInput {
            name: "Alpha".into(),
            slug: Some("alpha".into()),
            host: "local".into(),
            agent: Some("omp".into()),
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            role: Some(tern_bot_proto::BotRole::Orchestrator),
            purpose: "test".into(),
            template: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        });
        assert!(bot.is_ok());

        // Cross-agent change resets incompatible model & effort when omitted.
        let switched = eng.handle_rpc(tern_bot_proto::RpcRequest {
            id: "3".into(),
            method: "bots.update".into(),
            params: json!({
                "slug": "alpha",
                "agent": "claude",
                "automation_config": {
                    "coordinator": { "agent": "omp", "model": "gpt-5.4", "effort": "xhigh" },
                    "worker": { "agent": "agy", "model": "gemini-2.5-flash", "effort": "low" },
                    "swarm_enabled": false
                }
            }),
        });
        assert!(switched.ok, "bots.update failed: {:?}", switched.error);
        let b1: tern_bot_proto::BotSummary =
            serde_json::from_value(switched.result.unwrap()["bot"].clone()).unwrap();
        assert_eq!(b1.agent, "claude");
        assert_eq!(b1.model, None);
        assert_eq!(b1.effort, None);
        assert_eq!(b1.automation_config.coordinator.agent.as_deref(), Some("omp"));
        assert_eq!(b1.automation_config.swarm_enabled, Some(false));

        // Passing automation_config: null clears the per-bot override cleanly.
        let cleared = eng.handle_rpc(tern_bot_proto::RpcRequest {
            id: "4".into(),
            method: "bots.update".into(),
            params: json!({ "slug": "alpha", "automation_config": null }),
        });
        assert!(cleared.ok, "bots.update clear failed: {:?}", cleared.error);
        let b2: tern_bot_proto::BotSummary =
            serde_json::from_value(cleared.result.unwrap()["bot"].clone()).unwrap();
        assert_eq!(b2.automation_config, tern_bot_proto::AutomationExecConfig::default());

        // Create automation (defaults target_chat_mode to "new") and verify auto.report updates run.
        let created = eng.handle_rpc(tern_bot_proto::RpcRequest {
            id: "5".into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "alpha",
                "name": "Morning Audit",
                "trigger_kind": "cron",
                "trigger_spec": { "expr": "0 9 * * *" },
                "prompt": "Audit repo"
            }),
        });
        assert!(created.ok, "auto.create failed: {:?}", created.error);
        let auto: tern_bot_proto::AutomationSummary =
            serde_json::from_value(created.result.unwrap()["automation"].clone()).unwrap();
        assert_eq!(auto.target_chat_mode, "new");

        let run = eng
            .db
            .insert_automation_run(&auto.id, "running", Some("chat_custom"), None)
            .unwrap()
            .unwrap();
        eng.db
            .update_automation_run_links(&run.id, None, Some("run_custom"))
            .unwrap();
        let rep = eng.handle_rpc(tern_bot_proto::RpcRequest {
            id: "6".into(),
            method: "auto.report".into(),
            params: json!({
                "run_id": run.id,
                "status": "succeeded",
                "summary": "Swarm completed 3 subtasks cleanly"
            }),
        });
        assert!(rep.ok, "auto.report failed: {:?}", rep.error);
        let rep_run: tern_bot_proto::AutomationRunSummary =
            serde_json::from_value(rep.result.unwrap()["run"].clone()).unwrap();
        assert_eq!(rep_run.status, "succeeded");
        assert_eq!(
            rep_run.summary.as_deref(),
            Some("Swarm completed 3 subtasks cleanly")
        );
        assert_eq!(rep_run.orch_run_id.as_deref(), Some("run_custom"));
    }

    // Reopen fresh engine and verify defaults survived restart.
    let eng2 = LocalEngine::open(paths).unwrap();
    let defs2 = eng2.handle_rpc(tern_bot_proto::RpcRequest {
        id: "7".into(),
        method: "auto.defaults_get".into(),
        params: json!({}),
    });
    let d2: tern_bot_proto::AutomationExecConfig =
        serde_json::from_value(defs2.result.unwrap()["defaults"].clone()).unwrap();
    assert_eq!(d2.coordinator.agent.as_deref(), Some("agy"));
    assert_eq!(
        d2.worker.model.as_deref(),
        Some("claude-sonnet-4-6")
    );
}

#[test]
fn automation_new_chat_swarm_worker_inheritance_and_omp_overlay() {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tern_bot_proto::{BridgeToHub, HubToBridge, UiCommandAck, UiCommandOp};

    let paths = temp_paths("auto_swarm_dispatch");
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    let hub = Arc::new(Hub::new(eng));

    let bot_rec = hub
        .engine
        .create_bot(tern_bot_proto::CreateBotInput {
            name: "Lead".into(),
            slug: Some("lead".into()),
            host: "local".into(),
            agent: Some("omp".into()),
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            role: Some(tern_bot_proto::BotRole::Orchestrator),
            purpose: "Orchestrate checks".into(),
            template: None,
            default_cwd: Some(paths.root.to_string_lossy().to_string()),
            working_dirs: Vec::new(),
        })
        .unwrap();

    // Global default: cross-agent agy Coordinator -> omp Swarm Worker.
    hub.engine
        .db
        .set_automation_defaults(&tern_bot_proto::AutomationExecConfig {
            coordinator: tern_bot_proto::AgentModelProfile {
                agent: Some("agy".into()),
                model: Some("gemini-2.5-pro".into()),
                effort: Some("high".into()),
            },
            worker: tern_bot_proto::AgentModelProfile {
                agent: Some("omp".into()),
                model: Some("claude-sonnet-4-6".into()),
                effort: Some("medium".into()),
            },
            swarm_enabled: Some(true),
            // [omp-persistent]
            omp_persistent: None,
        })
        .unwrap();

    let rx = hub.add_subscriber();
    let captured_ops: Arc<Mutex<Vec<UiCommandOp>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let hub_ack = Arc::clone(&hub);
    let ops_ref = Arc::clone(&captured_ops);
    let stop_ref = Arc::clone(&stop);
    let next_pane = Arc::new(std::sync::atomic::AtomicU64::new(8100));
    let pane_ref = Arc::clone(&next_pane);

    let responder = std::thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match rx.recv_timeout(std::time::Duration::from_millis(25)) {
                Ok(HubToBridge::UiCommand(cmd)) => {
                    ops_ref.lock().unwrap().push(cmd.op.clone());
                    let pid = pane_ref.fetch_add(1, Ordering::Relaxed);
                    hub_ack.handle_bridge_msg(BridgeToHub::UiCommandAck(UiCommandAck {
                        id: cmd.id,
                        ok: true,
                        pane_id: Some(pid),
                        session_id: Some(99),
                        output: None,
                        error: None,
                    }));
                }
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    // Case 1: Automation inheriting global cross-agent (agy coord -> omp worker).
    let auto1 = hub
        .engine
        .db
        .create_automation(tern_bot::db::automations::NewAutomationInput {
            bot_id: bot_rec.id.clone(),
            name: "Daily PR Sweep".into(),
            description: String::new(),
            trigger_kind: "cron".into(),
            trigger_spec: json!({ "expr": "0 9 * * *" }),
            target_chat_mode: "new".into(),
            prompt: "Review open PRs with workers".into(),
            linked_item_id: None,
            exec_config: Default::default(),
            next_run_at: Some(now_ms + 60_000),
            expires_at: None,
        })
        .unwrap();

    tern_bot::scheduler::execute_automation_now(&hub, &hub.scheduler_state, &auto1).unwrap();

    let updated1 = hub.engine.db.get_automation(&auto1.id).unwrap().unwrap();
    let chat_id1 = updated1.last_chat_id.expect("should create automation chat");
    let orch_run_id1 = updated1.last_orch_run_id.expect("should pre-create swarm run");
    assert_ne!(
        Some(chat_id1.as_str()),
        bot_rec.home_chat_id.as_deref(),
        "Home Chat must stay untouched and separate from automation chat"
    );

    let chat1 = hub.engine.db.get_chat(&chat_id1).unwrap().unwrap();
    assert_eq!(chat1.kind, "automation");
    assert_eq!(chat1.agent, "agy");
    assert_eq!(chat1.tern_pane_id, Some(8100));
    assert!(chat1.title.starts_with("Auto: Daily PR Sweep"));

    let run1 = hub.engine.db.get_run_detail(&orch_run_id1).unwrap().unwrap();
    assert_eq!(run1.worker_agent.as_deref(), Some("omp"));
    assert_eq!(run1.worker_model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(run1.worker_effort.as_deref(), Some("medium"));

    // Worker started against that run automatically inherits (omp, claude-sonnet-4-6, medium).
    let work_res = hub
        .start_worker(&json!({
            "run_id": orch_run_id1,
            "title": "Check diff",
            "spec": "Inspect changed files",
            "worktree": "keep",
            "focus": false,
        }))
        .unwrap();
    let disp_id = work_res["dispatch"]["id"].as_str().unwrap().to_string();
    let disp = hub.engine.db.get_dispatch(&disp_id).unwrap().unwrap();
    assert_eq!(disp.agent, "omp");
    assert_eq!(disp.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(disp.effort.as_deref(), Some("medium"));

    // Case 2: Automation overriding Coordinator & Worker both to omp -> generates YAML overlay.
    let auto2 = hub
        .engine
        .db
        .create_automation(tern_bot::db::automations::NewAutomationInput {
            bot_id: bot_rec.id.clone(),
            name: "Deep Refactor".into(),
            description: String::new(),
            trigger_kind: "cron".into(),
            trigger_spec: json!({ "expr": "30 2 * * *" }),
            target_chat_mode: "new".into(),
            prompt: "Run deep refactor".into(),
            linked_item_id: None,
            exec_config: tern_bot_proto::AutomationExecConfig {
                coordinator: tern_bot_proto::AgentModelProfile {
                    agent: Some("omp".into()),
                    model: Some("gpt-5.4".into()),
                    effort: Some("high".into()),
                },
                worker: tern_bot_proto::AgentModelProfile {
                    agent: Some("omp".into()),
                    model: Some("claude-haiku-4-5".into()),
                    effort: Some("low".into()),
                },
                swarm_enabled: Some(true),
                // [omp-persistent]
                omp_persistent: None,
            },
            next_run_at: Some(now_ms + 60_000),
            expires_at: None,
        })
        .unwrap();

    tern_bot::scheduler::execute_automation_now(&hub, &hub.scheduler_state, &auto2).unwrap();

    stop.store(true, Ordering::Relaxed);
    responder.join().unwrap();

    let ops = captured_ops.lock().unwrap();
    assert_eq!(ops.len(), 3, "expected OpenBotChat(agy), SpawnWorkerPane(omp), OpenBotChat(omp)");

    match &ops[0] {
        UiCommandOp::OpenBotChat {
            chat_id,
            program,
            args,
            focus,
            tab_title,
            ..
        } => {
            assert_eq!(chat_id, &chat_id1);
            assert_eq!(program, "agy");
            assert!(!focus);
            assert!(tab_title.as_deref().unwrap_or("").starts_with("Auto: Daily PR Sweep"));
            assert!(args.windows(2).any(|w| w == ["--model", "gemini-2.5-pro"]));
            assert!(args.windows(2).any(|w| w == ["--effort", "high"]));
            assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
            assert!(args.iter().any(|a| a == "-i"));
        }
        other => panic!("unexpected op[0]: {other:?}"),
    }

    match &ops[1] {
        UiCommandOp::SpawnWorkerPane {
            program,
            args,
            focus,
            ..
        } => {
            assert_eq!(program, "omp");
            assert!(!focus);
            assert!(args.windows(2).any(|w| w == ["--model", "claude-sonnet-4-6"]));
            assert!(args.contains(&"--thinking=medium".to_string()));
        }
        other => panic!("unexpected op[1]: {other:?}"),
    }

    match &ops[2] {
        UiCommandOp::OpenBotChat {
            program,
            args,
            use_tern_native_agent,
            ..
        } => {
            assert_eq!(program, "omp");
            assert!(use_tern_native_agent);
            assert!(args.windows(2).any(|w| w == ["--model", "gpt-5.4"]));
            assert!(args.contains(&"--thinking=high".to_string()));
            let cfg_idx = args
                .iter()
                .position(|a| a == "--config")
                .expect("omp->omp automation should pass --config overlay");
            let overlay_path = std::path::PathBuf::from(&args[cfg_idx + 1]);
            let yml = std::fs::read_to_string(&overlay_path).unwrap();
            assert!(yml.contains("claude-haiku-4-5"), "overlay yaml: {yml}");
        }
        other => panic!("unexpected op[2]: {other:?}"),
    }
}

#[test]
fn automation_description_summary_and_remote_run_now() {
    // 1. Legacy JSON without `description` deserializes cleanly with "".
    let legacy_json = json!({
        "id": "auto_legacy",
        "bot_id": "bot_1",
        "name": "legacy-check",
        "trigger_kind": "cron",
        "prompt": "Check everything"
    });
    let legacy: tern_bot_proto::AutomationSummary = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(legacy.description, "");

    // 2. Local create/update/run_now: description persists, update preserves omitted description,
    // and last_summary is concise (not echoing a long prompt).
    let local_paths = temp_paths("auto_desc_local");
    let remote_paths = temp_paths("auto_desc_remote");
    remote_paths.ensure_base_dirs().unwrap();

    let local_eng = Arc::new(LocalEngine::open(local_paths.clone()).unwrap());
    local_eng.set_local_host_name("TT-PC-2");
    let hub = Arc::new(Hub::new(local_eng));

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir")
        .arg(&remote_paths.root)
        .arg("serve-stdio")
        .env("TERN_BOT_DISABLE_HEADLESS", "1")
        .env("TERN_BOT_HOST_NAME", "linux-auto");
    let transport: Arc<dyn HostTransport> =
        Arc::new(SshStdioTransport::spawn_command("linux-auto".into(), cmd).unwrap());
    hub.register_transport("linux-auto", transport);
    hub.engine.db.set_remote_host_enabled("linux-auto", true).unwrap();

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
                name: "linux-auto".into(),
                kind: "remote".into(),
                address: Some("ops@linux-auto".into()),
                state: "connected".into(),
                current: false,
                rtt_ms: Some(12.0),
            },
        ],
        ..Default::default()
    });

    hub.route_rpc(
        "linux-auto",
        "bots.create",
        json!({ "host": "linux-auto", "name": "OpsAuto", "slug": "ops-auto", "agent": "omp" }),
    )
    .unwrap();

    let long_prompt = "Kiểm tra toàn bộ hệ thống và báo cáo ngắn gọn. ".repeat(15);
    let created = hub
        .route_rpc(
            "linux-auto",
            "auto.create",
            json!({
                "slug": "ops-auto",
                "name": "daily-fleet-check",
                "description": "  Quét sức khỏe fleet mỗi sáng  ",
                "trigger_kind": "cron",
                "trigger_spec": { "expr": "30 6 * * *" },
                "target_chat_mode": "home",
                "prompt": long_prompt,
            }),
        )
        .unwrap();
    let auto_id = created["automation"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        created["automation"]["description"].as_str().unwrap(),
        "Quét sức khỏe fleet mỗi sáng"
    );

    // Omitting `description` in auto.update preserves the existing value.
    let updated_keep = hub
        .route_rpc(
            "linux-auto",
            "auto.update",
            json!({
                "id": auto_id,
                "name": "daily-fleet-check-v2",
            }),
        )
        .unwrap();
    assert_eq!(
        updated_keep["automation"]["description"].as_str().unwrap(),
        "Quét sức khỏe fleet mỗi sáng"
    );

    // Explicit `description` overwrites it.
    let updated_new = hub
        .route_rpc(
            "linux-auto",
            "auto.update",
            json!({
                "id": auto_id,
                "description": "Mô tả mới gọn hơn",
            }),
        )
        .unwrap();
    assert_eq!(
        updated_new["automation"]["description"].as_str().unwrap(),
        "Mô tả mới gọn hơn"
    );

    // Remote auto.run_now over SshStdioTransport succeeds and records concise summary (not prompt).
    let run_res = hub
        .route_rpc("linux-auto", "auto.run_now", json!({ "id": auto_id }))
        .unwrap();
    assert_eq!(run_res["ok"].as_bool(), Some(true));
    assert_eq!(run_res["summary"].as_str(), Some("Đã kích hoạt"));

    let list_res = hub
        .route_rpc("linux-auto", "auto.list", json!({ "slug": "ops-auto" }))
        .unwrap();
    let autos = list_res["automations"].as_array().unwrap();
    assert_eq!(autos.len(), 1);
    assert_eq!(autos[0]["description"].as_str(), Some("Mô tả mới gọn hơn"));
    assert_eq!(autos[0]["last_summary"].as_str(), Some("Đã kích hoạt"));
    assert_ne!(autos[0]["last_summary"].as_str(), Some(long_prompt.as_str()));

    drop(hub);
    let _ = std::fs::remove_dir_all(&local_paths.root);
    let _ = std::fs::remove_dir_all(&remote_paths.root);
}
