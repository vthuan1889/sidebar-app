use rusqlite::{OptionalExtension, params};
use tern_bot_proto::{
    AgentModelProfile, AutomationExecConfig, BotChatSummary, BotRole, BotRunStatus, BotSummary,
    BotWorkerSummary, HostBotStatus, HostTransportKind, RemoteInstallState,
};

use crate::paths::now_unix_ms;

use super::Db;

#[derive(Clone, Debug)]
pub struct BotRecord {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub host_name: String,
    pub agent: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub automation_config: AutomationExecConfig,
    pub role: BotRole,
    pub purpose: String,
    pub paused: bool,
    pub default_cwd: Option<String>,
    pub working_dirs: Vec<String>,
    pub avatar_color: String,
    pub home_chat_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl BotRecord {
    pub fn base_profile(&self) -> AgentModelProfile {
        AgentModelProfile {
            agent: Some(self.agent.clone()),
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct MemoryHistoryEntry {
    pub id: String,
    pub bot_id: String,
    pub kind: String,
    pub before_text: String,
    pub after_text: String,
    pub summary: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct RemoteHostRecord {
    pub name: String,
    pub address: Option<String>,
    pub tern_host_id: Option<u64>,
    pub transport: HostTransportKind,
    pub state: String,
    pub max_concurrent_workers: u32,
    pub enabled: bool,
    pub auto_update: bool,
    pub install_state: RemoteInstallState,
    pub install_step: Option<String>,
    pub remote_os: Option<String>,
    pub remote_arch: Option<String>,
    pub remote_bin_path: Option<String>,
    pub installed_build_id: Option<String>,
    pub last_error: Option<String>,
    pub last_failed_build_id: Option<String>,
    pub installed_plugin_version: Option<String>,
    pub has_tern: Option<bool>,
    pub plugin_linked: bool,
    pub updated_at: i64,
}

pub fn pick_avatar_color(slug: &str) -> &'static str {
    const PALETTE: &[&str] = &[
        "#58a6ff", "#4cc9e8", "#a371f7", "#7dd387", "#f6b93b", "#ff7b72", "#d2a8ff",
    ];
    let sum: usize = slug.bytes().map(|b| b as usize).sum();
    PALETTE[sum % PALETTE.len()]
}

impl Db {
    pub fn insert_bot(&self, rec: &BotRecord) -> Result<(), String> {
        let auto_cfg_json = encode_auto_cfg(&rec.automation_config)?;
        let synced_default_cwd = rec
            .working_dirs
            .first()
            .cloned()
            .or_else(|| rec.default_cwd.clone());
        let working_dirs_json = encode_working_dirs(&rec.working_dirs)?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO bots (
                id, slug, name, host_name, agent, model, effort, automation_config_json, role, purpose,
                paused, default_cwd, working_dirs_json, avatar_color, home_chat_id, created_at, updated_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            params![
                rec.id,
                rec.slug,
                rec.name,
                rec.host_name,
                rec.agent,
                rec.model,
                rec.effort,
                auto_cfg_json,
                rec.role.as_str(),
                rec.purpose,
                if rec.paused { 1 } else { 0 },
                synced_default_cwd,
                working_dirs_json,
                rec.avatar_color,
                rec.home_chat_id,
                rec.created_at,
                rec.updated_at,
            ],
        )
        .map_err(|e| format!("insert bot failed: {e}"))?;
        Ok(())
    }

    pub fn get_bot_by_slug(&self, slug: &str) -> Result<Option<BotRecord>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, slug, name, host_name, agent, model, effort, role, purpose,
                    paused, default_cwd, avatar_color, home_chat_id, created_at, updated_at,
                    automation_config_json, working_dirs_json
             FROM bots WHERE slug = ?1",
            [slug],
            row_to_bot_record,
        )
        .optional()
        .map_err(|e| format!("query bot failed: {e}"))
    }

    pub fn list_bot_records(&self) -> Result<Vec<BotRecord>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, slug, name, host_name, agent, model, effort, role, purpose,
                        paused, default_cwd, avatar_color, home_chat_id, created_at, updated_at,
                        automation_config_json, working_dirs_json
                 FROM bots
                 ORDER BY CASE WHEN role = 'orchestrator' THEN 0 ELSE 1 END, created_at ASC",
            )
            .map_err(|e| format!("prepare bots failed: {e}"))?;
        let rows = stmt
            .query_map([], row_to_bot_record)
            .map_err(|e| format!("query bots failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read bot row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn update_bot_fields(
        &self,
        slug: &str,
        agent: Option<&str>,
        model: Option<Option<&str>>,
        effort: Option<Option<&str>>,
        purpose: Option<&str>,
        role: Option<BotRole>,
    ) -> Result<BotRecord, String> {
        self.update_bot_fields_with_auto_cfg(slug, agent, model, effort, purpose, role, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_bot_fields_with_auto_cfg(
        &self,
        slug: &str,
        agent: Option<&str>,
        model: Option<Option<&str>>,
        effort: Option<Option<&str>>,
        purpose: Option<&str>,
        role: Option<BotRole>,
        automation_config: Option<&AutomationExecConfig>,
    ) -> Result<BotRecord, String> {
        let mut cur = self
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        if let Some(a) = agent {
            if !cur.agent.eq_ignore_ascii_case(a) {
                cur.model = None;
                cur.effort = None;
            }
            cur.agent = a.to_string();
        }
        if let Some(m) = model {
            cur.model = m.map(ToString::to_string);
        }
        if let Some(e) = effort {
            cur.effort = e.map(ToString::to_string);
        }
        if let Some(p) = purpose {
            cur.purpose = p.to_string();
        }
        if let Some(r) = role {
            cur.role = r;
        }
        if let Some(ac) = automation_config {
            cur.automation_config = ac.normalized();
        }
        let auto_cfg_json = encode_auto_cfg(&cur.automation_config)?;
        cur.updated_at = now_unix_ms();
        let conn = self.conn();
        conn.execute(
            "UPDATE bots SET agent=?1, model=?2, effort=?3, purpose=?4, role=?5, automation_config_json=?6, updated_at=?7 WHERE slug=?8",
            params![
                cur.agent,
                cur.model,
                cur.effort,
                cur.purpose,
                cur.role.as_str(),
                auto_cfg_json,
                cur.updated_at,
                slug
            ],
        )
        .map_err(|e| format!("update bot failed: {e}"))?;
        Ok(cur)
    }

    pub fn set_bot_working_dirs(
        &self,
        slug: &str,
        working_dirs: Vec<String>,
    ) -> Result<BotRecord, String> {
        let mut cur = self
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        cur.default_cwd = working_dirs.first().cloned();
        let encoded = encode_working_dirs(&working_dirs)?;
        cur.working_dirs = working_dirs;
        cur.updated_at = now_unix_ms();
        let conn = self.conn();
        conn.execute(
            "UPDATE bots SET working_dirs_json=?1, default_cwd=?2, updated_at=?3 WHERE slug=?4",
            params![encoded, cur.default_cwd, cur.updated_at, slug],
        )
        .map_err(|e| format!("update bot working_dirs failed: {e}"))?;
        Ok(cur)
    }

    pub fn set_bot_paused(&self, slug: &str, paused: bool) -> Result<BotRecord, String> {
        let mut cur = self
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        cur.paused = paused;
        cur.updated_at = now_unix_ms();
        let conn = self.conn();
        conn.execute(
            "UPDATE bots SET paused=?1, updated_at=?2 WHERE slug=?3",
            params![if paused { 1 } else { 0 }, cur.updated_at, slug],
        )
        .map_err(|e| format!("pause bot failed: {e}"))?;
        Ok(cur)
    }

    pub fn delete_bot(&self, slug: &str) -> Result<Option<BotRecord>, String> {
        let existing = self.get_bot_by_slug(slug)?;
        if existing.is_some() {
            let conn = self.conn();
            conn.execute("DELETE FROM bots WHERE slug = ?1", [slug])
                .map_err(|e| format!("delete bot failed: {e}"))?;
        }
        Ok(existing)
    }

    pub fn ensure_home_chat(&self, bot: &BotRecord) -> Result<BotChatSummary, String> {
        let mut found = if let Some(chat_id) = &bot.home_chat_id {
            self.get_chat(chat_id)?
        } else {
            None
        };
        if found.is_none() {
            let chats = self.list_chats(&bot.id, false)?;
            if let Some(home) = chats.into_iter().find(|c| c.kind == "home") {
                let conn = self.conn();
                conn.execute(
                    "UPDATE bots SET home_chat_id=?1 WHERE id=?2",
                    params![home.id, bot.id],
                )
                .map_err(|e| format!("link home chat failed: {e}"))?;
                found = Some(home);
            }
        }
        let mut chat = match found {
            Some(c) => c,
            None => {
                let init_sid = bot
                    .agent
                    .eq_ignore_ascii_case("omp")
                    .then(|| uuid::Uuid::new_v4().to_string());
                let created = self.create_thread_chat(
                    &bot.id,
                    "home",
                    &format!("{} Chat", bot.name),
                    &bot.agent,
                    Some(format!("bot:{}", bot.slug)),
                    Some("home"),
                    init_sid.as_deref(),
                )?;
                let conn = self.conn();
                conn.execute(
                    "UPDATE bots SET home_chat_id=?1 WHERE id=?2",
                    params![created.id, bot.id],
                )
                .map_err(|e| format!("save home chat id failed: {e}"))?;
                created
            }
        };
        if chat.thread_key.as_deref() != Some("home") {
            let conn = self.conn();
            conn.execute(
                "UPDATE bot_chats SET thread_key = 'home' WHERE id = ?1 AND (thread_key IS NULL OR thread_key = '')",
                [&chat.id],
            )
            .map_err(|e| format!("set home thread_key failed: {e}"))?;
            chat.thread_key = Some("home".into());
        }
        if chat.provider_session_id.is_none() && chat.agent.eq_ignore_ascii_case("omp") {
            let sid = uuid::Uuid::new_v4().to_string();
            self.set_chat_provider_session_id(&chat.id, Some(&sid))?;
            chat.provider_session_id = Some(sid);
        }
        Ok(chat)
    }

    pub fn create_chat(
        &self,
        bot_id: &str,
        kind: &str,
        title: &str,
        agent: &str,
        tern_session_name: Option<String>,
    ) -> Result<BotChatSummary, String> {
        let thread_key = (kind == "home").then_some("home");
        self.create_thread_chat(
            bot_id,
            kind,
            title,
            agent,
            tern_session_name,
            thread_key,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_thread_chat(
        &self,
        bot_id: &str,
        kind: &str,
        title: &str,
        agent: &str,
        tern_session_name: Option<String>,
        thread_key: Option<&str>,
        provider_session_id: Option<&str>,
    ) -> Result<BotChatSummary, String> {
        let now = now_unix_ms();
        let id = format!("chat_{}", uuid::Uuid::new_v4().simple());
        let conn = self.conn();
        conn.execute(
            "INSERT INTO bot_chats (
                id, bot_id, kind, title, tern_session_name, agent, provider_session_id, thread_key, status, updated_at
            ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'open',?9)",
            params![
                id,
                bot_id,
                kind,
                title,
                tern_session_name,
                agent,
                provider_session_id,
                thread_key,
                now
            ],
        )
        .map_err(|e| format!("create chat failed: {e}"))?;
        Ok(BotChatSummary {
            id,
            bot_id: bot_id.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            tern_session_name,
            tern_pane_id: None,
            provider_session_id: provider_session_id.map(ToString::to_string),
            thread_key: thread_key.map(ToString::to_string),
            agent: agent.to_string(),
            status: "open".to_string(),
            last_ask: None,
            last_answer: None,
            updated_at: now,
            headless_state: None,
            headless_pid: None,
            headless_pane_id: None,
            headless_started_at: None,
            last_headless_at: None,
            last_headless_error: None,
        })
    }

    pub fn get_chat(&self, chat_id: &str) -> Result<Option<BotChatSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                    last_ask, last_answer, updated_at, provider_session_id, thread_key,
                    last_headless_at, last_headless_status, last_headless_error
             FROM bot_chats WHERE id = ?1",
            [chat_id],
            row_to_chat_summary,
        )
        .optional()
        .map_err(|e| format!("query chat failed: {e}"))
    }

    pub fn get_chat_by_pane(&self, pane_id: u64) -> Result<Option<BotChatSummary>, String> {
        let conn = self.conn();
        let exact = conn
            .query_row(
                "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                        last_ask, last_answer, updated_at, provider_session_id, thread_key,
                        last_headless_at, last_headless_status, last_headless_error
                 FROM bot_chats WHERE tern_pane_id = ?1 ORDER BY updated_at DESC LIMIT 1",
                [pane_id as i64],
                row_to_chat_summary,
            )
            .optional()
            .map_err(|e| format!("query chat by pane failed: {e}"))?;
        if exact.is_some() || pane_id == 0 || pane_id >= 1_048_576 {
            return Ok(exact);
        }
        conn.query_row(
            "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                    last_ask, last_answer, updated_at, provider_session_id, thread_key,
                    last_headless_at, last_headless_status, last_headless_error
             FROM bot_chats
             WHERE tern_pane_id IS NOT NULL AND (tern_pane_id & 1048575) = ?1
             ORDER BY updated_at DESC LIMIT 1",
            [pane_id as i64],
            row_to_chat_summary,
        )
        .optional()
        .map_err(|e| format!("query chat by pane low20 failed: {e}"))
    }

    pub fn get_chat_by_pane_for_bot(
        &self,
        bot_id: &str,
        pane_id: u64,
    ) -> Result<Option<BotChatSummary>, String> {
        let conn = self.conn();
        let exact = conn
            .query_row(
                "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                        last_ask, last_answer, updated_at, provider_session_id, thread_key,
                        last_headless_at, last_headless_status, last_headless_error
                 FROM bot_chats
                 WHERE bot_id = ?1 AND tern_pane_id = ?2
                 ORDER BY updated_at DESC LIMIT 1",
                params![bot_id, pane_id as i64],
                row_to_chat_summary,
            )
            .optional()
            .map_err(|e| format!("query chat by pane for bot failed: {e}"))?;
        if exact.is_some() || pane_id == 0 || pane_id >= 1_048_576 {
            return Ok(exact);
        }
        conn.query_row(
            "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                    last_ask, last_answer, updated_at, provider_session_id, thread_key,
                    last_headless_at, last_headless_status, last_headless_error
             FROM bot_chats
             WHERE bot_id = ?1 AND tern_pane_id IS NOT NULL AND (tern_pane_id & 1048575) = ?2
             ORDER BY updated_at DESC LIMIT 1",
            params![bot_id, pane_id as i64],
            row_to_chat_summary,
        )
        .optional()
        .map_err(|e| format!("query chat by pane low20 for bot failed: {e}"))
    }

    pub fn find_chat_by_thread(
        &self,
        bot_id: &str,
        thread_key: &str,
    ) -> Result<Option<BotChatSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                    last_ask, last_answer, updated_at, provider_session_id, thread_key,
                    last_headless_at, last_headless_status, last_headless_error
             FROM bot_chats
             WHERE bot_id = ?1 AND thread_key = ?2 AND status != 'closed'
             ORDER BY updated_at DESC LIMIT 1",
            params![bot_id, thread_key],
            row_to_chat_summary,
        )
        .optional()
        .map_err(|e| format!("query chat by thread failed: {e}"))
    }

    pub fn list_chats(&self, bot_id: &str, include_closed: bool) -> Result<Vec<BotChatSummary>, String> {
        let conn = self.conn();
        let sql = if include_closed {
            "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                    last_ask, last_answer, updated_at, provider_session_id, thread_key,
                    last_headless_at, last_headless_status, last_headless_error
             FROM bot_chats WHERE bot_id = ?1 ORDER BY CASE WHEN kind='home' THEN 0 ELSE 1 END, updated_at DESC"
        } else {
            "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                    last_ask, last_answer, updated_at, provider_session_id, thread_key,
                    last_headless_at, last_headless_status, last_headless_error
             FROM bot_chats WHERE bot_id = ?1 AND status != 'closed' ORDER BY CASE WHEN kind='home' THEN 0 ELSE 1 END, updated_at DESC"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| format!("prepare chats failed: {e}"))?;
        let rows = stmt
            .query_map([bot_id], row_to_chat_summary)
            .map_err(|e| format!("query chats failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read chat row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn set_chat_provider_session_id(
        &self,
        chat_id: &str,
        provider_session_id: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_chats SET provider_session_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![provider_session_id, now_unix_ms(), chat_id],
        )
        .map_err(|e| format!("update provider_session_id failed: {e}"))?;
        Ok(())
    }

    pub fn set_chat_status(
        &self,
        chat_id: &str,
        status: &str,
        last_answer: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_chats
             SET status = ?1,
                 last_answer = COALESCE(?2, last_answer),
                 updated_at = ?3
             WHERE id = ?4",
            params![status, last_answer, now_unix_ms(), chat_id],
        )
        .map_err(|e| format!("update chat status failed: {e}"))?;
        Ok(())
    }

    pub fn mark_headless_started(&self, chat_id: &str, started_ms: i64) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_chats
             SET status = 'working',
                 last_headless_at = ?1,
                 last_headless_status = 'running',
                 last_headless_error = NULL,
                 updated_at = ?2
             WHERE id = ?3",
            params![started_ms, now_unix_ms(), chat_id],
        )
        .map_err(|e| format!("mark headless started failed: {e}"))?;
        Ok(())
    }

    pub fn mark_headless_finished(
        &self,
        chat_id: &str,
        headless_status: &str,
        error: Option<&str>,
        last_answer: Option<&str>,
    ) -> Result<(), String> {
        let now = now_unix_ms();
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_chats
             SET status = CASE WHEN tern_pane_id IS NULL THEN 'open' ELSE status END,
                 last_headless_at = ?1,
                 last_headless_status = ?2,
                 last_headless_error = ?3,
                 last_answer = COALESCE(?4, last_answer),
                 updated_at = ?1
             WHERE id = ?5",
            params![now, headless_status, error, last_answer, chat_id],
        )
        .map_err(|e| format!("mark headless finished failed: {e}"))?;
        Ok(())
    }

    pub fn count_working_headless_chats(&self, bot_id: &str, exclude_chat_id: &str) -> Result<u32, String> {
        let conn = self.conn();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bot_chats
                 WHERE bot_id = ?1 AND id != ?2 AND status = 'working' AND tern_pane_id IS NULL",
                params![bot_id, exclude_chat_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("count working headless chats failed: {e}"))?;
        Ok(n.max(0) as u32)
    }

    pub fn update_chat_pane(
        &self,
        chat_id: &str,
        tern_session_name: Option<&str>,
        tern_pane_id: Option<u64>,
        status: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        let now = now_unix_ms();
        conn.execute(
            "UPDATE bot_chats
             SET tern_session_name = COALESCE(?1, tern_session_name),
                 tern_pane_id = COALESCE(?2, tern_pane_id),
                 status = COALESCE(?3, status),
                 updated_at = ?4
             WHERE id = ?5",
            params![
                tern_session_name,
                tern_pane_id.map(|v| v as i64),
                status,
                now,
                chat_id
            ],
        )
        .map_err(|e| format!("update chat pane failed: {e}"))?;
        Ok(())
    }

    pub fn update_chat_status_by_pane(&self, pane_id: u64, status: &str) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_chats SET status = ?1, updated_at = ?2 WHERE tern_pane_id = ?3",
            params![status, now_unix_ms(), pane_id as i64],
        )
        .map_err(|e| format!("update chat status failed: {e}"))?;
        Ok(())
    }

    pub fn clear_closed_pane_id(&self, pane_id: u64) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_chats SET tern_pane_id = NULL, status = 'open', updated_at = ?1 WHERE tern_pane_id = ?2",
            params![now_unix_ms(), pane_id as i64],
        )
        .map_err(|e| format!("clear closed pane failed: {e}"))?;
        Ok(())
    }

    pub fn reconcile_live_panes(
        &self,
        live_pane_ids: &[u64],
        grace_cutoff_ms: i64,
    ) -> Result<usize, String> {
        let live_set: std::collections::HashSet<u64> = live_pane_ids.iter().copied().collect();
        let now = now_unix_ms();
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin reconcile_live_panes tx failed: {e}"))?;
        let candidates: Vec<(String, i64)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, tern_pane_id
                     FROM bot_chats
                     WHERE tern_pane_id IS NOT NULL AND updated_at < ?1",
                )
                .map_err(|e| format!("prepare reconcile_live_panes failed: {e}"))?;
            let rows = stmt
                .query_map([grace_cutoff_ms], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| format!("query reconcile_live_panes failed: {e}"))?;
            let mut v = Vec::new();
            for r in rows {
                v.push(r.map_err(|e| format!("read reconcile_live_panes row: {e}"))?);
            }
            v
        };
        let mut cleared = 0usize;
        for (chat_id, pid_i) in candidates {
            let pid = u64::try_from(pid_i).unwrap_or(0);
            if live_set.contains(&pid) {
                continue;
            }
            let n = tx
                .execute(
                    "UPDATE bot_chats
                     SET tern_pane_id = NULL,
                         status = CASE WHEN status IN ('working', 'waiting') THEN 'open' ELSE status END,
                         updated_at = ?1
                     WHERE id = ?2 AND tern_pane_id = ?3",
                    params![now, chat_id, pid_i],
                )
                .map_err(|e| format!("clear stale pane failed: {e}"))?;
            cleared += n;
        }
        tx.commit()
            .map_err(|e| format!("commit reconcile_live_panes tx failed: {e}"))?;
        Ok(cleared)
    }

    pub fn record_memory_change(
        &self,
        bot_id: &str,
        kind: &str,
        before_text: &str,
        after_text: &str,
        summary: &str,
    ) -> Result<String, String> {
        let id = format!("mh_{}", uuid::Uuid::new_v4().simple());
        let conn = self.conn();
        conn.execute(
            "INSERT INTO memory_history (id, bot_id, kind, before_text, after_text, summary, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![id, bot_id, kind, before_text, after_text, summary, now_unix_ms()],
        )
        .map_err(|e| format!("record memory history failed: {e}"))?;
        Ok(id)
    }

    pub fn list_memory_history(&self, bot_id: &str, limit: usize) -> Result<Vec<MemoryHistoryEntry>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, bot_id, kind, before_text, after_text, summary, created_at
                 FROM memory_history WHERE bot_id = ?1 ORDER BY created_at DESC LIMIT ?2",
            )
            .map_err(|e| format!("prepare memory history failed: {e}"))?;
        let rows = stmt
            .query_map(params![bot_id, limit as i64], |r| {
                Ok(MemoryHistoryEntry {
                    id: r.get(0)?,
                    bot_id: r.get(1)?,
                    kind: r.get(2)?,
                    before_text: r.get(3)?,
                    after_text: r.get(4)?,
                    summary: r.get(5)?,
                    created_at: r.get(6)?,
                })
            })
            .map_err(|e| format!("query memory history failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read memory history row: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_bot_workers(&self, bot_id: &str) -> Result<Vec<BotWorkerSummary>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT d.id, d.task_id, t.title, d.target_host, d.agent, d.status,
                        d.tern_session_name, d.tern_pane_id, d.git_branch, d.progress_note, d.started_at
                 FROM dispatches d
                 JOIN tasks t ON t.id = d.task_id
                 JOIN runs r ON r.id = d.run_id
                 WHERE r.bot_id = ?1
                 ORDER BY d.started_at DESC
                 LIMIT 30",
            )
            .map_err(|e| format!("prepare workers failed: {e}"))?;
        let rows = stmt
            .query_map([bot_id], |r| {
                let pid: Option<i64> = r.get(7)?;
                Ok(BotWorkerSummary {
                    dispatch_id: r.get(0)?,
                    task_id: r.get(1)?,
                    title: r.get(2)?,
                    host_name: r.get(3)?,
                    agent: r.get(4)?,
                    status: r.get(5)?,
                    tern_session_name: r.get(6)?,
                    tern_pane_id: pid.and_then(|v| u64::try_from(v).ok()),
                    worktree_branch: r.get(8)?,
                    progress_note: r.get(9)?,
                    started_at: r.get(10)?,
                })
            })
            .map_err(|e| format!("query workers failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read worker row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_bots_summary(&self) -> Result<Vec<BotSummary>, String> {
        let records = self.list_bot_records()?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let mut chats_by_bot: std::collections::HashMap<String, Vec<BotChatSummary>> =
            std::collections::HashMap::new();
        let mut workers_by_bot: std::collections::HashMap<String, Vec<BotWorkerSummary>> =
            std::collections::HashMap::new();
        let mut item_counts_by_bot: std::collections::HashMap<String, u32> =
            std::collections::HashMap::new();
        {
            let conn = self.conn();
            // Bulk chats query (all non-closed chats, preserving per-bot sort order).
            let mut cstmt = conn
                .prepare(
                    "SELECT id, bot_id, kind, title, tern_session_name, tern_pane_id, agent, status,
                            last_ask, last_answer, updated_at, provider_session_id, thread_key,
                            last_headless_at, last_headless_status, last_headless_error
                     FROM bot_chats
                     WHERE status != 'closed'
                     ORDER BY CASE WHEN kind='home' THEN 0 ELSE 1 END, updated_at DESC",
                )
                .map_err(|e| format!("prepare bulk chats failed: {e}"))?;
            let crows = cstmt
                .query_map([], row_to_chat_summary)
                .map_err(|e| format!("query bulk chats failed: {e}"))?;
            for r in crows {
                let c = r.map_err(|e| format!("read bulk chat row failed: {e}"))?;
                chats_by_bot.entry(c.bot_id.clone()).or_default().push(c);
            }
            drop(cstmt);

            // Bulk workers query (top 30 dispatches per bot).
            let mut wstmt = conn
                .prepare(
                    "SELECT bot_id, id, task_id, title, target_host, agent, status,
                            tern_session_name, tern_pane_id, git_branch, progress_note, started_at
                     FROM (
                         SELECT r.bot_id AS bot_id,
                                d.id, d.task_id, t.title, d.target_host, d.agent, d.status,
                                d.tern_session_name, d.tern_pane_id, d.git_branch, d.progress_note, d.started_at,
                                ROW_NUMBER() OVER (PARTITION BY r.bot_id ORDER BY d.started_at DESC) AS rn
                         FROM dispatches d
                         JOIN tasks t ON t.id = d.task_id
                         JOIN runs r ON r.id = d.run_id
                     )
                     WHERE rn <= 30
                     ORDER BY started_at DESC",
                )
                .map_err(|e| format!("prepare bulk workers failed: {e}"))?;
            let wrows = wstmt
                .query_map([], |r| {
                    let bot_id: String = r.get(0)?;
                    let pid: Option<i64> = r.get(8)?;
                    Ok((
                        bot_id,
                        BotWorkerSummary {
                            dispatch_id: r.get(1)?,
                            task_id: r.get(2)?,
                            title: r.get(3)?,
                            host_name: r.get(4)?,
                            agent: r.get(5)?,
                            status: r.get(6)?,
                            tern_session_name: r.get(7)?,
                            tern_pane_id: pid.and_then(|v| u64::try_from(v).ok()),
                            worktree_branch: r.get(9)?,
                            progress_note: r.get(10)?,
                            started_at: r.get(11)?,
                        },
                    ))
                })
                .map_err(|e| format!("query bulk workers failed: {e}"))?;
            for r in wrows {
                let (bid, w) = r.map_err(|e| format!("read bulk worker row failed: {e}"))?;
                workers_by_bot.entry(bid).or_default().push(w);
            }
            drop(wstmt);

            // Bulk item counts per bot (open items only).
            let mut istmt = conn
                .prepare(
                    "SELECT owner_bot_id,
                            SUM(CASE WHEN status NOT IN ('done','canceled') THEN 1 ELSE 0 END)
                     FROM work_items
                     GROUP BY owner_bot_id",
                )
                .map_err(|e| format!("prepare bulk item counts failed: {e}"))?;
            let irows = istmt
                .query_map([], |r| {
                    let bid: String = r.get(0)?;
                    let open: i64 = r.get(1)?;
                    Ok((bid, open.max(0) as u32))
                })
                .map_err(|e| format!("query bulk item counts failed: {e}"))?;
            for r in irows {
                let (bid, open) = r.map_err(|e| format!("read bulk item count row failed: {e}"))?;
                item_counts_by_bot.insert(bid, open);
            }
        }

        let mut out = Vec::with_capacity(records.len());
        for rec in records {
            let chats = chats_by_bot.remove(&rec.id).unwrap_or_default();
            let workers = workers_by_bot.remove(&rec.id).unwrap_or_default();
            let open_items_count = item_counts_by_bot.remove(&rec.id).unwrap_or(0);
            let any_chat_working = chats.iter().any(|c| c.status == "working");
            let any_worker_working = workers.iter().any(|w| {
                matches!(
                    w.status.as_str(),
                    "spawning" | "running" | "waiting_reply" | "waiting_input"
                )
            });
            let status = if rec.paused {
                BotRunStatus::Paused
            } else if any_chat_working || any_worker_working {
                BotRunStatus::Working
            } else {
                BotRunStatus::Idle
            };
            out.push(BotSummary {
                id: rec.id,
                slug: rec.slug,
                name: rec.name,
                host_name: rec.host_name,
                agent: rec.agent,
                model: rec.model,
                effort: rec.effort,
                automation_config: rec.automation_config,
                role: rec.role,
                purpose: rec.purpose,
                paused: rec.paused,
                status,
                avatar_color: rec.avatar_color,
                home_chat_id: rec.home_chat_id,
                home_dir: None,
                working_dirs: rec.working_dirs,
                chats,
                workers,
                open_items_count,
                unread_mail_count: 0,
                failed_mail_count: 0,
                updated_at: rec.updated_at,
            });
        }
        Ok(out)
    }

    pub fn upsert_remote_host(
        &self,
        name: &str,
        address: Option<&str>,
        tern_host_id: Option<u64>,
        transport: HostTransportKind,
        state: &str,
    ) -> Result<(), String> {
        let now = now_unix_ms();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO remote_hosts (name, address, tern_host_id, transport, state, last_seen_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(name) DO UPDATE SET
                address = COALESCE(?2, remote_hosts.address),
                tern_host_id = COALESCE(?3, remote_hosts.tern_host_id),
                transport = ?4,
                state = ?5,
                last_seen_at = ?6,
                updated_at = ?6",
            params![
                name,
                address,
                tern_host_id.map(|v| v as i64),
                transport_to_str(transport),
                state,
                now
            ],
        )
        .map_err(|e| format!("upsert remote_host failed: {e}"))?;
        Ok(())
    }

    pub fn get_remote_host(&self, name: &str) -> Result<Option<RemoteHostRecord>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT name, address, tern_host_id, transport, state, max_concurrent_workers,
                    enabled, auto_update, install_state, install_step, remote_os, remote_arch,
                    remote_bin_path, installed_build_id, last_error, last_failed_build_id,
                    updated_at, installed_plugin_version, has_tern, plugin_linked
             FROM remote_hosts WHERE LOWER(name) = LOWER(?1)",
            [name],
            row_to_remote_host_record,
        )
        .optional()
        .map_err(|e| format!("get remote_host failed: {e}"))
    }

    pub fn list_remote_host_records(&self) -> Result<Vec<RemoteHostRecord>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT name, address, tern_host_id, transport, state, max_concurrent_workers,
                        enabled, auto_update, install_state, install_step, remote_os, remote_arch,
                        remote_bin_path, installed_build_id, last_error, last_failed_build_id,
                        updated_at, installed_plugin_version, has_tern, plugin_linked
                 FROM remote_hosts ORDER BY name ASC",
            )
            .map_err(|e| format!("prepare remote_host_records failed: {e}"))?;
        let rows = stmt
            .query_map([], row_to_remote_host_record)
            .map_err(|e| format!("query remote_host_records failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read remote_host_record row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn set_remote_host_enabled(&self, name: &str, enabled: bool) -> Result<(), String> {
        let now = now_unix_ms();
        let conn = self.conn();
        let existing: Option<String> = conn
            .query_row(
                "SELECT name FROM remote_hosts WHERE LOWER(name) = LOWER(?1)",
                [name],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("check remote_host failed: {e}"))?;
        if let Some(canonical) = existing {
            if enabled {
                conn.execute(
                    "UPDATE remote_hosts
                     SET enabled = 1,
                         last_error = NULL,
                         last_failed_build_id = NULL,
                         updated_at = ?2
                     WHERE name = ?1",
                    params![canonical, now],
                )
                .map_err(|e| format!("enable remote_host failed: {e}"))?;
            } else {
                conn.execute(
                    "UPDATE remote_hosts
                     SET enabled = 0,
                         install_state = 'disabled',
                         install_step = NULL,
                         last_error = NULL,
                         last_failed_build_id = NULL,
                         updated_at = ?2
                     WHERE name = ?1",
                    params![canonical, now],
                )
                .map_err(|e| format!("disable remote_host failed: {e}"))?;
            }
        } else {
            let st = if enabled { "installing" } else { "disabled" };
            conn.execute(
                "INSERT INTO remote_hosts (name, enabled, auto_update, install_state, updated_at)
                 VALUES (?1, ?2, 1, ?3, ?4)",
                params![name, if enabled { 1 } else { 0 }, st, now],
            )
            .map_err(|e| format!("insert remote_host enabled failed: {e}"))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_remote_host_install(
        &self,
        name: &str,
        state: RemoteInstallState,
        step: Option<&str>,
        remote_os: Option<&str>,
        remote_arch: Option<&str>,
        remote_bin_path: Option<&str>,
        installed_build_id: Option<&str>,
        last_error: Option<&str>,
        last_failed_build_id: Option<Option<&str>>,
    ) -> Result<(), String> {
        let now = now_unix_ms();
        let conn = self.conn();
        let canonical: String = conn
            .query_row(
                "SELECT name FROM remote_hosts WHERE LOWER(name) = LOWER(?1)",
                [name],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("lookup remote_host failed: {e}"))?
            .unwrap_or_else(|| name.to_string());
        let (set_failed, failed_val) = match last_failed_build_id {
            Some(v) => (1i64, v),
            None => (0i64, None),
        };
        conn.execute(
            "UPDATE remote_hosts
             SET install_state = ?2,
                 install_step = ?3,
                 remote_os = COALESCE(?4, remote_os),
                 remote_arch = COALESCE(?5, remote_arch),
                 remote_bin_path = COALESCE(?6, remote_bin_path),
                 installed_build_id = COALESCE(?7, installed_build_id),
                 last_error = ?8,
                 last_failed_build_id = CASE WHEN ?9 = 1 THEN ?10 ELSE last_failed_build_id END,
                 updated_at = ?11
             WHERE name = ?1",
            params![
                canonical,
                state.as_str(),
                step,
                remote_os,
                remote_arch,
                remote_bin_path,
                installed_build_id,
                last_error,
                set_failed,
                failed_val,
                now
            ],
        )
        .map_err(|e| format!("update remote_host_install failed: {e}"))?;
        Ok(())
    }

    pub fn recover_orphaned_remote_installs(
        &self,
        active_hosts: &[String],
        local_build_id: &str,
    ) -> Result<usize, String> {
        let now = now_unix_ms();
        let conn = self.conn();
        let mut sql = String::from(
            "UPDATE remote_hosts
             SET install_state = CASE
                     WHEN enabled = 0 THEN 'disabled'
                     WHEN installed_build_id = ? THEN 'ready'
                     ELSE 'outdated'
                 END,
                 install_step = NULL,
                 updated_at = ?
             WHERE install_state IN ('installing', 'updating')",
        );
        let mut args: Vec<rusqlite::types::Value> = vec![
            local_build_id.to_string().into(),
            now.into(),
        ];
        if !active_hosts.is_empty() {
            let placeholders = vec!["?"; active_hosts.len()].join(", ");
            sql.push_str(&format!(" AND LOWER(name) NOT IN ({placeholders})"));
            for h in active_hosts {
                args.push(h.to_ascii_lowercase().into());
            }
        }
        conn.execute(&sql, rusqlite::params_from_iter(args))
            .map_err(|e| format!("recover orphaned remote installs failed: {e}"))
    }

    pub fn update_remote_host_plugin(
        &self,
        name: &str,
        installed_plugin_version: Option<Option<&str>>,
        has_tern: Option<bool>,
        plugin_linked: Option<bool>,
    ) -> Result<(), String> {
        let now = now_unix_ms();
        let conn = self.conn();
        let canonical: String = conn
            .query_row(
                "SELECT name FROM remote_hosts WHERE LOWER(name) = LOWER(?1)",
                [name],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("lookup remote_host failed: {e}"))?
            .unwrap_or_else(|| name.to_string());
        let (set_ver, ver_val) = match installed_plugin_version {
            Some(v) => (1i64, v),
            None => (0i64, None),
        };
        let has_tern_i: Option<i64> = has_tern.map(|b| if b { 1 } else { 0 });
        let linked_i: Option<i64> = plugin_linked.map(|b| if b { 1 } else { 0 });
        conn.execute(
            "UPDATE remote_hosts
             SET installed_plugin_version = CASE WHEN ?2 = 1 THEN ?3 ELSE installed_plugin_version END,
                 has_tern = COALESCE(?4, has_tern),
                 plugin_linked = COALESCE(?5, plugin_linked),
                 updated_at = ?6
             WHERE name = ?1",
            params![canonical, set_ver, ver_val, has_tern_i, linked_i, now],
        )
        .map_err(|e| format!("update remote_host_plugin failed: {e}"))?;
        Ok(())
    }

    pub fn clear_remote_host_failed_build(&self, name: &str) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE remote_hosts SET last_failed_build_id = NULL, updated_at = ?2 WHERE LOWER(name) = LOWER(?1)",
            params![name, now_unix_ms()],
        )
        .map_err(|e| format!("clear failed build failed: {e}"))?;
        Ok(())
    }

    pub fn list_remote_hosts(&self) -> Result<Vec<HostBotStatus>, String> {
        Ok(self
            .list_remote_host_records()?
            .into_iter()
            .map(|r| HostBotStatus {
                host_name: r.name,
                host_kind: "remote".into(),
                address: r.address,
                transport: r.transport,
                online: r.enabled && r.state == "connected",
                rtt_ms: None,
                daemon_version: r.installed_build_id.clone(),
                max_concurrent_workers: r.max_concurrent_workers,
                active_workers: 0,
                last_error: r.last_error,
                enabled: r.enabled,
                auto_update: r.auto_update,
                install_state: r.install_state,
                install_step: r.install_step,
                remote_os: r.remote_os,
                remote_arch: r.remote_arch,
                remote_bin_path: r.remote_bin_path,
                installed_build_id: r.installed_build_id,
                update_available: false,
                installed_plugin_version: r.installed_plugin_version,
                plugin_update_available: false,
            })
            .collect())
    }
}

fn row_to_remote_host_record(r: &rusqlite::Row<'_>) -> rusqlite::Result<RemoteHostRecord> {
    let transport_s: String = r.get(3)?;
    let max_w: i64 = r.get(5)?;
    let enabled_i: i64 = r.get(6)?;
    let auto_i: i64 = r.get(7)?;
    let inst_s: String = r.get(8)?;
    let tid: Option<i64> = r.get(2)?;
    Ok(RemoteHostRecord {
        name: r.get(0)?,
        address: r.get(1)?,
        tern_host_id: tid.and_then(|v| u64::try_from(v).ok()),
        transport: str_to_transport(&transport_s),
        state: r.get(4)?,
        max_concurrent_workers: max_w.max(1) as u32,
        enabled: enabled_i != 0,
        auto_update: auto_i != 0,
        install_state: RemoteInstallState::from_str_lossy(&inst_s),
        install_step: r.get(9)?,
        remote_os: r.get(10)?,
        remote_arch: r.get(11)?,
        remote_bin_path: r.get(12)?,
        installed_build_id: r.get(13)?,
        last_error: r.get(14)?,
        last_failed_build_id: r.get(15)?,
        updated_at: r.get(16)?,
        installed_plugin_version: r.get(17)?,
        has_tern: r.get::<_, Option<i64>>(18)?.map(|v| v != 0),
        plugin_linked: r.get::<_, i64>(19)? != 0,
    })
}

fn transport_to_str(t: HostTransportKind) -> &'static str {
    match t {
        HostTransportKind::Local => "local",
        HostTransportKind::Ssh => "ssh",
        HostTransportKind::TernRelay => "tern_relay",
        HostTransportKind::ScopedGateway => "scoped_gateway",
        HostTransportKind::Unknown => "unknown",
    }
}

fn str_to_transport(s: &str) -> HostTransportKind {
    match s {
        "local" => HostTransportKind::Local,
        "ssh" => HostTransportKind::Ssh,
        "tern_relay" => HostTransportKind::TernRelay,
        "scoped_gateway" => HostTransportKind::ScopedGateway,
        _ => HostTransportKind::Unknown,
    }
}

fn encode_auto_cfg(cfg: &AutomationExecConfig) -> Result<Option<String>, String> {
    let norm = cfg.normalized();
    if norm.is_empty() {
        Ok(None)
    } else {
        serde_json::to_string(&norm)
            .map(Some)
            .map_err(|e| format!("encode automation_config failed: {e}"))
    }
}

fn decode_auto_cfg(raw: Option<String>) -> AutomationExecConfig {
    raw.and_then(|s| serde_json::from_str::<AutomationExecConfig>(&s).ok())
        .map(|c| c.normalized())
        .unwrap_or_default()
}

fn encode_working_dirs(dirs: &[String]) -> Result<Option<String>, String> {
    if dirs.is_empty() {
        Ok(None)
    } else {
        serde_json::to_string(dirs)
            .map(Some)
            .map_err(|e| format!("encode working_dirs failed: {e}"))
    }
}

fn decode_working_dirs(raw: Option<String>, fallback_default_cwd: Option<&str>) -> Vec<String> {
    let parsed: Vec<String> = match raw {
        Some(s) if !s.trim().is_empty() => {
            serde_json::from_str::<Vec<String>>(&s).unwrap_or_default()
        }
        _ => fallback_default_cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| vec![s.to_string()])
            .unwrap_or_default(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for d in parsed {
        let t = d.trim();
        if t.is_empty() {
            continue;
        }
        let k = crate::paths::dir_compare_key(t);
        if seen.insert(k) {
            out.push(t.to_string());
        }
    }
    out
}

fn row_to_bot_record(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotRecord> {
    let role_s: String = r.get(7)?;
    let paused_i: i64 = r.get(9)?;
    let default_cwd: Option<String> = r.get(10)?;
    let auto_cfg_raw: Option<String> = r.get(15)?;
    let working_dirs_raw: Option<String> = r.get(16)?;
    let working_dirs = decode_working_dirs(working_dirs_raw, default_cwd.as_deref());
    Ok(BotRecord {
        id: r.get(0)?,
        slug: r.get(1)?,
        name: r.get(2)?,
        host_name: r.get(3)?,
        agent: r.get(4)?,
        model: r.get(5)?,
        effort: r.get(6)?,
        automation_config: decode_auto_cfg(auto_cfg_raw),
        role: BotRole::from_str_lossy(&role_s),
        purpose: r.get(8)?,
        paused: paused_i != 0,
        default_cwd,
        working_dirs,
        avatar_color: r.get(11)?,
        home_chat_id: r.get(12)?,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

fn row_to_chat_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotChatSummary> {
    let pane_i: Option<i64> = r.get(5)?;
    Ok(BotChatSummary {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        kind: r.get(2)?,
        title: r.get(3)?,
        tern_session_name: r.get(4)?,
        tern_pane_id: pane_i.and_then(|v| u64::try_from(v).ok()),
        provider_session_id: r.get(11)?,
        thread_key: r.get(12)?,
        agent: r.get(6)?,
        status: r.get(7)?,
        last_ask: r.get(8)?,
        last_answer: r.get(9)?,
        updated_at: r.get(10)?,
        last_headless_at: r.get(13)?,
        headless_state: r.get(14)?,
        last_headless_error: r.get(15)?,
        headless_pid: None,
        headless_pane_id: None,
        headless_started_at: None,
    })
}
