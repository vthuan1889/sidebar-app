use std::sync::Arc;

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_bot::db::automations::NewAutomationInput;
use tern_bot::engine::LocalEngine;
use tern_bot::hub::Hub;
use tern_bot::paths::{Paths, now_unix_ms};
use tern_bot::scheduler::{
    execute_automation_now, execute_scheduled_automation, spawn_scheduler_thread,
};
use tern_bot_proto::{AutomationSummary, CreateBotInput, RpcRequest};

const MIN: i64 = 60_000;

struct Fixture {
    paths: Paths,
    hub: Arc<Hub>,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let paths = Paths {
            root: std::env::temp_dir().join(format!(
                "tern_bot_sched_{tag}_{}_{}",
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            )),
        };
        let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
        eng.create_bot(CreateBotInput {
            host: "local".into(),
            name: "Keeper".into(),
            slug: Some("keeper".into()),
            purpose: "Keep things".into(),
            template: Some("ops".into()),
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
        Self { paths, hub: Arc::new(Hub::new(eng)) }
    }

    fn create(&self, kind: &str, spec: Value, expires_in: Option<&str>) -> AutomationSummary {
        let mut params = json!({
            "slug": "keeper",
            "name": format!("{kind} automation"),
            "trigger_kind": kind,
            "trigger_spec": spec,
            "prompt": "Do it",
        });
        if let Some(expires_in) = expires_in {
            params["expires_in"] = json!(expires_in);
        }
        let res = self.hub.engine.handle_rpc(RpcRequest {
            id: "c".into(),
            method: "auto.create".into(),
            params,
        });
        serde_json::from_value(res.result.unwrap()["automation"].clone()).unwrap()
    }

    fn get(&self, auto: &AutomationSummary) -> AutomationSummary {
        self.hub.engine.db.get_automation(&auto.id).unwrap().unwrap()
    }

    fn sql(&self, sql: &str) {
        Connection::open(self.paths.db_path()).unwrap().execute_batch(sql).unwrap();
    }

    /// Makes every mail delivery, which is what a once run does, fail.
    fn break_mail(&self) {
        self.sql(
            "CREATE TRIGGER no_mail BEFORE INSERT ON mail_messages
             BEGIN SELECT RAISE(ABORT, 'mail disabled'); END;",
        );
    }

    fn fix_mail(&self) {
        self.sql("DROP TRIGGER no_mail;");
    }

    fn mail_from(&self, auto: &AutomationSummary) -> i64 {
        Connection::open(self.paths.db_path())
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM mail_messages WHERE from_addr = ?1",
                [format!("auto:{}", auto.id)],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn run_statuses(&self, auto: &AutomationSummary) -> Vec<String> {
        self.hub
            .engine
            .db
            .list_automation_runs(&auto.id, 1000)
            .unwrap()
            .into_iter()
            .map(|r| r.status)
            .collect()
    }

    fn scheduled(&self, auto: &AutomationSummary) -> Result<String, String> {
        execute_scheduled_automation(&self.hub, &self.hub.scheduler_state, auto)
    }

    fn manual(&self, auto: &AutomationSummary) -> Result<String, String> {
        execute_automation_now(&self.hub, &self.hub.scheduler_state, auto)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.paths.root);
    }
}

#[test]
fn failed_once_run_is_retried_with_backoff_then_disabled() {
    let fx = Fixture::new("once_backoff");
    let auto = fx.create("once", json!({ "in": "10s" }), None);
    fx.break_mail();

    for delay in [2 * MIN, 5 * MIN, 15 * MIN, 30 * MIN] {
        let before = now_unix_ms();
        assert!(fx.scheduled(&auto).is_err());
        let after = now_unix_ms();
        let cur = fx.get(&auto);
        assert!(cur.enabled);
        let next = cur.next_run_at.unwrap();
        assert!(next >= before + delay && next <= after + delay, "delay {delay}: {next}");
    }
    assert!(fx.scheduled(&auto).is_err());
    let cur = fx.get(&auto);
    assert!(!cur.enabled);
    assert_eq!(cur.next_run_at, None);
    assert_eq!(fx.run_statuses(&auto), vec!["failed"; 5]);
}

#[test]
fn once_run_succeeding_after_a_failure_disables_it() {
    let fx = Fixture::new("once_success");
    let auto = fx.create("once", json!({ "in": "10s" }), None);
    fx.break_mail();
    assert!(fx.scheduled(&auto).is_err());
    let retry = fx.get(&auto);
    assert!(retry.enabled && retry.next_run_at.is_some());

    fx.fix_mail();
    fx.scheduled(&auto).unwrap();
    let done = fx.get(&auto);
    assert!(!done.enabled);
    assert_eq!(done.next_run_at, None);
    assert_eq!(fx.mail_from(&auto), 1);
}

#[test]
fn once_automation_is_not_consumed_by_a_paused_bot_or_a_failed_manual_run() {
    let fx = Fixture::new("once_skip");
    let auto = fx.create("once", json!({ "in": "1h" }), None);
    let planned = fx.get(&auto).next_run_at;

    fx.break_mail();
    assert!(fx.manual(&auto).is_err());
    let after_manual = fx.get(&auto);
    assert!(after_manual.enabled);
    assert_eq!(after_manual.next_run_at, planned);

    fx.fix_mail();
    fx.hub.engine.db.set_bot_paused("keeper", true).unwrap();
    let before = now_unix_ms();
    assert_eq!(fx.scheduled(&auto).unwrap(), "skipped_paused");
    let after_pause = fx.get(&auto);
    assert!(after_pause.enabled);
    // One earlier failed manual run is the only failure on record, so the backoff is its second step.
    assert!(after_pause.next_run_at.unwrap() >= before + 5 * MIN);
    assert_eq!(fx.mail_from(&auto), 0);
}

#[test]
fn expired_once_automation_is_disabled_not_retried() {
    let fx = Fixture::new("once_expiry");
    // The retry would land after the deadline.
    let auto = fx.create("once", json!({ "in": "10s" }), Some("1m"));
    fx.break_mail();
    assert!(fx.scheduled(&auto).is_err());
    let cur = fx.get(&auto);
    assert!(!cur.enabled);
    assert_eq!(cur.next_run_at, None);

    let bot_id = fx.hub.engine.db.get_bot_by_slug("keeper").unwrap().unwrap().id;
    let stale = fx
        .hub
        .engine
        .db
        .create_automation(NewAutomationInput {
            bot_id,
            name: "late".into(),
            description: String::new(),
            trigger_kind: "once".into(),
            trigger_spec: json!({ "in": "10s" }),
            target_chat_mode: "home".into(),
            prompt: String::new(),
            linked_item_id: None,
            exec_config: Default::default(),
            next_run_at: Some(now_unix_ms() - 2 * MIN),
            expires_at: Some(now_unix_ms() - MIN),
        })
        .unwrap();
    assert_eq!(fx.hub.engine.db.disable_expired_once_automations(now_unix_ms()).unwrap(), 1);
    let swept = fx.get(&stale);
    assert!(!swept.enabled);
    assert_eq!(swept.next_run_at, None);
}

#[test]
fn second_start_is_refused_while_a_run_is_in_flight() {
    let fx = Fixture::new("overlap");
    let auto = fx.create("interval", json!({ "every": "15m" }), None);
    let db = &fx.hub.engine.db;
    let running = db.insert_automation_run(&auto.id, "running", None, None).unwrap().unwrap();

    let err = fx.manual(&auto).unwrap_err();
    assert!(err.starts_with("automation_already_running"), "{err}");
    assert_eq!(fx.scheduled(&auto).unwrap(), "skipped_running");
    assert_eq!(fx.run_statuses(&auto), vec!["running"]);
    assert_eq!(fx.mail_from(&auto), 0);

    db.finish_automation_run(&running.id, "succeeded", None).unwrap();
    fx.manual(&auto).unwrap();
    assert_eq!(fx.mail_from(&auto), 1);
}

#[test]
fn scheduler_start_fails_runs_a_dead_process_left_running() {
    let fx = Fixture::new("sweep");
    let auto = fx.create("interval", json!({ "every": "15m" }), None);
    let db = &fx.hub.engine.db;
    db.insert_automation_run(&auto.id, "running", None, None).unwrap().unwrap();

    spawn_scheduler_thread(Arc::clone(&fx.hub), Arc::clone(&fx.hub.scheduler_state));

    let runs = db.list_automation_runs(&auto.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "failed");
    assert!(runs[0].summary.as_deref().unwrap().contains("restart"));
    assert!(runs[0].ended_at.is_some());
    fx.manual(&auto).unwrap();
}

#[test]
fn scheduled_look_right_after_a_look_is_skipped_but_run_now_is_not() {
    let fx = Fixture::new("look");
    let auto = fx.create("look_around", json!({ "every": "15m" }), None);

    fx.manual(&auto).unwrap();
    assert_eq!(fx.mail_from(&auto), 1);

    let planned = fx.get(&auto).next_run_at.unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(fx.scheduled(&auto).unwrap().starts_with("skipped"));
    assert_eq!(fx.run_statuses(&auto), vec!["skipped", "succeeded"]);
    assert_eq!(fx.mail_from(&auto), 1);
    assert!(fx.get(&auto).next_run_at.unwrap() > planned);

    // Run now still looks (unchanged state, so quietly), even inside the window.
    assert_eq!(fx.manual(&auto).unwrap(), "quiet");

    // Once the previous looks are over an hour old, a scheduled tick looks again.
    fx.sql("UPDATE automation_runs SET started_at = started_at - 7200000");
    assert_eq!(fx.scheduled(&auto).unwrap(), "quiet");
    assert_eq!(fx.run_statuses(&auto)[0], "quiet");
}

#[test]
fn run_history_keeps_newest_hundred_finished_runs_and_every_running_one() {
    let fx = Fixture::new("retention");
    let auto = fx.create("interval", json!({ "every": "15m" }), None);
    let db = &fx.hub.engine.db;
    db.insert_automation_run(&auto.id, "running", None, None).unwrap().unwrap();
    for i in 0..110 {
        db.insert_automation_run(&auto.id, "succeeded", None, Some(&i.to_string())).unwrap();
    }

    let runs = db.list_automation_runs(&auto.id, 1000).unwrap();
    assert_eq!(runs.iter().filter(|r| r.status == "running").count(), 1);
    let mut kept: Vec<i32> = runs
        .iter()
        .filter(|r| r.status == "succeeded")
        .map(|r| r.summary.as_deref().unwrap().parse().unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept, (10..110).collect::<Vec<_>>());
}

#[test]
fn finished_once_automations_are_hidden_from_bundle_and_snapshot() {
    let fx = Fixture::new("once_visibility");
    let make = |name: &str, run_status: &str, disable: bool| -> AutomationSummary {
        let res = fx.hub.engine.handle_rpc(RpcRequest {
            id: name.into(),
            method: "auto.create".into(),
            params: json!({
                "slug": "keeper",
                "name": name,
                "trigger_kind": "once",
                "trigger_spec": { "in": "10s" },
                "prompt": "Do it",
            }),
        });
        assert!(res.ok, "{:?}", res.error);
        let auto: AutomationSummary =
            serde_json::from_value(res.result.unwrap()["automation"].clone()).unwrap();
        fx.hub
            .engine
            .db
            .insert_automation_run(&auto.id, run_status, None, None)
            .unwrap();
        fx.hub
            .engine
            .db
            .mark_automation_ran(&auto.id, None, disable)
            .unwrap();
        auto
    };
    let finished = make("finished-once", "succeeded", true);
    let failed = make("failed-once", "failed", true);
    let running = make("running-once", "running", true);
    let enabled = make("enabled-once", "succeeded", false);

    let bundle = fx.hub.engine.handle_rpc(RpcRequest {
        id: "sb".into(),
        method: "host.sync_bundle".into(),
        params: json!({}),
    });
    assert!(bundle.ok, "{:?}", bundle.error);
    let bundle_ids: Vec<String> = bundle.result.unwrap()["automations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect();
    assert!(!bundle_ids.contains(&finished.id));
    for auto in [&failed, &running, &enabled] {
        assert!(bundle_ids.contains(&auto.id), "missing {} in bundle", auto.name);
    }

    let snap_ids: Vec<String> = fx
        .hub
        .build_bots_snapshot()
        .automations
        .into_iter()
        .map(|a| a.id)
        .collect();
    assert!(!snap_ids.contains(&finished.id));
    for auto in [&failed, &running, &enabled] {
        assert!(snap_ids.contains(&auto.id), "missing {} in snapshot", auto.name);
    }

    let list = fx.hub.engine.handle_rpc(RpcRequest {
        id: "al".into(),
        method: "auto.list".into(),
        params: json!({}),
    });
    let list_ids: Vec<String> = list.result.unwrap()["automations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect();
    for auto in [&finished, &failed, &running, &enabled] {
        assert!(list_ids.contains(&auto.id), "auto.list must keep {}", auto.name);
    }
}
