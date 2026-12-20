use rusqlite::{OptionalExtension, params};
use tern_bot_proto::AutomationExecConfig;

use crate::paths::now_unix_ms;

use super::Db;

const AUTOMATION_DEFAULTS_KEY: &str = "automation_defaults";

impl Db {
    pub fn get_automation_defaults(&self) -> Result<AutomationExecConfig, String> {
        let conn = self.conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = ?1",
                [AUTOMATION_DEFAULTS_KEY],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("query automation_defaults failed: {e}"))?;
        let Some(json_str) = raw else {
            return Ok(AutomationExecConfig::default_global());
        };
        let parsed: AutomationExecConfig = serde_json::from_str(&json_str).unwrap_or_default();
        let mut normalized = parsed.normalized();
        if normalized.coordinator.agent.is_none() {
            normalized.coordinator.agent = Some("omp".into());
        }
        if normalized.worker.agent.is_none() {
            normalized.worker.agent = normalized.coordinator.agent.clone();
        }
        if normalized.swarm_enabled.is_none() {
            normalized.swarm_enabled = Some(true);
        }
        Ok(normalized)
    }

    pub fn set_automation_defaults(
        &self,
        cfg: &AutomationExecConfig,
    ) -> Result<AutomationExecConfig, String> {
        let mut normalized = cfg.normalized();
        if normalized.coordinator.agent.is_none() {
            normalized.coordinator.agent = Some("omp".into());
        }
        if normalized.worker.agent.is_none() {
            normalized.worker.agent = normalized.coordinator.agent.clone();
        }
        if normalized.swarm_enabled.is_none() {
            normalized.swarm_enabled = Some(true);
        }
        let json_str = serde_json::to_string(&normalized)
            .map_err(|e| format!("encode automation_defaults failed: {e}"))?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO app_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![AUTOMATION_DEFAULTS_KEY, json_str, now_unix_ms()],
        )
        .map_err(|e| format!("save automation_defaults failed: {e}"))?;
        Ok(normalized)
    }
}
