use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use tern_bot_proto::{BotGroupMemberSummary, BotGroupMessageSummary, BotGroupSummary};

use crate::paths::now_unix_ms;

use super::Db;

const NEEDS_LOCAL_BOT: &str =
    "group_needs_local_bot: This group needs at least one bot on this computer.";

/// A roster needs a bot on the hosting computer, each bot once, and names that differ
/// case-insensitively so mentions stay unambiguous. Only members from `joining` on can break the
/// last two, so a roster that already shares a name never blocks an edit.
fn check_roster(roster: &[(&str, &str, &str, bool)], joining: usize) -> Result<(), String> {
    if roster.iter().all(|m| m.3) {
        return Err(NEEDS_LOCAL_BOT.into());
    }
    let earlier = |i: usize| roster[..i].iter();
    for (i, m) in roster.iter().enumerate().skip(joining) {
        if earlier(i).any(|o| o.0.eq_ignore_ascii_case(m.0) && o.1.eq_ignore_ascii_case(m.1)) {
            return Err("group_bot_twice: Choose each bot once.".into());
        }
    }
    for (i, m) in roster.iter().enumerate().skip(joining) {
        let folded = m.2.to_lowercase();
        if earlier(i).any(|o| o.2.to_lowercase() == folded) {
            return Err(format!(
                "group_name_taken: {} is already in this group. Members need different names so mentions stay unambiguous.",
                m.2
            ));
        }
    }
    Ok(())
}

impl Db {
    pub fn create_group(
        &self,
        name: &str,
        host_name: &str,
        members: &[(String, String, String, bool)],
    ) -> Result<BotGroupSummary, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("invalid_params: group name cannot be empty".into());
        }
        let roster: Vec<_> = members
            .iter()
            .map(|(h, s, n, r)| (h.as_str(), s.as_str(), n.as_str(), *r))
            .collect();
        check_roster(&roster, 0)?;
        let id = format!("grp_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_unix_ms();
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO bot_groups (id, name, host_name, created_at) VALUES (?1,?2,?3,?4)",
                params![id, trimmed, host_name, now],
            )
            .map_err(|e| format!("insert bot_group failed: {e}"))?;

            for (m_host, m_slug, m_name, is_rem) in members {
                conn.execute(
                    "INSERT INTO bot_group_members (
                        group_id, host_name, bot_slug, bot_name, is_remote, joined_after_seq
                     ) VALUES (?1,?2,?3,?4,?5,0)",
                    params![id, m_host, m_slug, m_name, if *is_rem { 1 } else { 0 }],
                )
                .map_err(|e| format!("insert group member failed: {e}"))?;
            }
        }
        self.get_group(&id)?
            .ok_or_else(|| "group_missing_after_create".into())
    }

    pub fn add_group_member(
        &self,
        group_id: &str,
        host_name: &str,
        bot_slug: &str,
        bot_name: &str,
        is_remote: bool,
    ) -> Result<BotGroupSummary, String> {
        {
            let conn = self.conn();
            let exists = conn
                .query_row("SELECT 1 FROM bot_groups WHERE id=?1", [group_id], |_| Ok(()))
                .optional()
                .map_err(|e| format!("query group failed: {e}"))?
                .is_some();
            if !exists {
                return Err(format!("group_not_found: '{group_id}'"));
            }
            let existing = query_group_members(&conn, group_id)?;
            let mut roster: Vec<_> = existing
                .iter()
                .map(|m| (m.host_name.as_str(), m.bot_slug.as_str(), m.bot_name.as_str(), m.is_remote))
                .collect();
            let joining = roster.len();
            roster.push((host_name, bot_slug, bot_name, is_remote));
            check_roster(&roster, joining)?;
            let cur_seq: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM bot_group_messages WHERE group_id=?1",
                    [group_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            conn.execute(
                "INSERT INTO bot_group_members (
                    group_id, host_name, bot_slug, bot_name, is_remote, joined_after_seq
                 ) VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    group_id,
                    host_name,
                    bot_slug,
                    bot_name,
                    if is_remote { 1 } else { 0 },
                    cur_seq
                ],
            )
            .map_err(|e| format!("add group member failed: {e}"))?;
        }
        self.get_group(group_id)?
            .ok_or_else(|| format!("group_not_found: '{group_id}'"))
    }

    pub fn remove_group_member(
        &self,
        group_id: &str,
        host_name: &str,
        bot_slug: &str,
    ) -> Result<bool, String> {
        let conn = self.conn();
        let members = query_group_members(&conn, group_id)?;
        let is_target = |m: &BotGroupMemberSummary| m.host_name == host_name && m.bot_slug == bot_slug;
        if members.iter().filter(|m| !m.is_remote).count() == 1
            && members.iter().any(|m| !m.is_remote && is_target(m))
        {
            return Err(NEEDS_LOCAL_BOT.into());
        }
        let n = conn
            .execute(
                "DELETE FROM bot_group_members WHERE group_id=?1 AND host_name=?2 AND bot_slug=?3",
                params![group_id, host_name, bot_slug],
            )
            .map_err(|e| format!("remove group member failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn delete_group(&self, group_id: &str) -> Result<bool, String> {
        let conn = self.conn();
        let n = conn
            .execute("DELETE FROM bot_groups WHERE id=?1", [group_id])
            .map_err(|e| format!("delete group failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn get_group(&self, group_id: &str) -> Result<Option<BotGroupSummary>, String> {
        let mut grp = {
            let conn = self.conn();
            let opt = conn
                .query_row(
                    "SELECT id, name, host_name, created_at FROM bot_groups WHERE id=?1",
                    [group_id],
                    |r| {
                        Ok(BotGroupSummary {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            host_name: r.get(2)?,
                            created_at: r.get(3)?,
                            members: Vec::new(),
                            messages: Vec::new(),
                        })
                    },
                )
                .optional()
                .map_err(|e| format!("query group failed: {e}"))?;
            let Some(g) = opt else { return Ok(None) };
            g
        };
        grp.members = self.list_group_members(group_id)?;
        grp.messages = self.list_group_messages(group_id, 40)?;
        Ok(Some(grp))
    }

    pub fn find_group_by_id_or_name(&self, id_or_name: &str) -> Result<Option<BotGroupSummary>, String> {
        if let Some(g) = self.get_group(id_or_name)? {
            return Ok(Some(g));
        }
        let found_id: Option<String> = {
            let conn = self.conn();
            conn.query_row(
                "SELECT id FROM bot_groups WHERE LOWER(name) = LOWER(?1) LIMIT 1",
                [id_or_name.trim()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("find group by name failed: {e}"))?
        };
        if let Some(id) = found_id {
            self.get_group(&id)
        } else {
            Ok(None)
        }
    }

    pub fn list_groups(&self) -> Result<Vec<BotGroupSummary>, String> {
        let conn = self.conn();
        let mut groups = {
            let mut stmt = conn
                .prepare("SELECT id, name, host_name, created_at FROM bot_groups ORDER BY created_at DESC")
                .map_err(|e| format!("prepare list groups failed: {e}"))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(BotGroupSummary {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        host_name: r.get(2)?,
                        created_at: r.get(3)?,
                        members: Vec::new(),
                        messages: Vec::new(),
                    })
                })
                .map_err(|e| format!("query list groups failed: {e}"))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| format!("read group row: {e}"))?);
            }
            out
        };
        if groups.is_empty() {
            return Ok(groups);
        }
        let mut members_by_group: std::collections::HashMap<String, Vec<BotGroupMemberSummary>> =
            std::collections::HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT group_id, host_name, bot_slug, bot_name, is_remote, joined_after_seq
                     FROM bot_group_members
                     ORDER BY is_remote ASC, bot_name ASC",
                )
                .map_err(|e| format!("prepare bulk group members failed: {e}"))?;
            let rows = stmt
                .query_map([], |r| {
                    let rem: i64 = r.get(4)?;
                    Ok(BotGroupMemberSummary {
                        group_id: r.get(0)?,
                        host_name: r.get(1)?,
                        bot_slug: r.get(2)?,
                        bot_name: r.get(3)?,
                        is_remote: rem != 0,
                        joined_after_seq: r.get(5)?,
                    })
                })
                .map_err(|e| format!("query bulk group members failed: {e}"))?;
            for r in rows {
                let m = r.map_err(|e| format!("read bulk group member: {e}"))?;
                members_by_group.entry(m.group_id.clone()).or_default().push(m);
            }
        }
        let mut msgs_by_group: std::collections::HashMap<String, Vec<BotGroupMessageSummary>> =
            std::collections::HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, group_id, seq, author_kind, author_ref, text, mentions_json, remote_asks_json, created_at
                     FROM (
                         SELECT id, group_id, seq, author_kind, author_ref, text, mentions_json, remote_asks_json, created_at,
                                ROW_NUMBER() OVER (PARTITION BY group_id ORDER BY seq DESC) AS rn
                         FROM bot_group_messages
                     )
                     WHERE rn <= 40
                     ORDER BY group_id ASC, seq ASC",
                )
                .map_err(|e| format!("prepare bulk group messages failed: {e}"))?;
            let rows = stmt
                .query_map([], |r| {
                    let m_raw: Option<String> = r.get(6)?;
                    let meta_raw: Option<String> = r.get(7)?;
                    let mentions: Vec<String> = m_raw
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default();
                    let handoff_depth: u32 = meta_raw
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| v.get("handoff_depth").and_then(Value::as_u64))
                        .unwrap_or(0) as u32;
                    Ok(BotGroupMessageSummary {
                        id: r.get(0)?,
                        group_id: r.get(1)?,
                        seq: r.get(2)?,
                        author_kind: r.get(3)?,
                        author_ref: r.get(4)?,
                        text: r.get(5)?,
                        mentions,
                        handoff_depth,
                        created_at: r.get(8)?,
                    })
                })
                .map_err(|e| format!("query bulk group messages failed: {e}"))?;
            for r in rows {
                let msg = r.map_err(|e| format!("read bulk group message: {e}"))?;
                msgs_by_group.entry(msg.group_id.clone()).or_default().push(msg);
            }
        }
        for g in &mut groups {
            g.members = members_by_group.remove(&g.id).unwrap_or_default();
            g.messages = msgs_by_group.remove(&g.id).unwrap_or_default();
        }
        Ok(groups)
    }

    pub fn list_group_members(&self, group_id: &str) -> Result<Vec<BotGroupMemberSummary>, String> {
        query_group_members(&self.conn(), group_id)
    }

    pub fn list_group_messages(
        &self,
        group_id: &str,
        limit: usize,
    ) -> Result<Vec<BotGroupMessageSummary>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, group_id, seq, author_kind, author_ref, text, mentions_json, remote_asks_json, created_at
                 FROM bot_group_messages
                 WHERE group_id=?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )
            .map_err(|e| format!("prepare group messages failed: {e}"))?;
        let rows = stmt
            .query_map(params![group_id, limit as i64], |r| {
                let m_raw: Option<String> = r.get(6)?;
                let meta_raw: Option<String> = r.get(7)?;
                let mentions: Vec<String> = m_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                let handoff_depth: u32 = meta_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|v| v.get("handoff_depth").and_then(Value::as_u64))
                    .unwrap_or(0) as u32;
                Ok(BotGroupMessageSummary {
                    id: r.get(0)?,
                    group_id: r.get(1)?,
                    seq: r.get(2)?,
                    author_kind: r.get(3)?,
                    author_ref: r.get(4)?,
                    text: r.get(5)?,
                    mentions,
                    handoff_depth,
                    created_at: r.get(8)?,
                })
            })
            .map_err(|e| format!("query group messages failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read group message: {e}"))?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn append_group_message(
        &self,
        group_id: &str,
        author_kind: &str,
        author_ref: &str,
        text: &str,
        mentions: &[String],
        handoff_depth: u32,
    ) -> Result<BotGroupMessageSummary, String> {
        let id = format!("gmsg_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_unix_ms();
        let mentions_json = serde_json::to_string(mentions).unwrap_or_else(|_| "[]".into());
        let meta_json = json!({ "handoff_depth": handoff_depth }).to_string();
        let seq: i64 = {
            let conn = self.conn();
            let next: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(seq), 0) + 1 FROM bot_group_messages WHERE group_id=?1",
                    [group_id],
                    |r| r.get(0),
                )
                .map_err(|e| format!("compute group seq failed: {e}"))?;
            conn.execute(
                "INSERT INTO bot_group_messages (
                    id, group_id, seq, author_kind, author_ref, text, mentions_json, remote_asks_json, created_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    id,
                    group_id,
                    next,
                    author_kind,
                    author_ref,
                    text,
                    mentions_json,
                    meta_json,
                    now
                ],
            )
            .map_err(|e| format!("insert group message failed: {e}"))?;
            next
        };
        Ok(BotGroupMessageSummary {
            id,
            group_id: group_id.to_string(),
            seq,
            author_kind: author_kind.to_string(),
            author_ref: author_ref.to_string(),
            text: text.to_string(),
            mentions: mentions.to_vec(),
            handoff_depth,
            created_at: now,
        })
    }

    pub fn set_group_member_chat_id(
        &self,
        group_id: &str,
        host_name: &str,
        bot_slug: &str,
        chat_id: &str,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE bot_group_members
             SET chat_id = ?1
             WHERE group_id = ?2 AND LOWER(host_name) = LOWER(?3) AND LOWER(bot_slug) = LOWER(?4)",
            params![chat_id, group_id, host_name, bot_slug],
        )
        .map_err(|e| format!("update group member chat_id failed: {e}"))?;
        Ok(())
    }
}

fn query_group_members(conn: &Connection, group_id: &str) -> Result<Vec<BotGroupMemberSummary>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT group_id, host_name, bot_slug, bot_name, is_remote, joined_after_seq
             FROM bot_group_members WHERE group_id=?1 ORDER BY is_remote ASC, bot_name ASC",
        )
        .map_err(|e| format!("prepare group members failed: {e}"))?;
    let rows = stmt
        .query_map([group_id], |r| {
            let rem: i64 = r.get(4)?;
            Ok(BotGroupMemberSummary {
                group_id: r.get(0)?,
                host_name: r.get(1)?,
                bot_slug: r.get(2)?,
                bot_name: r.get(3)?,
                is_remote: rem != 0,
                joined_after_seq: r.get(5)?,
            })
        })
        .map_err(|e| format!("query group members failed: {e}"))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| format!("read group member: {e}"))?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::check_roster;

    fn code(r: Result<(), String>) -> Option<String> {
        r.err().map(|e| e.split(':').next().unwrap().to_string())
    }

    #[test]
    fn a_roster_without_a_local_bot_is_refused_even_when_joining_a_valid_name() {
        let remote_only = [("far", "a", "A", true), ("far", "b", "B", true)];
        assert_eq!(code(check_roster(&remote_only, 1)).as_deref(), Some("group_needs_local_bot"));
        assert_eq!(code(check_roster(&[], 0)).as_deref(), Some("group_needs_local_bot"));
    }

    #[test]
    fn only_joining_members_can_clash_so_an_existing_shared_name_never_blocks_an_edit() {
        let legacy = [
            ("h", "a", "Sam", false),
            ("far", "b", "sam", true),
            ("h", "d", "Zed", false),
        ];
        assert!(check_roster(&legacy, 2).is_ok());
        let joining_namesake = [("h", "a", "Sam", false), ("far", "b", "SAM", true)];
        assert_eq!(code(check_roster(&joining_namesake, 1)).as_deref(), Some("group_name_taken"));
        let twice = [("h", "a", "Sam", false), ("H", "a", "Other", false)];
        assert_eq!(code(check_roster(&twice, 1)).as_deref(), Some("group_bot_twice"));
    }
}
