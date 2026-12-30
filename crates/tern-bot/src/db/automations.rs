use rusqlite::{OptionalExtension, params};
use serde_json::Value;
use tern_bot_proto::{AutomationExecConfig, AutomationRunSummary, AutomationSummary};

use crate::paths::now_unix_ms;

use super::Db;

/// Finished runs kept per automation.
const AUTOMATION_RUN_RETENTION: i64 = 100;

#[derive(Clone, Debug)]
pub struct NewAutomationInput {
    pub bot_id: String,
    pub name: String,
    pub description: String,
    pub trigger_kind: String,
    pub trigger_spec: Value,
    pub target_chat_mode: String,
    pub prompt: String,
    pub exec_config: AutomationExecConfig,
    pub linked_item_id: Option<i64>,
    pub next_run_at: Option<i64>,
    pub expires_at: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct UpdateAutomationInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub trigger_kind: String,
    pub trigger_spec: Value,
    pub target_chat_mode: String,
    pub prompt: String,
    pub exec_config: AutomationExecConfig,
    pub linked_item_id: Option<i64>,
    pub next_run_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub enabled: Option<bool>,
}

fn encode_exec_cfg(cfg: &AutomationExecConfig) -> Result<Option<String>, String> {
    let norm = cfg.normalized();
    if norm.is_empty() {
        Ok(None)
    } else {
        serde_json::to_string(&norm)
            .map(Some)
            .map_err(|e| format!("encode exec_config failed: {e}"))
    }
}

fn decode_exec_cfg(raw: Option<String>) -> AutomationExecConfig {
    raw.and_then(|s| serde_json::from_str::<AutomationExecConfig>(&s).ok())
        .map(|c| c.normalized())
        .unwrap_or_default()
}

impl Db {
    pub fn create_automation(&self, input: NewAutomationInput) -> Result<AutomationSummary, String> {
        let id = format!("auto_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_unix_ms();
        let spec_json = serde_json::to_string(&input.trigger_spec)
            .map_err(|e| format!("encode trigger spec failed: {e}"))?;
        let exec_json = encode_exec_cfg(&input.exec_config)?;
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO automations (
                    id, bot_id, name, description, enabled, trigger_kind, trigger_spec_json,
                    target_chat_mode, prompt, exec_config_json, linked_item_id, next_run_at, expires_at, created_at
                 ) VALUES (?1,?2,?3,?4,1,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![
                    id,
                    input.bot_id,
                    input.name.trim(),
                    input.description.trim(),
                    input.trigger_kind,
                    spec_json,
                    input.target_chat_mode,
                    input.prompt,
                    exec_json,
                    input.linked_item_id,
                    input.next_run_at,
                    input.expires_at,
                    now
                ],
            )
            .map_err(|e| format!("insert automation failed: {e}"))?;
        }
        self.get_automation(&id)?
            .ok_or_else(|| "automation_missing_after_create".into())
    }

    pub fn get_automation(&self, id: &str) -> Result<Option<AutomationSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT a.id, a.bot_id, b.host_name || '/' || b.slug, b.name, a.name, a.enabled,
                    a.trigger_kind, a.trigger_spec_json, a.target_chat_mode, a.prompt,
                    a.linked_item_id, a.next_run_at, a.expires_at, a.last_run_at,
                    (SELECT status FROM automation_runs ar WHERE ar.automation_id=a.id ORDER BY ar.started_at DESC, ar.rowid DESC LIMIT 1),
                    (SELECT summary FROM automation_runs ar WHERE ar.automation_id=a.id ORDER BY ar.started_at DESC, ar.rowid DESC LIMIT 1),
                    a.exec_config_json,
                    (SELECT chat_id FROM automation_runs ar WHERE ar.automation_id=a.id ORDER BY ar.started_at DESC, ar.rowid DESC LIMIT 1),
                    (SELECT orch_run_id FROM automation_runs ar WHERE ar.automation_id=a.id ORDER BY ar.started_at DESC, ar.rowid DESC LIMIT 1),
                    a.description
             FROM automations a JOIN bots b ON b.id = a.bot_id
             WHERE a.id = ?1",
            [id],
            row_to_automation,
        )
        .optional()
        .map_err(|e| format!("query automation failed: {e}"))
    }

    pub fn list_automations(&self, bot_slug: Option<&str>) -> Result<Vec<AutomationSummary>, String> {
        let conn = self.conn();
        let base = "SELECT a.id, a.bot_id, b.host_name || '/' || b.slug, b.name, a.name, a.enabled,
                           a.trigger_kind, a.trigger_spec_json, a.target_chat_mode, a.prompt,
                           a.linked_item_id, a.next_run_at, a.expires_at, a.last_run_at,
                           lr.status, lr.summary, a.exec_config_json, lr.chat_id, lr.orch_run_id, a.description
                    FROM automations a
                    JOIN bots b ON b.id = a.bot_id
                    LEFT JOIN (
                        SELECT automation_id, status, summary, chat_id, orch_run_id
                        FROM (
                            SELECT automation_id, status, summary, chat_id, orch_run_id,
                                   ROW_NUMBER() OVER (PARTITION BY automation_id ORDER BY started_at DESC, rowid DESC) AS rn
                            FROM automation_runs
                        )
                        WHERE rn = 1
                    ) lr ON lr.automation_id = a.id";
        let mut out = Vec::new();
        if let Some(slug) = bot_slug {
            let mut stmt = conn
                .prepare(&format!("{base} WHERE b.slug = ?1 ORDER BY a.created_at DESC"))
                .map_err(|e| format!("prepare list automations failed: {e}"))?;
            let rows = stmt
                .query_map([slug], row_to_automation)
                .map_err(|e| format!("query list automations failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read automation row: {e}"))?);
            }
        } else {
            let mut stmt = conn
                .prepare(&format!("{base} ORDER BY a.created_at DESC"))
                .map_err(|e| format!("prepare list automations failed: {e}"))?;
            let rows = stmt
                .query_map([], row_to_automation)
                .map_err(|e| format!("query list automations failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read automation row: {e}"))?);
            }
        }
        Ok(out)
    }

    pub fn set_automation_enabled(&self, id: &str, enabled: bool) -> Result<AutomationSummary, String> {
        {
            let conn = self.conn();
            let updated = conn
                .execute(
                    "UPDATE automations SET enabled=?1 WHERE id=?2",
                    params![if enabled { 1 } else { 0 }, id],
                )
                .map_err(|e| format!("toggle automation failed: {e}"))?;
            if updated == 0 {
                return Err(format!("automation_not_found: '{id}'"));
            }
        }
        self.get_automation(id)?
            .ok_or_else(|| format!("automation_not_found: '{id}'"))
    }

    pub fn update_automation(
        &self,
        input: UpdateAutomationInput,
    ) -> Result<AutomationSummary, String> {
        let spec_json = serde_json::to_string(&input.trigger_spec)
            .map_err(|e| format!("encode trigger spec failed: {e}"))?;
        let exec_json = encode_exec_cfg(&input.exec_config)?;
        let enabled_param = input.enabled.map(|b| if b { 1i64 } else { 0i64 });
        {
            let conn = self.conn();
            let updated = conn
                .execute(
                    "UPDATE automations
                     SET name = ?1,
                         description = ?2,
                         trigger_kind = ?3,
                         trigger_spec_json = ?4,
                         target_chat_mode = ?5,
                         prompt = ?6,
                         exec_config_json = ?7,
                         linked_item_id = ?8,
                         next_run_at = ?9,
                         expires_at = ?10,
                         enabled = COALESCE(?11, enabled)
                     WHERE id = ?12",
                    params![
                        input.name.trim(),
                        input.description.trim(),
                        input.trigger_kind,
                        spec_json,
                        input.target_chat_mode,
                        input.prompt,
                        exec_json,
                        input.linked_item_id,
                        input.next_run_at,
                        input.expires_at,
                        enabled_param,
                        input.id
                    ],
                )
                .map_err(|e| format!("update automation failed: {e}"))?;
            if updated == 0 {
                return Err(format!("automation_not_found: '{}'", input.id));
            }
        }
        self.get_automation(&input.id)?
            .ok_or_else(|| format!("automation_not_found: '{}'", input.id))
    }

    pub fn delete_automation(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM automations WHERE id=?1", [id])
            .map_err(|e| format!("delete automation failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn list_due_automations(&self, now_ms: i64) -> Result<Vec<AutomationSummary>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.bot_id, b.host_name || '/' || b.slug, b.name, a.name, a.enabled,
                        a.trigger_kind, a.trigger_spec_json, a.target_chat_mode, a.prompt,
                        a.linked_item_id, a.next_run_at, a.expires_at, a.last_run_at,
                        NULL, NULL, a.exec_config_json, NULL, NULL, a.description
                 FROM automations a JOIN bots b ON b.id = a.bot_id
                 WHERE a.enabled = 1
                   AND b.paused = 0
                   AND a.next_run_at IS NOT NULL
                   AND a.next_run_at <= ?1
                   AND (a.expires_at IS NULL OR a.expires_at >= ?1)
                 ORDER BY a.next_run_at ASC",
            )
            .map_err(|e| format!("prepare due automations failed: {e}"))?;
        let rows = stmt
            .query_map([now_ms], row_to_automation)
            .map_err(|e| format!("query due automations failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read due automation: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_event_automations(&self, event_name: &str) -> Result<Vec<AutomationSummary>, String> {
        let all = self.list_automations(None)?;
        Ok(all
            .into_iter()
            .filter(|a| {
                a.enabled
                    && a.trigger_kind == "tern_event"
                    && a.trigger_spec
                        .get("event")
                        .and_then(Value::as_str)
                        .map(|e| e == event_name || e == "*")
                        .unwrap_or(false)
            })
            .collect())
    }

    pub fn mark_automation_ran(
        &self,
        id: &str,
        next_run_at: Option<i64>,
        disable: bool,
    ) -> Result<(), String> {
        let now = now_unix_ms();
        let conn = self.conn();
        if disable {
            conn.execute(
                "UPDATE automations SET enabled=0, last_run_at=?1, next_run_at=NULL WHERE id=?2",
                params![now, id],
            )
            .map_err(|e| format!("disable once automation failed: {e}"))?;
        } else {
            conn.execute(
                "UPDATE automations SET last_run_at=?1, next_run_at=?2 WHERE id=?3",
                params![now, next_run_at, id],
            )
            .map_err(|e| format!("update automation next_run failed: {e}"))?;
        }
        Ok(())
    }

    /// Inserts a run row; `None` when a `running` insert finds another run of the same automation
    /// still running. Keeps only the newest `AUTOMATION_RUN_RETENTION` finished runs.
    pub fn insert_automation_run(
        &self,
        automation_id: &str,
        status: &str,
        chat_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<Option<AutomationRunSummary>, String> {
        let id = format!("arun_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_unix_ms();
        let ended_at = if status == "running" { None } else { Some(now) };
        let conn = self.conn();
        let inserted = conn
            .execute(
                "INSERT INTO automation_runs (id, automation_id, status, chat_id, summary, started_at, ended_at)
                 SELECT ?1,?2,?3,?4,?5,?6,?7
                 WHERE ?3 <> 'running'
                    OR NOT EXISTS (SELECT 1 FROM automation_runs WHERE automation_id = ?2 AND status = 'running')",
                params![id, automation_id, status, chat_id, summary, now, ended_at],
            )
            .map_err(|e| format!("insert automation_run failed: {e}"))?;
        if inserted == 0 {
            return Ok(None);
        }
        conn.execute(
            "DELETE FROM automation_runs
             WHERE automation_id = ?1 AND status <> 'running'
               AND id NOT IN (
                   SELECT id FROM automation_runs
                   WHERE automation_id = ?1 AND status <> 'running'
                   ORDER BY started_at DESC, rowid DESC LIMIT ?2)",
            params![automation_id, AUTOMATION_RUN_RETENTION],
        )
        .map_err(|e| format!("prune automation runs failed: {e}"))?;
        Ok(Some(AutomationRunSummary {
            id,
            automation_id: automation_id.to_string(),
            status: status.to_string(),
            chat_id: chat_id.map(ToString::to_string),
            orch_run_id: None,
            summary: summary.map(ToString::to_string),
            started_at: now,
            ended_at,
        }))
    }

    pub fn update_automation_run_links(
        &self,
        run_id: &str,
        chat_id: Option<&str>,
        orch_run_id: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE automation_runs
             SET chat_id = COALESCE(?1, chat_id),
                 orch_run_id = COALESCE(?2, orch_run_id)
             WHERE id = ?3",
            params![chat_id, orch_run_id, run_id],
        )
        .map_err(|e| format!("update automation_run links failed: {e}"))?;
        Ok(())
    }

    pub fn report_automation_run(
        &self,
        run_id: &str,
        status: &str,
        summary: &str,
    ) -> Result<AutomationRunSummary, String> {
        if !matches!(status, "succeeded" | "failed" | "quiet") {
            return Err(format!("invalid_status: '{status}'"));
        }
        let now = now_unix_ms();
        let conn = self.conn();
        let updated = conn
            .execute(
                "UPDATE automation_runs
                 SET status = ?1,
                     summary = ?2,
                     ended_at = COALESCE(ended_at, ?3)
                 WHERE id = ?4",
                params![status, summary, now, run_id],
            )
            .map_err(|e| format!("report automation_run failed: {e}"))?;
        if updated == 0 {
            return Err(format!("automation_run_not_found: '{run_id}'"));
        }
        conn.query_row(
            "SELECT id, automation_id, status, chat_id, orch_run_id, summary, started_at, ended_at
             FROM automation_runs WHERE id = ?1",
            [run_id],
            |r| {
                Ok(AutomationRunSummary {
                    id: r.get(0)?,
                    automation_id: r.get(1)?,
                    status: r.get(2)?,
                    chat_id: r.get(3)?,
                    orch_run_id: r.get(4)?,
                    summary: r.get(5)?,
                    started_at: r.get(6)?,
                    ended_at: r.get(7)?,
                })
            },
        )
        .map_err(|e| format!("query reported automation_run failed: {e}"))
    }

    /// A `running` row that outlives its process can never finish; fails them all.
    pub fn fail_stale_automation_runs(&self) -> Result<usize, String> {
        self.conn()
            .execute(
                "UPDATE automation_runs SET status='failed', summary='interrupted by daemon restart', ended_at=?1
                 WHERE status='running'",
                [now_unix_ms()],
            )
            .map_err(|e| format!("fail stale automation runs failed: {e}"))
    }

    pub fn disable_expired_once_automations(&self, now_ms: i64) -> Result<usize, String> {
        self.conn()
            .execute(
                "UPDATE automations SET enabled=0, next_run_at=NULL
                 WHERE enabled=1 AND trigger_kind='once' AND expires_at IS NOT NULL AND expires_at < ?1",
                [now_ms],
            )
            .map_err(|e| format!("disable expired once automations failed: {e}"))
    }

    /// Start time of the newest completed look of this automation, ignoring `exclude_run_id`.
    pub fn last_automation_look_at(
        &self,
        automation_id: &str,
        exclude_run_id: &str,
    ) -> Result<Option<i64>, String> {
        self.conn()
            .query_row(
                "SELECT MAX(started_at) FROM automation_runs
                 WHERE automation_id = ?1 AND id <> ?2 AND status IN ('succeeded', 'quiet')",
                params![automation_id, exclude_run_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("query last automation look failed: {e}"))
    }

    pub fn finish_automation_run(
        &self,
        run_id: &str,
        status: &str,
        summary: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE automation_runs SET status=?1, summary=?2, ended_at=?3 WHERE id=?4",
            params![status, summary, now_unix_ms(), run_id],
        )
        .map_err(|e| format!("finish automation_run failed: {e}"))?;
        Ok(())
    }

    pub fn list_automation_runs(
        &self,
        automation_id: &str,
        limit: usize,
    ) -> Result<Vec<AutomationRunSummary>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, automation_id, status, chat_id, orch_run_id, summary, started_at, ended_at
                 FROM automation_runs
                 WHERE automation_id = ?1
                 ORDER BY started_at DESC, rowid DESC LIMIT ?2",
            )
            .map_err(|e| format!("prepare automation runs failed: {e}"))?;
        let rows = stmt
            .query_map(params![automation_id, limit as i64], |r| {
                Ok(AutomationRunSummary {
                    id: r.get(0)?,
                    automation_id: r.get(1)?,
                    status: r.get(2)?,
                    chat_id: r.get(3)?,
                    orch_run_id: r.get(4)?,
                    summary: r.get(5)?,
                    started_at: r.get(6)?,
                    ended_at: r.get(7)?,
                })
            })
            .map_err(|e| format!("query automation runs failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read automation run row: {e}"))?);
        }
        Ok(out)
    }
}

fn row_to_automation(r: &rusqlite::Row<'_>) -> rusqlite::Result<AutomationSummary> {
    let en: i64 = r.get(5)?;
    let spec_raw: String = r.get(7)?;
    let spec = serde_json::from_str(&spec_raw).unwrap_or(Value::Null);
    let exec_raw: Option<String> = r.get(16)?;
    Ok(AutomationSummary {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        bot_ref: r.get(2)?,
        bot_name: r.get(3)?,
        name: r.get(4)?,
        description: r.get::<_, Option<String>>(19)?.unwrap_or_default(),
        enabled: en != 0,
        trigger_kind: r.get(6)?,
        trigger_spec: spec,
        target_chat_mode: r.get(8)?,
        prompt: r.get(9)?,
        exec_config: decode_exec_cfg(exec_raw),
        linked_item_id: r.get(10)?,
        next_run_at: r.get(11)?,
        expires_at: r.get(12)?,
        last_run_at: r.get(13)?,
        last_status: r.get(14)?,
        last_summary: r.get(15)?,
        last_chat_id: r.get(17)?,
        last_orch_run_id: r.get(18)?,
    })
}
