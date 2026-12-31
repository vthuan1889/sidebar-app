use rusqlite::Connection;

use crate::paths::now_unix_ms;

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS bots (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    host_name TEXT NOT NULL,
    agent TEXT NOT NULL,
    model TEXT,
    effort TEXT,
    role TEXT NOT NULL DEFAULT 'worker_bot',
    purpose TEXT NOT NULL DEFAULT '',
    paused INTEGER NOT NULL DEFAULT 0,
    default_cwd TEXT,
    avatar_color TEXT NOT NULL DEFAULT '#58a6ff',
    home_chat_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_chats (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    kind TEXT NOT NULL DEFAULT 'home',
    title TEXT NOT NULL,
    tern_session_name TEXT,
    tern_pane_id INTEGER,
    agent TEXT NOT NULL,
    provider_session_id TEXT,
    status TEXT NOT NULL DEFAULT 'open',
    last_ask TEXT,
    last_answer TEXT,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bot_chats_bot ON bot_chats(bot_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS memory_history (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    before_text TEXT NOT NULL,
    after_text TEXT NOT NULL,
    summary TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_memory_history_bot ON memory_history(bot_id, created_at DESC);

CREATE TABLE IF NOT EXISTS work_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    uid TEXT NOT NULL UNIQUE,
    owner_bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    origin_chat_id TEXT,
    assignee_kind TEXT NOT NULL DEFAULT 'bot',
    assignee_bot_id TEXT,
    title TEXT NOT NULL,
    description TEXT,
    done_means TEXT,
    status TEXT NOT NULL DEFAULT 'planned',
    wait_note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_work_items_bot_status ON work_items(owner_bot_id, status, updated_at DESC);

CREATE TABLE IF NOT EXISTS item_comments (
    id TEXT PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    actor_kind TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    body TEXT NOT NULL,
    ask_json TEXT,
    files_json TEXT,
    answered_at INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_item_comments_item ON item_comments(item_id, created_at ASC);

CREATE TABLE IF NOT EXISTS item_links (
    id TEXT PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES work_items(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    ref_value TEXT NOT NULL,
    meta_json TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_item_links_item ON item_links(item_id);

CREATE TABLE IF NOT EXISTS remote_hosts (
    name TEXT PRIMARY KEY,
    address TEXT,
    tern_host_id INTEGER,
    transport TEXT NOT NULL DEFAULT 'unknown',
    state TEXT NOT NULL DEFAULT 'unknown',
    last_seen_at INTEGER,
    capabilities_json TEXT,
    max_concurrent_workers INTEGER NOT NULL DEFAULT 4
);

CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    origin_chat_id TEXT,
    objective TEXT NOT NULL,
    cwd TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL,
    settled_at INTEGER
);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    spec TEXT NOT NULL,
    target_host TEXT NOT NULL,
    repo_path TEXT,
    agent TEXT,
    worktree_mode TEXT NOT NULL DEFAULT 'new',
    status TEXT NOT NULL DEFAULT 'pending',
    depth INTEGER NOT NULL DEFAULT 0,
    auto_dispatch INTEGER NOT NULL DEFAULT 0,
    result_summary TEXT,
    item_id INTEGER
);

CREATE TABLE IF NOT EXISTS task_deps (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    dep_task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    PRIMARY KEY (task_id, dep_task_id)
);

CREATE TABLE IF NOT EXISTS dispatches (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    creator_dispatch_id TEXT,
    target_host TEXT NOT NULL,
    ownership TEXT NOT NULL DEFAULT 'local',
    remote_dispatch_id TEXT,
    agent TEXT NOT NULL,
    execution_mode TEXT NOT NULL DEFAULT 'tern_pane',
    tern_session_name TEXT,
    tern_pane_id INTEGER,
    worktree_path TEXT,
    git_branch TEXT,
    status TEXT NOT NULL DEFAULT 'spawning',
    worker_state TEXT,
    progress_note TEXT,
    progress_at INTEGER,
    prompt_file TEXT,
    started_at INTEGER NOT NULL,
    settled_at INTEGER
);

CREATE TABLE IF NOT EXISTS mail_messages (
    id TEXT PRIMARY KEY,
    from_addr TEXT NOT NULL,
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
    delivery_id TEXT,
    leased_at INTEGER,
    acked_at INTEGER,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS automations (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    trigger_kind TEXT NOT NULL,
    trigger_spec_json TEXT NOT NULL,
    target_chat_mode TEXT NOT NULL DEFAULT 'home',
    prompt TEXT NOT NULL,
    linked_item_id INTEGER,
    next_run_at INTEGER,
    expires_at INTEGER,
    last_run_at INTEGER,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS automation_runs (
    id TEXT PRIMARY KEY,
    automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    chat_id TEXT,
    summary TEXT,
    started_at INTEGER NOT NULL,
    ended_at INTEGER
);

CREATE TABLE IF NOT EXISTS bot_groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    host_name TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_group_members (
    group_id TEXT NOT NULL REFERENCES bot_groups(id) ON DELETE CASCADE,
    host_name TEXT NOT NULL,
    bot_slug TEXT NOT NULL,
    bot_name TEXT NOT NULL,
    is_remote INTEGER NOT NULL DEFAULT 0,
    chat_id TEXT,
    joined_after_seq INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (group_id, host_name, bot_slug)
);

CREATE TABLE IF NOT EXISTS bot_group_messages (
    id TEXT PRIMARY KEY,
    group_id TEXT NOT NULL REFERENCES bot_groups(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    author_kind TEXT NOT NULL,
    author_ref TEXT NOT NULL,
    text TEXT NOT NULL,
    mentions_json TEXT,
    remote_asks_json TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_connectors (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    config_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'disconnected',
    last_error TEXT,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_members (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    workspace_id TEXT,
    external_user_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    allowed INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ui_commands (
    id TEXT PRIMARY KEY,
    op TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    result_json TEXT,
    created_at INTEGER NOT NULL,
    acked_at INTEGER
);
"#;

const MIGRATION_V2: &str = r#"
ALTER TABLE remote_hosts ADD COLUMN enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE remote_hosts ADD COLUMN auto_update INTEGER NOT NULL DEFAULT 1;
ALTER TABLE remote_hosts ADD COLUMN install_state TEXT NOT NULL DEFAULT 'disabled';
ALTER TABLE remote_hosts ADD COLUMN install_step TEXT;
ALTER TABLE remote_hosts ADD COLUMN remote_os TEXT;
ALTER TABLE remote_hosts ADD COLUMN remote_arch TEXT;
ALTER TABLE remote_hosts ADD COLUMN remote_bin_path TEXT;
ALTER TABLE remote_hosts ADD COLUMN installed_build_id TEXT;
ALTER TABLE remote_hosts ADD COLUMN last_error TEXT;
ALTER TABLE remote_hosts ADD COLUMN last_failed_build_id TEXT;
ALTER TABLE remote_hosts ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
"#;

// A Waiting episode starts each time an item is set to waiting; one check-back per episode.
const MIGRATION_V3: &str = r#"
ALTER TABLE work_items ADD COLUMN waiting_since INTEGER;
ALTER TABLE work_items ADD COLUMN check_back_at INTEGER;
UPDATE work_items SET waiting_since = updated_at WHERE status = 'waiting';
"#;

const MIGRATION_V4_TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
"#;

const MIGRATION_V4_COLUMNS: &[(&str, &str, &str)] = &[
    ("bots", "automation_config_json", "TEXT"),
    ("automations", "exec_config_json", "TEXT"),
    ("automation_runs", "orch_run_id", "TEXT"),
    ("runs", "worker_agent", "TEXT"),
    ("runs", "worker_model", "TEXT"),
    ("runs", "worker_effort", "TEXT"),
    ("dispatches", "model", "TEXT"),
    ("dispatches", "effort", "TEXT"),
];

const MIGRATION_V5_COLUMNS: &[(&str, &str, &str)] = &[
    ("remote_hosts", "installed_plugin_version", "TEXT"),
    ("remote_hosts", "has_tern", "INTEGER"),
    ("remote_hosts", "plugin_linked", "INTEGER NOT NULL DEFAULT 0"),
];

const MIGRATION_V6_INDEXES: &[(&str, &str, &str)] = &[
    ("idx_mail_inbox", "mail_messages", "to_addr, acked_at, msg_type, created_at"),
    ("idx_mail_reply", "mail_messages", "reply_to_id, created_at"),
    ("idx_bot_chats_pane", "bot_chats", "tern_pane_id, updated_at"),
    ("idx_dispatches_run_started", "dispatches", "run_id, started_at DESC"),
    ("idx_dispatches_task_status", "dispatches", "task_id, status"),
    ("idx_dispatches_host_status", "dispatches", "target_host, status"),
    ("idx_dispatches_pane_status", "dispatches", "tern_pane_id, status"),
    ("idx_tasks_run_status", "tasks", "run_id, status"),
    ("idx_auto_runs_auto_started", "automation_runs", "automation_id, started_at DESC"),
];

const MIGRATION_V7_COLUMNS: &[(&str, &str, &str)] = &[
    ("bot_chats", "thread_key", "TEXT"),
    ("mail_messages", "thread_key", "TEXT"),
    ("mail_messages", "wake_state", "TEXT"),
    ("mail_messages", "wake_mode", "TEXT"),
    ("mail_messages", "wake_attempts", "INTEGER NOT NULL DEFAULT 0"),
    ("mail_messages", "wake_error", "TEXT"),
];

const MIGRATION_V7_INDEXES: &[(&str, &str, &str)] = &[
    ("idx_bot_chats_bot_thread", "bot_chats", "bot_id, thread_key, updated_at DESC"),
    ("idx_mail_wake_pending", "mail_messages", "wake_state, to_addr, created_at ASC"),
    ("idx_mail_thread", "mail_messages", "thread_key, created_at DESC"),
];

const MIGRATION_V8_COLUMNS: &[(&str, &str, &str)] = &[
    ("bot_chats", "last_headless_at", "INTEGER"),
    ("bot_chats", "last_headless_status", "TEXT"),
    ("bot_chats", "last_headless_error", "TEXT"),
];

const MIGRATION_V8_INDEXES: &[(&str, &str, &str)] = &[
    ("idx_bot_chats_headless", "bot_chats", "bot_id, last_headless_at DESC"),
];

fn ensure_index_if_table_exists(
    conn: &Connection,
    index_name: &str,
    table: &str,
    cols: &str,
) -> rusqlite::Result<()> {
    let table_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    if table_exists == 0 {
        return Ok(());
    }
    conn.execute(
        &format!("CREATE INDEX IF NOT EXISTS {index_name} ON {table}({cols})"),
        [],
    )?;
    Ok(())
}

fn ensure_column_if_table_exists(
    conn: &Connection,
    table: &str,
    col: &str,
    col_type: &str,
) -> rusqlite::Result<()> {
    let table_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get(0),
    )?;
    if table_exists == 0 {
        return Ok(());
    }
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let mut rows = stmt.query([])?;
    let mut has_col = false;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == col {
            has_col = true;
            break;
        }
    }
    if !has_col {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {col} {col_type}"),
            [],
        )?;
    }
    Ok(())
}

pub fn apply_all(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )?;
    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if current < 1 {
        conn.execute_batch(MIGRATION_V1)?;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (1, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 2 {
        conn.execute_batch(MIGRATION_V2)?;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (2, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 3 {
        conn.execute_batch(MIGRATION_V3)?;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (3, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 4 {
        conn.execute_batch(MIGRATION_V4_TABLES)?;
        for &(table, col, col_type) in MIGRATION_V4_COLUMNS {
            ensure_column_if_table_exists(conn, table, col, col_type)?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (4, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 5 {
        for &(table, col, col_type) in MIGRATION_V5_COLUMNS {
            ensure_column_if_table_exists(conn, table, col, col_type)?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (5, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 6 {
        for &(index_name, table, cols) in MIGRATION_V6_INDEXES {
            ensure_index_if_table_exists(conn, index_name, table, cols)?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (6, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 7 {
        for &(table, col, col_type) in MIGRATION_V7_COLUMNS {
            ensure_column_if_table_exists(conn, table, col, col_type)?;
        }
        for &(index_name, table, cols) in MIGRATION_V7_INDEXES {
            ensure_index_if_table_exists(conn, index_name, table, cols)?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (7, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 8 {
        for &(table, col, col_type) in MIGRATION_V8_COLUMNS {
            ensure_column_if_table_exists(conn, table, col, col_type)?;
        }
        for &(index_name, table, cols) in MIGRATION_V8_INDEXES {
            ensure_index_if_table_exists(conn, index_name, table, cols)?;
        }
        let has_bot_chats: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='bot_chats'",
            [],
            |r| r.get(0),
        )?;
        if has_bot_chats > 0 {
            conn.execute_batch(
                "UPDATE bot_chats
                 SET last_headless_at = updated_at, last_headless_status = 'completed'
                 WHERE kind = 'thread' AND tern_pane_id IS NULL AND last_headless_at IS NULL;",
            )?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (8, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 9 {
        let has_work_items: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='work_items'",
            [],
            |r| r.get(0),
        )?;
        if has_work_items > 0 {
            conn.execute_batch(
                "UPDATE work_items
                 SET status = 'waiting',
                     waiting_since = COALESCE(waiting_since, updated_at)
                 WHERE status = 'needs_you';",
            )?;
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (9, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 10 {
        let has_bots: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='bots'",
            [],
            |r| r.get(0),
        )?;
        if has_bots > 0 {
            let mut has_col = false;
            {
                let mut stmt = conn.prepare("PRAGMA table_info(bots)")?;
                let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
                for c in cols.flatten() {
                    if c == "working_dirs_json" {
                        has_col = true;
                        break;
                    }
                }
            }
            if !has_col {
                conn.execute_batch("ALTER TABLE bots ADD COLUMN working_dirs_json TEXT;")?;
            }
            let rows: Vec<(String, String)> = {
                let mut stmt = conn.prepare(
                    "SELECT id, default_cwd FROM bots
                     WHERE default_cwd IS NOT NULL AND TRIM(default_cwd) != ''
                       AND working_dirs_json IS NULL",
                )?;
                let mapped = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                let mut out = Vec::new();
                for row in mapped {
                    out.push(row?);
                }
                out
            };
            for (id, cwd) in rows {
                let trimmed = cwd.trim();
                if !trimmed.is_empty() {
                    let encoded = serde_json::to_string(&vec![trimmed])
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                    conn.execute(
                        "UPDATE bots SET working_dirs_json = ?1 WHERE id = ?2",
                        rusqlite::params![encoded, id],
                    )?;
                }
            }
        }
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (10, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 11 {
        ensure_column_if_table_exists(
            conn,
            "automations",
            "description",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (11, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 12 {
        ensure_column_if_table_exists(conn, "mail_messages", "from_chat_id", "TEXT")?;
        ensure_index_if_table_exists(
            conn,
            "idx_mail_to_chat",
            "mail_messages",
            "to_chat_id, wake_state, created_at ASC",
        )?;
        ensure_index_if_table_exists(
            conn,
            "idx_mail_from_to_thread",
            "mail_messages",
            "from_addr, to_addr, thread_key, created_at DESC",
        )?;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (12, ?1)",
            [now_unix_ms()],
        )?;
    }
    if current < 13 {
        ensure_column_if_table_exists(
            conn,
            "mail_messages",
            "urgency",
            "TEXT NOT NULL DEFAULT 'normal'",
        )?;
        let has_mail: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='mail_messages'",
            [],
            |r| r.get(0),
        )?;
        if has_mail > 0 {
            conn.execute_batch(
                "UPDATE mail_messages SET urgency = 'passive' WHERE wake_mode = 'passive' AND wake_state IS NULL;",
            )?;
        }
        ensure_index_if_table_exists(
            conn,
            "idx_mail_wake_urgency",
            "mail_messages",
            "wake_state, urgency, to_addr, created_at ASC",
        )?;
        conn.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (13, ?1)",
            [now_unix_ms()],
        )?;
    }
    Ok(())
}
