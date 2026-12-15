use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value};
use tern_bot_proto::{BotMemberSummary, ConnectorSummary};

use crate::paths::now_unix_ms;

use super::Db;

#[derive(Clone, Debug)]
pub struct ConnectorRecord {
    pub id: String,
    pub bot_id: String,
    pub bot_slug: String,
    pub bot_host: String,
    pub bot_name: String,
    pub kind: String,
    pub config: Value,
    pub enabled: bool,
    pub status: String,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

impl ConnectorRecord {
    pub fn to_summary(&self) -> ConnectorSummary {
        ConnectorSummary {
            id: self.id.clone(),
            bot_id: self.bot_id.clone(),
            bot_ref: format!("{}/{}", self.bot_host, self.bot_slug),
            bot_name: self.bot_name.clone(),
            kind: self.kind.clone(),
            enabled: self.enabled,
            status: self.status.clone(),
            redacted_config: redact_config_json(&self.config),
            last_error: self.last_error.clone(),
            updated_at: self.updated_at,
        }
    }
}

pub fn redact_config_json(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let low = k.to_ascii_lowercase();
                if low.contains("token")
                    || low.contains("secret")
                    || low.contains("password")
                    || low.contains("api_key")
                    || low.contains("apikey")
                    || low.contains("auth")
                {
                    out.insert(k.clone(), Value::String("***redacted***".into()));
                } else {
                    out.insert(k.clone(), redact_config_json(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_config_json).collect()),
        other => other.clone(),
    }
}

impl Db {
    pub fn create_connector(
        &self,
        bot_id: &str,
        kind: &str,
        config: Value,
    ) -> Result<ConnectorRecord, String> {
        let id = format!("con_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_unix_ms();
        let cfg_raw = serde_json::to_string(&config)
            .map_err(|e| format!("encode connector config failed: {e}"))?;
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO bot_connectors (id, bot_id, kind, config_json, enabled, status, updated_at)
                 VALUES (?1,?2,?3,?4,1,'disconnected',?5)",
                params![id, bot_id, kind, cfg_raw, now],
            )
            .map_err(|e| format!("insert connector failed: {e}"))?;
        }
        self.get_connector(&id)?
            .ok_or_else(|| "connector_missing_after_create".into())
    }

    pub fn get_connector(&self, id: &str) -> Result<Option<ConnectorRecord>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT c.id, c.bot_id, b.slug, b.host_name, b.name, c.kind, c.config_json,
                    c.enabled, c.status, c.last_error, c.updated_at
             FROM bot_connectors c JOIN bots b ON b.id = c.bot_id
             WHERE c.id = ?1",
            [id],
            row_to_connector,
        )
        .optional()
        .map_err(|e| format!("query connector failed: {e}"))
    }

    pub fn list_connectors(&self, bot_slug: Option<&str>) -> Result<Vec<ConnectorRecord>, String> {
        let conn = self.conn();
        let base = "SELECT c.id, c.bot_id, b.slug, b.host_name, b.name, c.kind, c.config_json,
                           c.enabled, c.status, c.last_error, c.updated_at
                    FROM bot_connectors c JOIN bots b ON b.id = c.bot_id";
        let mut out = Vec::new();
        if let Some(slug) = bot_slug {
            let mut stmt = conn
                .prepare(&format!("{base} WHERE b.slug = ?1 ORDER BY c.updated_at DESC"))
                .map_err(|e| format!("prepare list connectors failed: {e}"))?;
            let rows = stmt
                .query_map([slug], row_to_connector)
                .map_err(|e| format!("query list connectors failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read connector row: {e}"))?);
            }
        } else {
            let mut stmt = conn
                .prepare(&format!("{base} ORDER BY c.updated_at DESC"))
                .map_err(|e| format!("prepare list connectors failed: {e}"))?;
            let rows = stmt
                .query_map([], row_to_connector)
                .map_err(|e| format!("query list connectors failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read connector row: {e}"))?);
            }
        }
        Ok(out)
    }

    pub fn set_connector_enabled(&self, id: &str, enabled: bool) -> Result<ConnectorRecord, String> {
        {
            let conn = self.conn();
            let updated = conn
                .execute(
                    "UPDATE bot_connectors SET enabled=?1, status=CASE WHEN ?1=0 THEN 'disconnected' ELSE status END, updated_at=?2 WHERE id=?3",
                    params![if enabled { 1 } else { 0 }, now_unix_ms(), id],
                )
                .map_err(|e| format!("toggle connector failed: {e}"))?;
            if updated == 0 {
                return Err(format!("connector_not_found: '{id}'"));
            }
        }
        self.get_connector(id)?
            .ok_or_else(|| format!("connector_not_found: '{id}'"))
    }

    pub fn update_connector_status(
        &self,
        id: &str,
        status: &str,
        last_error: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_connectors SET status=?1, last_error=?2, updated_at=?3 WHERE id=?4",
            params![status, last_error, now_unix_ms(), id],
        )
        .map_err(|e| format!("update connector status failed: {e}"))?;
        Ok(())
    }

    pub fn update_connector_config(&self, id: &str, config: &Value) -> Result<(), String> {
        let raw = serde_json::to_string(config)
            .map_err(|e| format!("encode connector config failed: {e}"))?;
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_connectors SET config_json=?1, updated_at=?2 WHERE id=?3",
            params![raw, now_unix_ms(), id],
        )
        .map_err(|e| format!("update connector config failed: {e}"))?;
        Ok(())
    }

    pub fn delete_connector(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM bot_connectors WHERE id=?1", [id])
            .map_err(|e| format!("delete connector failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn upsert_bot_member(
        &self,
        bot_id: &str,
        source: &str,
        workspace_id: Option<&str>,
        external_user_id: &str,
        display_name: &str,
        default_allowed: bool,
    ) -> Result<BotMemberSummary, String> {
        let existing_id: Option<String> = {
            let conn = self.conn();
            conn.query_row(
                "SELECT id FROM bot_members WHERE bot_id=?1 AND source=?2 AND external_user_id=?3 LIMIT 1",
                params![bot_id, source, external_user_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("find bot_member failed: {e}"))?
        };
        let id = if let Some(eid) = existing_id {
            let conn = self.conn();
            conn.execute(
                "UPDATE bot_members SET display_name=?1, workspace_id=COALESCE(?2, workspace_id) WHERE id=?3",
                params![display_name, workspace_id, eid],
            )
            .map_err(|e| format!("update bot_member failed: {e}"))?;
            eid
        } else {
            let nid = format!("mem_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            let conn = self.conn();
            conn.execute(
                "INSERT INTO bot_members (id, bot_id, source, workspace_id, external_user_id, display_name, allowed, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    nid,
                    bot_id,
                    source,
                    workspace_id,
                    external_user_id,
                    display_name,
                    if default_allowed { 1 } else { 0 },
                    now_unix_ms()
                ],
            )
            .map_err(|e| format!("insert bot_member failed: {e}"))?;
            nid
        };
        self.get_bot_member(&id)?
            .ok_or_else(|| "bot_member_missing".into())
    }

    pub fn get_bot_member(&self, id: &str) -> Result<Option<BotMemberSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT m.id, m.bot_id, b.host_name || '/' || b.slug, m.source, m.workspace_id,
                    m.external_user_id, m.display_name, m.allowed, m.created_at
             FROM bot_members m JOIN bots b ON b.id = m.bot_id
             WHERE m.id = ?1",
            [id],
            row_to_member,
        )
        .optional()
        .map_err(|e| format!("query bot_member failed: {e}"))
    }

    pub fn list_bot_members(&self, bot_slug: Option<&str>) -> Result<Vec<BotMemberSummary>, String> {
        let conn = self.conn();
        let base = "SELECT m.id, m.bot_id, b.host_name || '/' || b.slug, m.source, m.workspace_id,
                           m.external_user_id, m.display_name, m.allowed, m.created_at
                    FROM bot_members m JOIN bots b ON b.id = m.bot_id";
        let mut out = Vec::new();
        if let Some(slug) = bot_slug {
            let mut stmt = conn
                .prepare(&format!("{base} WHERE b.slug = ?1 ORDER BY m.allowed ASC, m.created_at DESC"))
                .map_err(|e| format!("prepare members failed: {e}"))?;
            let rows = stmt
                .query_map([slug], row_to_member)
                .map_err(|e| format!("query members failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read member row: {e}"))?);
            }
        } else {
            let mut stmt = conn
                .prepare(&format!("{base} ORDER BY m.allowed ASC, m.created_at DESC"))
                .map_err(|e| format!("prepare members failed: {e}"))?;
            let rows = stmt
                .query_map([], row_to_member)
                .map_err(|e| format!("query members failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read member row: {e}"))?);
            }
        }
        Ok(out)
    }

    pub fn set_member_allowed(&self, id: &str, allowed: bool) -> Result<BotMemberSummary, String> {
        {
            let conn = self.conn();
            let n = conn
                .execute(
                    "UPDATE bot_members SET allowed=?1 WHERE id=?2",
                    params![if allowed { 1 } else { 0 }, id],
                )
                .map_err(|e| format!("set member allowed failed: {e}"))?;
            if n == 0 {
                return Err(format!("member_not_found: '{id}'"));
            }
        }
        self.get_bot_member(id)?
            .ok_or_else(|| format!("member_not_found: '{id}'"))
    }

    pub fn is_member_allowed(
        &self,
        bot_id: &str,
        source: &str,
        external_user_id: &str,
    ) -> Result<Option<BotMemberSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT m.id, m.bot_id, b.host_name || '/' || b.slug, m.source, m.workspace_id,
                    m.external_user_id, m.display_name, m.allowed, m.created_at
             FROM bot_members m JOIN bots b ON b.id = m.bot_id
             WHERE m.bot_id=?1 AND m.source=?2 AND m.external_user_id=?3",
            params![bot_id, source, external_user_id],
            row_to_member,
        )
        .optional()
        .map_err(|e| format!("check member allowed failed: {e}"))
    }
}

fn row_to_connector(r: &rusqlite::Row<'_>) -> rusqlite::Result<ConnectorRecord> {
    let cfg_raw: String = r.get(6)?;
    let en: i64 = r.get(7)?;
    Ok(ConnectorRecord {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        bot_slug: r.get(2)?,
        bot_host: r.get(3)?,
        bot_name: r.get(4)?,
        kind: r.get(5)?,
        config: serde_json::from_str(&cfg_raw).unwrap_or(Value::Object(Default::default())),
        enabled: en != 0,
        status: r.get(8)?,
        last_error: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

fn row_to_member(r: &rusqlite::Row<'_>) -> rusqlite::Result<BotMemberSummary> {
    let al: i64 = r.get(7)?;
    Ok(BotMemberSummary {
        id: r.get(0)?,
        bot_id: r.get(1)?,
        bot_ref: r.get(2)?,
        source: r.get(3)?,
        workspace_id: r.get(4)?,
        external_user_id: r.get(5)?,
        display_name: r.get(6)?,
        allowed: al != 0,
        created_at: r.get(8)?,
    })
}
