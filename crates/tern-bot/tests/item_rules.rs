use rusqlite::Connection;
use serde_json::{Value, json};
use tern_bot::db::items::WAITING_CHECK_BACK_MS;
use tern_bot::engine::LocalEngine;
use tern_bot::home::{home_change_note, memory_add, memory_forget, record_home_given};
use tern_bot::paths::{Paths, now_unix_ms};
use tern_bot_proto::{CreateBotInput, RpcRequest};

struct Fixture {
    paths: Paths,
    eng: LocalEngine,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let paths = Paths {
            root: std::env::temp_dir().join(format!(
                "tern_bot_items_{tag}_{}_{}",
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            )),
        };
        let eng = LocalEngine::open(paths.clone()).unwrap();
        for (name, slug) in [("Keeper", "keeper"), ("Helper", "helper")] {
            eng.create_bot(CreateBotInput {
                host: "local".into(),
                name: name.into(),
                slug: Some(slug.into()),
                purpose: "Test".into(),
                template: None,
                agent: Some("omp".into()),
                model: None,
                effort: None,
                role: None,
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        }
        Self { paths, eng }
    }

    fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let res = self.eng.handle_rpc(RpcRequest {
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

    fn add_item(&self, title: &str) -> i64 {
        self.rpc("items.add", json!({ "slug": "keeper", "title": title })).unwrap()["item"]["id"]
            .as_i64()
            .unwrap()
    }

    fn link_wait(&self, item: i64) -> String {
        let res = self
            .rpc(
                "auto.create",
                json!({
                    "slug": "keeper",
                    "name": "re-check CI",
                    "trigger_kind": "once",
                    "trigger_spec": { "in": "1d" },
                    "prompt": "Check CI",
                    "linked_item_id": item,
                }),
            )
            .unwrap();
        res["automation"]["id"].as_str().unwrap().to_string()
    }

    fn sql(&self) -> Connection {
        Connection::open(self.paths.db_path()).unwrap()
    }

    fn count(&self, sql: &str) -> i64 {
        self.sql().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.paths.root);
    }
}

#[test]
fn an_active_linked_wait_blocks_closing_until_forced() {
    let fx = Fixture::new("close_guard");
    let item = fx.add_item("Ship release");
    let wait = fx.link_wait(item);

    let err = fx.rpc("items.set", json!({ "id": item, "status": "done" })).unwrap_err();
    assert!(err.starts_with("item_has_open_work"), "{err}");
    assert!(err.contains(&format!("- Active wait: automation:{wait} (re-check CI)")), "{err}");
    let err = fx
        .rpc("items.set", json!({ "id": item, "status": "canceled", "reason": "dropped" }))
        .unwrap_err();
    assert!(err.starts_with("item_has_open_work"), "{err}");

    let done = fx
        .rpc("items.set", json!({ "id": item, "status": "done", "force": true, "reason": "shipped" }))
        .unwrap();
    assert_eq!(done["item"]["status"], "done");

    // A paused wait no longer wakes the bot, so it does not hold the item open.
    let other = fx.add_item("Other");
    let other_wait = fx.link_wait(other);
    fx.rpc("auto.toggle", json!({ "id": other_wait, "enabled": false })).unwrap();
    fx.rpc("items.set", json!({ "id": other, "status": "canceled", "reason": "not needed" }))
        .unwrap();
    // Notes on a closed item are not a close, so they need no reason.
    let commented = fx.rpc("items.comment", json!({ "id": other, "text": "Late note" })).unwrap();
    assert_eq!(commented["item"]["status"], "canceled");
}

#[test]
fn reassign_moves_the_item_and_mails_the_new_bot_once() {
    let fx = Fixture::new("reassign");
    let item = fx.add_item("Investigate flaky CI");
    fx.rpc("items.set", json!({ "id": item, "status": "in_progress" })).unwrap();

    let moved = fx
        .rpc("items.reassign", json!({ "id": item, "to": "helper", "note": "Release team owns this" }))
        .unwrap();
    assert_eq!(moved["unchanged"], false);
    assert!(moved["item"]["bot_ref"].as_str().unwrap().ends_with("/helper"));
    assert_eq!(moved["item"]["status"], "in_progress");
    let comment: String = fx
        .sql()
        .query_row(
            "SELECT body FROM item_comments WHERE item_id = ?1 ORDER BY created_at DESC LIMIT 1",
            [item],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(comment, "Reassigned to Helper from Keeper: \"Release team owns this\"");
    let mail_sql = format!(
        "SELECT COUNT(*) FROM mail_messages WHERE item_id = {item} AND to_addr LIKE 'bot:%/helper' \
         AND body LIKE '%now assigned to you (status: %' AND body LIKE '%item show {item}%'"
    );
    assert_eq!(fx.count(&mail_sql), 1);

    let again = fx.rpc("items.reassign", json!({ "id": item, "to": "bot:local/helper" })).unwrap();
    assert_eq!(again["unchanged"], true);
    assert_eq!(fx.count(&mail_sql), 1);

    let err = fx.rpc("items.reassign", json!({ "id": item, "to": "dispatch:dsp_1" })).unwrap_err();
    assert!(err.contains("never an ephemeral worker"), "{err}");
    let err = fx.rpc("items.reassign", json!({ "id": item, "to": "far-host/keeper" })).unwrap_err();
    assert!(err.contains("bot on this host"), "{err}");
    fx.sql().execute("UPDATE bots SET paused = 1 WHERE slug = 'keeper'", []).unwrap();
    let err = fx.rpc("items.reassign", json!({ "id": item, "to": "keeper" })).unwrap_err();
    assert!(err.contains("Keeper is paused"), "{err}");

    let to_owner = fx.rpc("items.reassign", json!({ "id": item, "to": "owner" })).unwrap();
    assert_eq!(to_owner["unchanged"], false);
    assert!(to_owner["item"]["bot_ref"].as_str().unwrap().ends_with("/helper"));
}

#[test]
fn a_note_only_waiting_item_gets_one_check_back_per_episode() {
    let fx = Fixture::new("check_back");
    let item = fx.add_item("Wait for CI");
    fx.rpc("items.set", json!({ "id": item, "status": "waiting", "note": "CI on main" })).unwrap();
    let db = &fx.eng.db;
    let start = now_unix_ms();

    assert!(db.run_waiting_check_backs(start + WAITING_CHECK_BACK_MS - 60_000).unwrap().is_empty());
    let checked = db.run_waiting_check_backs(start + WAITING_CHECK_BACK_MS + 60_000).unwrap();
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].0, "keeper");
    assert!(checked[0].1.contains("has waited 3 days on 'CI on main' with nothing set to wake you"));
    assert!(checked[0].1.contains(&format!("--item {item}")));
    assert!(db.run_waiting_check_backs(start + 2 * WAITING_CHECK_BACK_MS).unwrap().is_empty());
    let system_comments = format!(
        "SELECT COUNT(*) FROM item_comments WHERE item_id = {item} AND actor_kind = 'system'"
    );
    assert_eq!(fx.count(&system_comments), 1);

    // Setting Waiting again starts a new episode, which earns its own check-back.
    fx.rpc("items.set", json!({ "id": item, "status": "waiting", "note": "deploy" })).unwrap();
    assert_eq!(db.run_waiting_check_backs(now_unix_ms() + WAITING_CHECK_BACK_MS + 60_000).unwrap().len(), 1);

    // A linked active wait will wake the bot, so no check-back is owed.
    fx.rpc("items.set", json!({ "id": item, "status": "waiting", "note": "review" })).unwrap();
    fx.link_wait(item);
    assert!(db.run_waiting_check_backs(now_unix_ms() + WAITING_CHECK_BACK_MS + 60_000).unwrap().is_empty());

    // Items handed to the owner, and paused bots, are not nudged.
    let owned = fx.add_item("Owner decides");
    fx.rpc("items.set", json!({ "id": owned, "status": "waiting", "note": "owner" })).unwrap();
    fx.rpc("items.reassign", json!({ "id": owned, "to": "owner" })).unwrap();
    let paused = fx.add_item("Paused bot item");
    fx.rpc("items.set", json!({ "id": paused, "status": "waiting" })).unwrap();
    fx.sql().execute("UPDATE bots SET paused = 1 WHERE slug = 'keeper'", []).unwrap();
    assert!(db.run_waiting_check_backs(now_unix_ms() + 2 * WAITING_CHECK_BACK_MS).unwrap().is_empty());
}

#[test]
fn memory_forget_matches_words_regardless_of_spacing_and_case() {
    let fx = Fixture::new("forget");
    let bot = fx.eng.db.get_bot_by_slug("keeper").unwrap().unwrap();
    let home = fx.paths.bot_home("keeper");
    memory_add(&fx.eng.db, &home, &bot, "Owner  ships on   Fridays").unwrap();
    memory_add(&fx.eng.db, &home, &bot, "Owner likes tea").unwrap();

    assert_eq!(memory_forget(&fx.eng.db, &home, &bot, "owner ships  ON fridays").unwrap(), 1);
    let memory = std::fs::read_to_string(home.join("MEMORY.md")).unwrap();
    assert!(!memory.contains("Fridays"));
    assert!(memory.contains("Owner likes tea"));
}

#[test]
fn a_pushed_turn_names_only_home_files_changed_since_the_chat_read_them() {
    let fx = Fixture::new("home_note");
    let home = fx.paths.bot_home("keeper");

    assert_eq!(home_change_note(&home, "chat_a"), None);
    record_home_given(&home, "chat_b");
    assert_eq!(home_change_note(&home, "chat_b"), None);

    std::fs::write(home.join("MEMORY.md"), "- 2026-12-11 ships on Fridays\n").unwrap();
    let note = home_change_note(&home, "chat_b").unwrap();
    assert!(note.contains("MEMORY.md") && !note.contains("SOUL.md"), "{note}");
    assert_eq!(home_change_note(&home, "chat_b"), None);

    std::fs::create_dir_all(home.join("memory")).unwrap();
    std::fs::write(home.join("memory").join("release.md"), "Release steps").unwrap();
    std::fs::write(home.join("SOUL.md"), "Be brief.").unwrap();
    let note = home_change_note(&home, "chat_b").unwrap();
    assert!(note.contains("SOUL.md") && note.contains("memory/") && !note.contains("MEMORY.md"), "{note}");
}

#[test]
fn editing_a_missing_bot_home_is_refused_and_does_not_recreate_it() {
    let fx = Fixture::new("home_missing");
    let home = fx.paths.bot_home("keeper");
    std::fs::remove_dir_all(&home).unwrap();

    for (method, params) in [
        ("bots.write_home", json!({ "slug": "keeper", "file": "SOUL", "content": "Be brief." })),
        ("memory.add", json!({ "slug": "keeper", "fact": "Owner likes tea" })),
        ("skills.sync", json!({ "slug": "keeper" })),
    ] {
        let err = fx.rpc(method, params).unwrap_err();
        assert!(err.contains("home_missing"), "{method}: {err}");
        assert!(!home.exists(), "{method} recreated the bot home");
    }

    let err = tern_bot::scheduler::run_memory_upkeep(&fx.eng, "keeper").unwrap_err();
    assert!(err.contains("home_missing"), "{err}");
    assert!(!home.exists(), "run_memory_upkeep recreated the bot home");

    // memory.undo only writes when there is history to restore.
    fx.rpc("memory.add", json!({ "slug": "helper", "fact": "Owner likes tea" })).unwrap();
    let helper_home = fx.paths.bot_home("helper");
    std::fs::remove_dir_all(&helper_home).unwrap();
    let err = fx.rpc("memory.undo", json!({ "slug": "helper" })).unwrap_err();
    assert!(err.contains("home_missing"), "{err}");
    assert!(!helper_home.exists(), "memory.undo recreated the bot home");
}
