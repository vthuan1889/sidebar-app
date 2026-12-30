use std::fs;
use std::path::PathBuf;

use serde_json::json;
use tern_bot::db::Db;
use tern_bot::db::bots::BotRecord;
use tern_bot::engine::LocalEngine;
use tern_bot::home::discover_working_dirs_from_soul;
use tern_bot::paths::Paths;
use tern_bot_proto::{AutomationExecConfig, BotRole, CreateBotInput, RpcRequest};

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_wdirs_{tag}_{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn migration_v10_backfills_default_cwd_into_working_dirs() {
    let dir = tmp_dir("v10");
    let db_path = dir.join("bots.db");
    let db = Db::open(&db_path).unwrap();
    let rec = BotRecord {
        id: "bot_v10".into(),
        slug: "v10".into(),
        name: "V10".into(),
        host_name: "TT-PC-2".into(),
        agent: "omp".into(),
        model: None,
        effort: None,
        automation_config: AutomationExecConfig::default(),
        role: BotRole::WorkerBot,
        purpose: "test".into(),
        paused: false,
        default_cwd: Some(r"D:\Work\proj-a".into()),
        working_dirs: Vec::new(),
        avatar_color: "#58a6ff".into(),
        home_chat_id: None,
        created_at: 1000,
        updated_at: 1000,
    };
    db.insert_bot(&rec).unwrap();
    drop(db);
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("DELETE FROM schema_migrations WHERE version >= 10", [])
            .unwrap();
        conn.execute(
            "UPDATE bots SET working_dirs_json = NULL, default_cwd = ?1 WHERE slug = 'v10'",
            [r"D:\Work\proj-a"],
        )
        .unwrap();
        tern_bot::db::migrations::apply_all(&conn).unwrap();
    }
    let db = Db::open(&db_path).unwrap();
    let loaded = db.get_bot_by_slug("v10").unwrap().unwrap();
    assert_eq!(loaded.working_dirs, vec![r"D:\Work\proj-a".to_string()]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn create_bot_and_update_rpc_manage_working_dirs() {
    let dir = tmp_dir("crud");
    let paths = Paths::resolve(Some(&dir)).unwrap();
    let eng = LocalEngine::open(paths.clone()).unwrap();

    let real_a = dir.join("repo-a");
    let real_b = dir.join("repo-b");
    let real_c = dir.join("repo-c");
    fs::create_dir_all(&real_a).unwrap();
    fs::create_dir_all(&real_b).unwrap();
    fs::create_dir_all(&real_c).unwrap();
    let bot_home = paths.bot_home("devbot");

    let created = eng
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "DevBot".into(),
            slug: Some("devbot".into()),
            purpose: "test".into(),
            template: None,
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
            working_dirs: vec![
                real_a.to_string_lossy().to_string(),
                format!("{}{}", real_a.to_string_lossy(), std::path::MAIN_SEPARATOR),
                bot_home.to_string_lossy().to_string(),
            ],
        })
        .unwrap();
    assert_eq!(
        created.home_dir.as_deref(),
        Some(bot_home.to_string_lossy().as_ref())
    );
    assert_eq!(
        created.working_dirs,
        vec![real_a.to_string_lossy().to_string()]
    );
    let rec = eng.db.get_bot_by_slug("devbot").unwrap().unwrap();
    assert_eq!(
        rec.default_cwd.as_deref(),
        Some(real_a.to_string_lossy().as_ref())
    );

    // Add repo-b
    let r = eng.handle_rpc(RpcRequest {
        id: "1".into(),
        method: "bots.update".into(),
        params: json!({
            "slug": "devbot",
            "add_working_dirs": [real_b.to_string_lossy().to_string()],
        }),
    });
    assert!(r.ok, "error: {:?}", r.error);
    let res = r.result.unwrap();
    let got: Vec<String> = serde_json::from_value(res["bot"]["working_dirs"].clone()).unwrap();
    assert_eq!(
        got,
        vec![
            real_a.to_string_lossy().to_string(),
            real_b.to_string_lossy().to_string()
        ]
    );

    // Remove repo-a
    let r = eng.handle_rpc(RpcRequest {
        id: "2".into(),
        method: "bots.update".into(),
        params: json!({
            "slug": "devbot",
            "remove_working_dirs": [real_a.to_string_lossy().to_string()],
        }),
    });
    assert!(r.ok);
    let res = r.result.unwrap();
    let got: Vec<String> = serde_json::from_value(res["bot"]["working_dirs"].clone()).unwrap();
    assert_eq!(got, vec![real_b.to_string_lossy().to_string()]);

    // Clear all
    let r = eng.handle_rpc(RpcRequest {
        id: "3".into(),
        method: "bots.update".into(),
        params: json!({
            "slug": "devbot",
            "clear_working_dirs": true,
        }),
    });
    assert!(r.ok);
    let res = r.result.unwrap();
    let got: Vec<String> = serde_json::from_value(res["bot"]["working_dirs"].clone()).unwrap();
    assert!(got.is_empty());

    // Discover from SOUL.md
    fs::write(
        bot_home.join("SOUL.md"),
        format!("# DevBot\nWork in `{}` and `{}`.\n", real_c.display(), real_a.display()),
    )
    .unwrap();
    let r = eng.handle_rpc(RpcRequest {
        id: "4".into(),
        method: "bots.discover_working_dirs".into(),
        params: json!({ "slug": "devbot", "apply": true }),
    });
    assert!(r.ok, "error: {:?}", r.error);
    let res = r.result.unwrap();
    assert_eq!(res["added_count"].as_u64(), Some(2));
    let got: Vec<String> = serde_json::from_value(res["bot"]["working_dirs"].clone()).unwrap();
    assert_eq!(
        got,
        vec![
            real_c.to_string_lossy().to_string(),
            real_a.to_string_lossy().to_string()
        ]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discover_working_dirs_filters_files_urls_globs_and_bot_home() {
    let dir = tmp_dir("discover");
    let bot_home = dir.join("bots").join("mybot");
    let skills_dir = bot_home.join("skills");
    let ext_a = dir.join("ext-a");
    let ext_b = dir.join("ext-b");
    fs::create_dir_all(&skills_dir).unwrap();
    fs::create_dir_all(&ext_a).unwrap();
    fs::create_dir_all(&ext_b).unwrap();

    let fake_file = dir.join("script.ps1");
    let fake_md = dir.join("NOTES.md");
    let fake_exe = dir.join("tool.exe");
    fs::write(&fake_file, "echo hi").unwrap();
    fs::write(&fake_md, "# notes").unwrap();
    fs::write(&fake_exe, "mz").unwrap();
    let missing = dir.join("does-not-exist");

    let soul = format!(
        r#"# MyBot
Repos:
- Primary: `{ext_a}`
- Secondary: "{ext_b}\"
- Duplicate: `{ext_a}`
- Bot home itself: `{bot_home}`
- Bot home child: `{skills_dir}`
- Script file: `{fake_file}`
- Markdown file: `{fake_md}`
- Exe file: `{fake_exe}`
- Missing dir: `{missing}`
- Glob: `{ext_a}\{{a,b}}`
- URL: https://example.com/home/user/repo
"#,
        ext_a = ext_a.display(),
        ext_b = ext_b.display(),
        bot_home = bot_home.display(),
        skills_dir = skills_dir.display(),
        fake_file = fake_file.display(),
        fake_md = fake_md.display(),
        fake_exe = fake_exe.display(),
        missing = missing.display(),
    );
    fs::write(bot_home.join("SOUL.md"), soul).unwrap();

    let got = discover_working_dirs_from_soul(&bot_home);
    assert_eq!(
        got,
        vec![
            ext_a.to_string_lossy().to_string(),
            ext_b.to_string_lossy().to_string()
        ]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discover_ignores_never_section_and_readonly_prohibitions() {
    let dir = tmp_dir("never_ro");
    let bot_home = dir.join("bots").join("guardbot");
    let owned = dir.join("owned-repo");
    let ro_ref = dir.join("readonly-ref");
    let forbidden = dir.join("forbidden-repo");
    fs::create_dir_all(&bot_home).unwrap();
    fs::create_dir_all(&owned).unwrap();
    fs::create_dir_all(&ro_ref).unwrap();
    fs::create_dir_all(&forbidden).unwrap();

    let soul = format!(
        r#"# GuardBot
- Primary owned repo: `{owned}`
- Tham khảo kiến trúc kỹ thuật (CHỈ ĐỌC, không sửa, không copy asset): `{ro_ref}`

## Never
- Không sửa hoặc push code của `{forbidden}`
"#,
        owned = owned.display(),
        ro_ref = ro_ref.display(),
        forbidden = forbidden.display(),
    );
    fs::write(bot_home.join("SOUL.md"), soul).unwrap();

    let got = discover_working_dirs_from_soul(&bot_home);
    assert_eq!(got, vec![owned.to_string_lossy().to_string()]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn soul_diff_auto_adds_new_dirs_without_resurrecting_removed_ones() {
    let dir = tmp_dir("diff_sync");
    let paths = Paths::resolve(Some(&dir)).unwrap();
    let eng = LocalEngine::open(paths.clone()).unwrap();

    let dir_a = dir.join("proj-a");
    let dir_b = dir.join("proj-b");
    let dir_c = dir.join("proj-c");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::create_dir_all(&dir_c).unwrap();

    let created = eng
        .create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: "AutoSync".into(),
            slug: Some("autosync".into()),
            purpose: "test".into(),
            template: None,
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    assert!(created.working_dirs.is_empty());

    // 1. Add dir_a via bots.write_home -> auto-added immediately.
    let soul_v1 = format!("# AutoSync\nOwns `{}`.\n", dir_a.display());
    let r = eng.handle_rpc(RpcRequest {
        id: "1".into(),
        method: "bots.write_home".into(),
        params: json!({ "slug": "autosync", "file": "SOUL.md", "content": soul_v1 }),
    });
    assert!(r.ok, "write_home error: {:?}", r.error);
    let shown = eng.show_bot("autosync").unwrap().unwrap();
    assert_eq!(shown.working_dirs, vec![dir_a.to_string_lossy().to_string()]);

    // 2. Direct on-disk edit adding dir_b -> list_bots() auto-adds dir_b.
    let bot_home = paths.bot_home("autosync");
    let soul_v2 = format!(
        "# AutoSync\nOwns `{}` and `{}`.\n",
        dir_a.display(),
        dir_b.display()
    );
    fs::write(bot_home.join("SOUL.md"), soul_v2).unwrap();
    let bots = eng.list_bots().unwrap();
    let b = bots.iter().find(|b| b.slug == "autosync").unwrap();
    assert_eq!(
        b.working_dirs,
        vec![
            dir_a.to_string_lossy().to_string(),
            dir_b.to_string_lossy().to_string()
        ]
    );

    // 3. Manually remove dir_a, then append dir_c on disk -> dir_c added, dir_a NOT resurrected.
    let r = eng.handle_rpc(RpcRequest {
        id: "2".into(),
        method: "bots.update".into(),
        params: json!({
            "slug": "autosync",
            "remove_working_dirs": [dir_a.to_string_lossy().to_string()],
        }),
    });
    assert!(r.ok);
    let soul_v3 = format!(
        "# AutoSync\nOwns `{}`, `{}`, and `{}`.\n",
        dir_a.display(),
        dir_b.display(),
        dir_c.display()
    );
    fs::write(bot_home.join("SOUL.md"), soul_v3).unwrap();
    let bots = eng.list_bots().unwrap();
    let b = bots.iter().find(|b| b.slug == "autosync").unwrap();
    assert_eq!(
        b.working_dirs,
        vec![
            dir_b.to_string_lossy().to_string(),
            dir_c.to_string_lossy().to_string()
        ]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn preamble_mentions_add_work_dir_self_registration() {
    let rec = BotRecord {
        id: "bot_p".into(),
        slug: "helper".into(),
        name: "Helper".into(),
        host_name: "TT-PC-2".into(),
        agent: "omp".into(),
        model: None,
        effort: None,
        automation_config: AutomationExecConfig::default(),
        role: BotRole::WorkerBot,
        purpose: "test".into(),
        paused: false,
        default_cwd: None,
        working_dirs: Vec::new(),
        avatar_color: "#58a6ff".into(),
        home_chat_id: None,
        created_at: 0,
        updated_at: 0,
    };
    let pre = tern_bot::preamble::build_preamble(&rec, "# Helper", "", "tern-bot");
    assert!(pre.contains("--add-work-dir"));
    assert!(pre.contains("--rm-work-dir"));
    assert!(pre.contains("main project/repo root"));
}

#[test]
fn normalize_working_dirs_prunes_subfolders_roots_and_bot_home_children() {
    let dir = tmp_dir("norm_prune");
    let bot_home = dir.join("bots").join("b1");
    let bot_skills = bot_home.join("skills");
    let repo_a = dir.join("repo-a");
    let repo_a_sub = repo_a.join("src").join("nested");
    let repo_a_sibling = dir.join("repo-a-v2");
    fs::create_dir_all(&bot_skills).unwrap();
    fs::create_dir_all(&repo_a_sub).unwrap();
    fs::create_dir_all(&repo_a_sibling).unwrap();

    // Parent-first, child-first, multi-level nesting, sibling shared prefix, bare roots, bot home child.
    let parent_first = vec![
        repo_a.to_string_lossy().to_string(),
        repo_a_sub.to_string_lossy().to_string(),
        repo_a.join("src").to_string_lossy().to_string(),
        repo_a_sibling.to_string_lossy().to_string(),
        r"D:\".to_string(),
        r"C:\".to_string(),
        "/".to_string(),
        bot_home.to_string_lossy().to_string(),
        bot_skills.to_string_lossy().to_string(),
    ];
    let got_pf = tern_bot::paths::normalize_working_dirs(&parent_first, &bot_home);
    assert_eq!(
        got_pf,
        vec![
            repo_a.to_string_lossy().to_string(),
            repo_a_sibling.to_string_lossy().to_string(),
        ]
    );

    // Child-first order preserves surviving relative order.
    let child_first = vec![
        repo_a_sub.to_string_lossy().to_string(),
        repo_a_sibling.to_string_lossy().to_string(),
        repo_a.to_string_lossy().to_string(),
    ];
    let got_cf = tern_bot::paths::normalize_working_dirs(&child_first, &bot_home);
    assert_eq!(
        got_cf,
        vec![
            repo_a_sibling.to_string_lossy().to_string(),
            repo_a.to_string_lossy().to_string(),
        ]
    );

    // More than MAX_WORKING_DIRS (16) subfolders of repo_a must not crowd out repo_a_sibling.
    let mut many: Vec<String> = (0..20)
        .map(|i| repo_a.join(format!("sub-{i:02}")).to_string_lossy().to_string())
        .collect();
    many.push(repo_a.to_string_lossy().to_string());
    many.push(repo_a_sibling.to_string_lossy().to_string());
    let got_many = tern_bot::paths::normalize_working_dirs(&many, &bot_home);
    assert_eq!(
        got_many,
        vec![
            repo_a.to_string_lossy().to_string(),
            repo_a_sibling.to_string_lossy().to_string(),
        ]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prune_working_dirs_lexical_handles_windows_and_posix_cases() {
    // Real-world studio-producer fixture.
    let studio_dirs = vec![
        r"D:\Developer\Studio\Libraries".to_string(),
        r"D:\Developer\Studio".to_string(),
        r"D:\".to_string(),
        r"D:\Developer\Studio\Libraries\_catalog\stages".to_string(),
    ];
    assert_eq!(
        tern_bot::paths::prune_working_dirs_lexical(&studio_dirs, None),
        vec![r"D:\Developer\Studio".to_string()]
    );

    // Real-world video-channel-loi-co-nhan fixture.
    let loi_dirs = vec![
        r"D:\Developer\Studio\loi-co-nhan-productions".to_string(),
        r"D:\Developer\Studio\dao-duc-kinh-productions".to_string(),
        r"D:\Developer\Studio\dao-lao-stage".to_string(),
        r"D:\Developer\Studio\loi-co-nhan-productions\video\loi-co-nhan".to_string(),
        r"D:\Developer\Studio\loi-co-nhan-productions\video\intro-chung".to_string(),
        r"D:\Developer\Studio\loi-co-nhan-productions\video\outro-chung".to_string(),
    ];
    assert_eq!(
        tern_bot::paths::prune_working_dirs_lexical(&loi_dirs, None),
        vec![
            r"D:\Developer\Studio\loi-co-nhan-productions".to_string(),
            r"D:\Developer\Studio\dao-duc-kinh-productions".to_string(),
            r"D:\Developer\Studio\dao-lao-stage".to_string(),
        ]
    );

    // Mixed slashes & case-insensitivity on Windows paths.
    let win_mixed = vec![
        r"d:/Work/App/sub".to_string(),
        r"D:\work\app".to_string(),
        r"D:\work\app-v2".to_string(),
    ];
    assert_eq!(
        tern_bot::paths::prune_working_dirs_lexical(&win_mixed, None),
        vec![r"D:\work\app".to_string(), r"D:\work\app-v2".to_string()]
    );

    // POSIX case-sensitivity & unexpanded ~/ preservation.
    let posix = vec![
        "/".to_string(),
        "/home/user/repo".to_string(),
        "/home/user/repo/sub".to_string(),
        "/home/user/Repo/sub".to_string(),
        "~/proj".to_string(),
        "~/proj/sub".to_string(),
    ];
    assert_eq!(
        tern_bot::paths::prune_working_dirs_lexical(&posix, Some("/home/user/.tern-bots/bots/bot1")),
        vec![
            "/home/user/repo".to_string(),
            "/home/user/Repo/sub".to_string(),
            "~/proj".to_string(),
        ]
    );

    // Excludes bot home and bot home subfolders lexically.
    let with_home = vec![
        "/home/user/.tern-bots/bots/bot1".to_string(),
        "/home/user/.tern-bots/bots/bot1/skills".to_string(),
        "/home/user/dev/app".to_string(),
    ];
    assert_eq!(
        tern_bot::paths::prune_working_dirs_lexical(&with_home, Some("/home/user/.tern-bots/bots/bot1")),
        vec!["/home/user/dev/app".to_string()]
    );
}

#[test]
fn discover_working_dirs_prunes_subfolders_roots_and_does_not_truncate_early() {
    let dir = tmp_dir("discover_prune");
    let bot_home = dir.join("bots").join("d1");
    let repo_a = dir.join("repo-a");
    let repo_b = dir.join("repo-b");
    fs::create_dir_all(&bot_home).unwrap();
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();

    let mut lines = vec!["# D1".to_string()];
    // Put 15 subfolders BEFORE repo_a and repo_b (> MAX_DISCOVERED_WORKING_DIRS = 12).
    for i in 0..15 {
        let sub = repo_a.join(format!("sub-{i:02}"));
        fs::create_dir_all(&sub).unwrap();
        lines.push(format!("- Sub {i}: `{}`", sub.display()));
    }
    lines.push(format!("- Main A: `{}`", repo_a.display()));
    lines.push(format!("- Main B: `{}`", repo_b.display()));
    lines.push(format!("- Drive root: `D:\\`"));
    lines.push("- Bare home: `/home/`".to_string());
    lines.push("- Bare tilde: `~/`".to_string());
    if let Some(u_home) = tern_bot::paths::user_home_dir() {
        lines.push(format!("- User home: `{}`", u_home.display()));
    }
    fs::write(bot_home.join("SOUL.md"), lines.join("\n")).unwrap();

    let got = discover_working_dirs_from_soul(&bot_home);
    assert_eq!(
        got,
        vec![
            repo_a.to_string_lossy().to_string(),
            repo_b.to_string_lossy().to_string(),
        ]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn list_bots_self_heals_db_and_discover_reports_post_prune_added_count() {
    let dir = tmp_dir("self_heal");
    let paths = Paths::resolve(Some(&dir)).unwrap();
    let eng = LocalEngine::open(paths.clone()).unwrap();

    let repo_a = dir.join("repo-a");
    let repo_a_sub = repo_a.join("packages").join("web");
    let repo_b = dir.join("repo-b");
    fs::create_dir_all(&repo_a_sub).unwrap();
    fs::create_dir_all(&repo_b).unwrap();

    eng.create_bot(CreateBotInput {
        host: "TT-PC-2".into(),
        name: "HealBot".into(),
        slug: Some("healbot".into()),
        purpose: "test".into(),
        template: None,
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: vec![repo_a.to_string_lossy().to_string()],
    })
    .unwrap();

    // Inject dirty DB row with subfolder and bare drive root.
    eng.db
        .set_bot_working_dirs(
            "healbot",
            vec![
                repo_a.to_string_lossy().to_string(),
                repo_a_sub.to_string_lossy().to_string(),
                r"D:\".to_string(),
            ],
        )
        .unwrap();

    // list_bots() self-heals both returned summary and SQLite DB row.
    let listed = eng.list_bots().unwrap();
    let b = listed.iter().find(|x| x.slug == "healbot").unwrap();
    assert_eq!(b.working_dirs, vec![repo_a.to_string_lossy().to_string()]);
    let db_rec = eng.db.get_bot_by_slug("healbot").unwrap().unwrap();
    assert_eq!(db_rec.working_dirs, vec![repo_a.to_string_lossy().to_string()]);

    // bots.update adding a subfolder is ignored.
    let r = eng.handle_rpc(RpcRequest {
        id: "1".into(),
        method: "bots.update".into(),
        params: json!({
            "slug": "healbot",
            "add_working_dirs": [repo_a_sub.to_string_lossy().to_string()],
        }),
    });
    assert!(r.ok);
    let got: Vec<String> =
        serde_json::from_value(r.result.unwrap()["bot"]["working_dirs"].clone()).unwrap();
    assert_eq!(got, vec![repo_a.to_string_lossy().to_string()]);

    // bots.discover_working_dirs reports added_count == 0 when SOUL.md only mentions subfolders.
    let bot_home = paths.bot_home("healbot");
    fs::write(
        bot_home.join("SOUL.md"),
        format!("# HealBot\nWorks in `{}`.\n", repo_a_sub.display()),
    )
    .unwrap();
    let r = eng.handle_rpc(RpcRequest {
        id: "2".into(),
        method: "bots.discover_working_dirs".into(),
        params: json!({ "slug": "healbot", "apply": true }),
    });
    assert!(r.ok);
    let res = r.result.unwrap();
    assert_eq!(res["added_count"].as_u64(), Some(0));
    let got: Vec<String> = serde_json::from_value(res["bot"]["working_dirs"].clone()).unwrap();
    assert_eq!(got, vec![repo_a.to_string_lossy().to_string()]);

    // Adding a parent replaces an already-stored child.
    eng.db
        .set_bot_working_dirs("healbot", vec![repo_a_sub.to_string_lossy().to_string()])
        .unwrap();
    let r = eng.handle_rpc(RpcRequest {
        id: "3".into(),
        method: "bots.update".into(),
        params: json!({
            "slug": "healbot",
            "add_working_dirs": [repo_a.to_string_lossy().to_string()],
        }),
    });
    assert!(r.ok);
    let got: Vec<String> =
        serde_json::from_value(r.result.unwrap()["bot"]["working_dirs"].clone()).unwrap();
    assert_eq!(got, vec![repo_a.to_string_lossy().to_string()]);

    // diff_new_working_dirs_from_soul skips subfolder of previously seen/removed dir.
    let soul_seed = format!("# HealBot\nOwns `{}`.\n", repo_a.display());
    let _ = eng.handle_rpc(RpcRequest {
        id: "4".into(),
        method: "bots.write_home".into(),
        params: json!({ "slug": "healbot", "file": "SOUL.md", "content": soul_seed }),
    });
    let _ = eng.handle_rpc(RpcRequest {
        id: "5".into(),
        method: "bots.update".into(),
        params: json!({ "slug": "healbot", "remove_working_dirs": [repo_a.to_string_lossy().to_string()] }),
    });
    let soul_edit = format!(
        "# HealBot\nOwns `{}` and `{}` and `{}`.\n",
        repo_a.display(),
        repo_a_sub.display(),
        repo_b.display()
    );
    fs::write(bot_home.join("SOUL.md"), soul_edit).unwrap();
    let listed2 = eng.list_bots().unwrap();
    let b2 = listed2.iter().find(|x| x.slug == "healbot").unwrap();
    assert_eq!(b2.working_dirs, vec![repo_b.to_string_lossy().to_string()]);

    let _ = fs::remove_dir_all(&dir);
}
