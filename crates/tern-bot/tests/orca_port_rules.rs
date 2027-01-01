use std::fs;
use std::process::Command;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_bot::db::mail::{NewMailInput, PAUSE_REDRIVE_MARKER};
use tern_bot::db::orch::NewDispatchInput;
use tern_bot::engine::LocalEngine;
use tern_bot::headless::headless_lock_path;
use tern_bot::paths::{Paths, now_unix_ms};
use tern_bot_proto::{CreateBotInput, MailUrgency, RpcRequest, WorkItemStatus};

fn temp_paths(tag: &str) -> Paths {
    let root = std::env::temp_dir().join(format!(
        "tern_bot_orca_ports_{tag}_{}_{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    Paths { root }
}

fn rpc(eng: &LocalEngine, method: &str, params: Value) -> Result<Value, String> {
    let res = eng.handle_rpc(RpcRequest {
        id: "t".into(),
        method: method.into(),
        params,
    });
    if res.ok {
        Ok(res.result.unwrap_or(Value::Null))
    } else {
        let e = res.error.unwrap();
        Err(format!("{}: {}", e.code, e.message))
    }
}

fn add_bot(eng: &LocalEngine, host: &str, slug: &str, name: &str) -> (String, String) {
    let bot = eng
        .create_bot(CreateBotInput {
            host: host.into(),
            name: name.into(),
            slug: Some(slug.into()),
            purpose: "test".into(),
            template: None,
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    (bot.id, bot.home_chat_id.unwrap_or_default())
}

fn create_dispatch(
    eng: &LocalEngine,
    id: &str,
    run_id: &str,
    task_id: &str,
    creator: Option<&str>,
) {
    eng.db
        .create_dispatch(NewDispatchInput {
            id: id.into(),
            run_id: run_id.into(),
            task_id: task_id.into(),
            creator_dispatch_id: creator.map(ToString::to_string),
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
}

#[test]
fn workers_list_refuses_a_missing_run() {
    let paths = temp_paths("workers_list");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    add_bot(&eng, "TT-PC-2", "keeper", "Keeper");
    let run = rpc(
        &eng,
        "runs.create",
        json!({ "slug": "keeper", "objective": "list", "cwd": "." }),
    )
    .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let listed = rpc(&eng, "workers.list", json!({ "run_id": run })).unwrap();
    assert!(listed["workers"].as_array().unwrap().is_empty());
    let err = rpc(&eng, "workers.list", json!({ "run_id": "run_missing" })).unwrap_err();
    assert!(err.contains("run_not_found"), "{err}");
    let _ = fs::remove_dir_all(&paths.root);
}

#[test]
fn starting_a_worker_resumes_its_owners_planned_or_waiting_item() {
    let paths = temp_paths("item_resume");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    add_bot(&eng, "TT-PC-2", "keeper", "Keeper");
    add_bot(&eng, "TT-PC-2", "helper", "Helper");

    let run = rpc(
        &eng,
        "runs.create",
        json!({ "slug": "keeper", "objective": "resume", "cwd": "." }),
    )
    .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let planned = rpc(&eng, "items.add", json!({ "slug": "keeper", "title": "Planned" }))
        .unwrap()["item"]["id"]
        .as_i64()
        .unwrap();
    let task = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "work", "item_id": planned }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_item_planned", &run, &task, None);
    assert_eq!(
        eng.db.get_item_detail(planned).unwrap().unwrap().item.status,
        WorkItemStatus::InProgress
    );

    let waiting = rpc(&eng, "items.add", json!({ "slug": "keeper", "title": "Waiting" }))
        .unwrap()["item"]["id"]
        .as_i64()
        .unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": waiting, "status": "waiting", "note": "external" }),
    )
    .unwrap();
    let task2 = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "work", "item_id": waiting }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_item_waiting", &run, &task2, None);
    let resumed = eng.db.get_item_detail(waiting).unwrap().unwrap().item;
    assert_eq!(resumed.status, WorkItemStatus::InProgress);
    assert!(resumed.wait_note.is_none());

    let other = rpc(&eng, "items.add", json!({ "slug": "helper", "title": "Other" }))
        .unwrap()["item"]["id"]
        .as_i64()
        .unwrap();
    let task3 = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "work", "item_id": other }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_item_other", &run, &task3, None);
    assert_eq!(
        eng.db.get_item_detail(other).unwrap().unwrap().item.status,
        WorkItemStatus::Planned
    );

    let asked = rpc(&eng, "items.add", json!({ "slug": "keeper", "title": "Asked" }))
        .unwrap()["item"]["id"]
        .as_i64()
        .unwrap();
    rpc(
        &eng,
        "items.set",
        json!({ "id": asked, "status": "waiting", "note": "owner question" }),
    )
    .unwrap();
    Connection::open(paths.db_path())
        .unwrap()
        .execute(
            "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, ask_json, answered_at, created_at)
             VALUES ('cmt_ask', ?1, 'bot', 'keeper', 'Which?', '{\"q\":\"Which?\"}', NULL, 1)",
            [asked],
        )
        .unwrap();
    let task4 = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "work", "item_id": asked }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_item_asked", &run, &task4, None);
    assert_eq!(
        eng.db.get_item_detail(asked).unwrap().unwrap().item.status,
        WorkItemStatus::Waiting
    );
    let _ = fs::remove_dir_all(&paths.root);
}

#[test]
fn mail_ask_routes_unaddressed_nested_question_to_active_parent() {
    let paths = temp_paths("mail_ask_parent");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    add_bot(&eng, "TT-PC-2", "orch", "Orch");
    let run = rpc(
        &eng,
        "runs.create",
        json!({ "slug": "orch", "objective": "ask", "cwd": "." }),
    )
    .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let parent_task = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "parent" }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_parent", &run, &parent_task, None);
    let child_task = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "child" }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_child", &run, &child_task, Some("dsp_parent"));
    let lone_task = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "lone" }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_lone", &run, &lone_task, None);

    let bin = env!("CARGO_BIN_EXE_tern-bot");
    let root = paths.root.to_string_lossy().to_string();
    let run_ask = |dispatch_id: &str| {
        Command::new(bin)
            .args([
                "--data-dir",
                &root,
                "--json",
                "mail",
                "ask",
                "--dispatch-id",
                dispatch_id,
                "--question",
                "Which branch?",
                "--timeout-ms",
                "1",
            ])
            .output()
            .expect("run tern-bot mail ask")
    };
    let out = run_ask("dsp_child");
    assert!(!out.status.success(), "ask should time out without a reply");
    let out_lone = run_ask("dsp_lone");
    assert!(!out_lone.status.success(), "ask should time out without a reply");

    let conn = Connection::open(paths.db_path()).unwrap();
    let to_child: String = conn
        .query_row(
            "SELECT to_addr FROM mail_messages WHERE from_addr = 'dispatch:dsp_child' ORDER BY created_at DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(to_child, "dispatch:dsp_parent");
    let to_lone: String = conn
        .query_row(
            "SELECT to_addr FROM mail_messages WHERE from_addr = 'dispatch:dsp_lone' ORDER BY created_at DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(to_lone.ends_with("/orch"), "{to_lone}");
    let _ = fs::remove_dir_all(&paths.root);
}

#[test]
fn pausing_stops_own_chats_and_resume_redrives_paused_mail_once() {
    let paths = temp_paths("pause_stop");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    let (keeper_id, keeper_chat) = add_bot(&eng, "TT-PC-2", "keeper", "Keeper");
    let (other_id, other_chat) = add_bot(&eng, "TT-PC-2", "other", "Other");
    let _ = (keeper_id, other_id);

    let mut keeper_child = Command::new("sleep").arg("30").spawn().unwrap();
    let mut other_child = Command::new("sleep").arg("30").spawn().unwrap();
    let now = now_unix_ms();
    for (slug, chat_id, child) in [
        ("keeper", &keeper_chat, &keeper_child),
        ("other", &other_chat, &other_child),
    ] {
        let home = eng.paths.bot_home(slug);
        let lock = headless_lock_path(&home, chat_id);
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        fs::write(
            &lock,
            json!({
                "pid": child.id(),
                "started_at": now,
                "agent": "omp",
                "thread_key": "home",
            })
            .to_string(),
        )
        .unwrap();
        eng.db.mark_headless_started(chat_id, now).unwrap();
    }

    let run = rpc(
        &eng,
        "runs.create",
        json!({ "slug": "keeper", "objective": "worker", "cwd": "." }),
    )
    .unwrap()["run"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let task = rpc(
        &eng,
        "tasks.create",
        json!({ "run_id": run, "spec": "keep working" }),
    )
    .unwrap()["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    create_dispatch(&eng, "dsp_keep_running", &run, &task, None);

    rpc(
        &eng,
        "bots.set_paused",
        json!({ "slug": "keeper", "paused": true }),
    )
    .unwrap();
    let keeper_lock = headless_lock_path(&eng.paths.bot_home("keeper"), &keeper_chat);
    let other_lock = headless_lock_path(&eng.paths.bot_home("other"), &other_chat);
    assert!(!keeper_lock.exists());
    assert!(other_lock.exists());
    assert!(keeper_child.wait().is_ok());
    assert!(other_child.try_wait().unwrap().is_none());
    assert_eq!(
        eng.db.get_chat(&keeper_chat).unwrap().unwrap().headless_state.as_deref(),
        Some("stopped")
    );
    assert_eq!(
        eng.db.get_chat(&other_chat).unwrap().unwrap().headless_state.as_deref(),
        Some("running")
    );
    assert_eq!(
        eng.db.get_dispatch("dsp_keep_running").unwrap().unwrap().status,
        "running"
    );

    let keeper_mail = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/other".into(),
            to_addr: "bot:TT-PC-2/keeper".into(),
            msg_type: "note".into(),
            subject: "Held".into(),
            body: "held while paused".into(),
            thread_key: Some("home".into()),
            wake_state: Some("skipped_paused".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    let other_mail = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/keeper".into(),
            to_addr: "bot:TT-PC-2/other".into(),
            msg_type: "note".into(),
            subject: "Other".into(),
            body: "other held".into(),
            thread_key: Some("home".into()),
            wake_state: Some("skipped_paused".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();

    rpc(
        &eng,
        "bots.set_paused",
        json!({ "slug": "keeper", "paused": false }),
    )
    .unwrap();
    let redriven = eng.db.get_mail(&keeper_mail.id).unwrap().unwrap();
    assert_eq!(redriven.wake_state.as_deref(), Some("pending"));
    assert_eq!(redriven.wake_attempts, 0);
    assert!(
        redriven
            .wake_error
            .as_deref()
            .is_some_and(|e| e.starts_with(PAUSE_REDRIVE_MARKER))
    );
    let untouched = eng.db.get_mail(&other_mail.id).unwrap().unwrap();
    assert_eq!(untouched.wake_state.as_deref(), Some("skipped_paused"));

    // A mail already redriven once is not redriven again on a later resume.
    eng.db
        .set_mail_wake_state(&keeper_mail.id, "skipped_paused", None, None)
        .unwrap();
    rpc(
        &eng,
        "bots.set_paused",
        json!({ "slug": "keeper", "paused": false }),
    )
    .unwrap();
    let after_second = eng.db.get_mail(&keeper_mail.id).unwrap().unwrap();
    assert_eq!(after_second.wake_state.as_deref(), Some("skipped_paused"));
    let _ = other_child.kill();
    let _ = other_child.wait();
    let _ = fs::remove_dir_all(&paths.root);
}

#[test]
fn pause_and_resume_report_stop_and_redrive_failures_as_warnings() {
    let paths = temp_paths("pause_warnings");
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    let (_id, home_chat) = add_bot(&eng, "TT-PC-2", "keeper", "Keeper");
    eng.db.mark_headless_started(&home_chat, now_unix_ms()).unwrap();

    let conn = Connection::open(paths.db_path()).unwrap();
    conn.execute(
        "CREATE TRIGGER fail_stop BEFORE UPDATE ON bot_chats
         WHEN NEW.last_headless_status = 'stopped'
         BEGIN SELECT RAISE(ABORT, 'stop boom'); END",
        [],
    )
    .unwrap();
    let paused = rpc(
        &eng,
        "bots.set_paused",
        json!({ "slug": "keeper", "paused": true }),
    )
    .unwrap();
    assert_eq!(paused["bot"]["paused"], true);
    let warnings = paused["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].as_str().unwrap().contains("failed to stop chat"),
        "{warnings:?}"
    );
    conn.execute("DROP TRIGGER fail_stop", []).unwrap();

    let mail = eng
        .db
        .send_mail(NewMailInput {
            from_addr: "bot:TT-PC-2/other".into(),
            to_addr: "bot:TT-PC-2/keeper".into(),
            msg_type: "note".into(),
            subject: "Held".into(),
            body: "held".into(),
            thread_key: Some("home".into()),
            wake_state: Some("skipped_paused".into()),
            wake_mode: Some("auto".into()),
            urgency: MailUrgency::Normal,
            ..Default::default()
        })
        .unwrap();
    conn.execute(
        "CREATE TRIGGER fail_redrive BEFORE UPDATE OF wake_state ON mail_messages
         WHEN NEW.wake_state = 'pending'
         BEGIN SELECT RAISE(ABORT, 'redrive boom'); END",
        [],
    )
    .unwrap();
    let resumed = rpc(
        &eng,
        "bots.set_paused",
        json!({ "slug": "keeper", "paused": false }),
    )
    .unwrap();
    assert_eq!(resumed["bot"]["paused"], false);
    let warnings = resumed["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].as_str().unwrap().contains("failed to redrive paused mail"),
        "{warnings:?}"
    );
    assert_eq!(
        eng.db.get_mail(&mail.id).unwrap().unwrap().wake_state.as_deref(),
        Some("skipped_paused")
    );
    conn.execute("DROP TRIGGER fail_redrive", []).unwrap();
    let clean = rpc(
        &eng,
        "bots.set_paused",
        json!({ "slug": "keeper", "paused": false }),
    )
    .unwrap();
    assert!(clean["warnings"].as_array().unwrap().is_empty());
    let _ = fs::remove_dir_all(&paths.root);
}
