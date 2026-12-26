use rusqlite::{OptionalExtension, params};
use tern_bot_proto::{
    NeedsYouAsk, WorkItemComment, WorkItemLink, WorkItemStatus, WorkItemSummary,
};

use crate::paths::now_unix_ms;

use super::Db;
use super::mail::NewMailInput;

/// Note-only Waiting items get one check-back after this long with nothing set to wake the bot.
pub const WAITING_CHECK_BACK_MS: i64 = 3 * 24 * 60 * 60 * 1000;

pub enum ReassignTarget<'a> {
    Owner,
    Bot { id: &'a str, name: &'a str },
}

pub struct ReassignOutcome {
    pub item: WorkItemSummary,
    pub changed: bool,
    pub from_bot_name: String,
}

#[derive(Clone, Debug)]
pub struct NewItemInput {
    pub bot_id: String,
    pub origin_chat_id: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub done_means: Option<String>,
    pub status: WorkItemStatus,
    pub links: Vec<WorkItemLink>,
}

#[derive(Clone, Debug)]
pub struct UpdateItemInput {
    pub item_id: i64,
    pub expected_version: Option<i64>,
    pub origin_chat_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub done_means: Option<String>,
    pub status: Option<WorkItemStatus>,
    pub wait_note: Option<String>,
    pub comment_body: Option<String>,
    pub ask: Option<NeedsYouAsk>,
    pub force: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WorkItemDetail {
    pub item: WorkItemSummary,
    pub comments: Vec<WorkItemComment>,
}

impl Db {
    pub fn count_bot_items(&self, bot_id: &str) -> Result<(u32, u32), String> {
        let conn = self.conn();
        let needs_you: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM work_items WHERE owner_bot_id=?1 AND status='needs_you'",
                [bot_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("count needs_you failed: {e}"))?;
        let open_items: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM work_items WHERE owner_bot_id=?1 AND status NOT IN ('done','canceled')",
                [bot_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("count open items failed: {e}"))?;
        Ok((needs_you as u32, open_items as u32))
    }

    pub fn add_item(&self, input: NewItemInput) -> Result<WorkItemSummary, String> {
        let now = now_unix_ms();
        let uid = format!("it_{}", uuid::Uuid::new_v4().simple());
        let item_id = {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO work_items (
                    uid, owner_bot_id, origin_chat_id, assignee_kind, assignee_bot_id,
                    title, description, done_means, status, version, created_at, updated_at, waiting_since
                ) VALUES (?1,?2,?3,'bot',?2,?4,?5,?6,?7,1,?8,?8,CASE WHEN ?7='waiting' THEN ?8 END)",
                params![
                    uid,
                    input.bot_id,
                    input.origin_chat_id,
                    input.title,
                    input.description,
                    input.done_means,
                    input.status.as_str(),
                    now
                ],
            )
            .map_err(|e| format!("insert work_item failed: {e}"))?;
            let id = conn.last_insert_rowid();
            for link in &input.links {
                let lid = format!("lnk_{}", uuid::Uuid::new_v4().simple());
                conn.execute(
                    "INSERT INTO item_links (id, item_id, kind, ref_value, meta_json, created_at)
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    params![lid, id, link.kind, link.ref_value, link.label, now],
                )
                .map_err(|e| format!("insert item_link failed: {e}"))?;
            }
            id
        };
        self.get_item_detail(item_id)?
            .map(|d| d.item)
            .ok_or_else(|| "item_missing_after_insert".into())
    }

    pub fn list_items(&self, bot_slug: Option<&str>, include_closed: bool) -> Result<Vec<WorkItemSummary>, String> {
        let conn = self.conn();
        let sql = match (bot_slug.is_some(), include_closed) {
            (true, true) => {
                "SELECT w.id, w.uid, b.host_name || '/' || b.slug, b.name, b.host_name,
                        w.title, w.description, w.done_means, w.status, w.wait_note, w.version, w.updated_at, w.origin_chat_id
                 FROM work_items w JOIN bots b ON b.id = w.owner_bot_id
                 WHERE b.slug = ?1
                 ORDER BY CASE WHEN w.status='needs_you' THEN 0 ELSE 1 END, w.updated_at DESC"
            }
            (true, false) => {
                "SELECT w.id, w.uid, b.host_name || '/' || b.slug, b.name, b.host_name,
                        w.title, w.description, w.done_means, w.status, w.wait_note, w.version, w.updated_at, w.origin_chat_id
                 FROM work_items w JOIN bots b ON b.id = w.owner_bot_id
                 WHERE b.slug = ?1 AND w.status NOT IN ('done','canceled')
                 ORDER BY CASE WHEN w.status='needs_you' THEN 0 ELSE 1 END, w.updated_at DESC"
            }
            (false, true) => {
                "SELECT w.id, w.uid, b.host_name || '/' || b.slug, b.name, b.host_name,
                        w.title, w.description, w.done_means, w.status, w.wait_note, w.version, w.updated_at, w.origin_chat_id
                 FROM work_items w JOIN bots b ON b.id = w.owner_bot_id
                 ORDER BY CASE WHEN w.status='needs_you' THEN 0 ELSE 1 END, w.updated_at DESC"
            }
            (false, false) => {
                "SELECT w.id, w.uid, b.host_name || '/' || b.slug, b.name, b.host_name,
                        w.title, w.description, w.done_means, w.status, w.wait_note, w.version, w.updated_at, w.origin_chat_id
                 FROM work_items w JOIN bots b ON b.id = w.owner_bot_id
                 WHERE w.status NOT IN ('done','canceled')
                 ORDER BY CASE WHEN w.status='needs_you' THEN 0 ELSE 1 END, w.updated_at DESC"
            }
        };
        let mut stmt = conn.prepare(sql).map_err(|e| format!("prepare items failed: {e}"))?;
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<WorkItemSummary> {
            let status_s: String = r.get(8)?;
            Ok(WorkItemSummary {
                id: r.get(0)?,
                uid: r.get(1)?,
                bot_ref: r.get(2)?,
                bot_name: r.get(3)?,
                host_name: r.get(4)?,
                origin_chat_id: r.get(12)?,
                title: r.get(5)?,
                description: r.get(6)?,
                done_means: r.get(7)?,
                status: WorkItemStatus::from_str_lossy(&status_s).unwrap_or_default(),
                wait_note: r.get(9)?,
                version: r.get(10)?,
                updated_at: r.get(11)?,
                pending_ask: None,
                links: Vec::new(),
            })
        };
        let mut out = Vec::new();
        if let Some(slug) = bot_slug {
            let rows = stmt
                .query_map([slug], map_row)
                .map_err(|e| format!("query items failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read item row: {e}"))?);
            }
        } else {
            let rows = stmt
                .query_map([], map_row)
                .map_err(|e| format!("query items failed: {e}"))?;
            for r in rows {
                out.push(r.map_err(|e| format!("read item row: {e}"))?);
            }
        }
        drop(stmt);
        if out.is_empty() {
            return Ok(out);
        }
        // Bulk load links and latest unanswered ask for all matching items.
        let mut links_by_item: std::collections::HashMap<i64, Vec<WorkItemLink>> =
            std::collections::HashMap::new();
        let mut asks_by_item: std::collections::HashMap<i64, NeedsYouAsk> =
            std::collections::HashMap::new();
        {
            let mut lstmt = conn
                .prepare("SELECT item_id, kind, ref_value, meta_json FROM item_links ORDER BY created_at ASC")
                .map_err(|e| format!("prepare bulk item links failed: {e}"))?;
            let lrows = lstmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        WorkItemLink {
                            kind: r.get(1)?,
                            ref_value: r.get(2)?,
                            label: r.get(3)?,
                        },
                    ))
                })
                .map_err(|e| format!("query bulk item links failed: {e}"))?;
            for r in lrows {
                let (iid, lnk) = r.map_err(|e| format!("read bulk item link: {e}"))?;
                links_by_item.entry(iid).or_default().push(lnk);
            }
            drop(lstmt);

            let mut astmt = conn
                .prepare(
                    "SELECT item_id, ask_json
                     FROM (
                         SELECT item_id, ask_json,
                                ROW_NUMBER() OVER (PARTITION BY item_id ORDER BY created_at DESC, rowid DESC) AS rn
                         FROM item_comments
                         WHERE ask_json IS NOT NULL AND answered_at IS NULL
                     )
                     WHERE rn = 1",
                )
                .map_err(|e| format!("prepare bulk pending asks failed: {e}"))?;
            let arows = astmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| format!("query bulk pending asks failed: {e}"))?;
            for r in arows {
                let (iid, raw) = r.map_err(|e| format!("read bulk pending ask: {e}"))?;
                if let Ok(ask) = serde_json::from_str::<NeedsYouAsk>(&raw) {
                    asks_by_item.insert(iid, ask);
                }
            }
        }
        for item in &mut out {
            item.links = links_by_item.remove(&item.id).unwrap_or_default();
            item.pending_ask = asks_by_item.remove(&item.id);
        }
        Ok(out)
    }

    pub fn get_item_detail(&self, item_id: i64) -> Result<Option<WorkItemDetail>, String> {
        let item_opt = {
            let conn = self.conn();
            conn.query_row(
                "SELECT w.id, w.uid, b.host_name || '/' || b.slug, b.name, b.host_name,
                        w.title, w.description, w.done_means, w.status, w.wait_note, w.version, w.updated_at, w.origin_chat_id
                 FROM work_items w JOIN bots b ON b.id = w.owner_bot_id
                 WHERE w.id = ?1",
                [item_id],
                |r| {
                    let status_s: String = r.get(8)?;
                    Ok(WorkItemSummary {
                        id: r.get(0)?,
                        uid: r.get(1)?,
                        bot_ref: r.get(2)?,
                        bot_name: r.get(3)?,
                        host_name: r.get(4)?,
                        origin_chat_id: r.get(12)?,
                        title: r.get(5)?,
                        description: r.get(6)?,
                        done_means: r.get(7)?,
                        status: WorkItemStatus::from_str_lossy(&status_s).unwrap_or_default(),
                        wait_note: r.get(9)?,
                        version: r.get(10)?,
                        updated_at: r.get(11)?,
                        pending_ask: None,
                        links: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(|e| format!("query item failed: {e}"))?
        };
        let Some(mut item) = item_opt else {
            return Ok(None);
        };
        let comments = self.list_item_comments(item.id)?;
        item.pending_ask = comments
            .iter()
            .rev()
            .find(|c| c.ask.is_some() && c.answered_at.is_none())
            .and_then(|c| c.ask.clone());
        item.links = self.list_item_links(item.id)?;
        Ok(Some(WorkItemDetail { item, comments }))
    }

    pub fn list_item_links(&self, item_id: i64) -> Result<Vec<WorkItemLink>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT kind, ref_value, meta_json FROM item_links WHERE item_id = ?1 ORDER BY created_at ASC",
            )
            .map_err(|e| format!("prepare links failed: {e}"))?;
        let rows = stmt
            .query_map([item_id], |r| {
                Ok(WorkItemLink {
                    kind: r.get(0)?,
                    ref_value: r.get(1)?,
                    label: r.get(2)?,
                })
            })
            .map_err(|e| format!("query links failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read link row: {e}"))?);
        }
        Ok(out)
    }

    pub fn add_item_link(
        &self,
        item_id: i64,
        kind: &str,
        ref_value: &str,
        label: Option<&str>,
    ) -> Result<(), String> {
        let lid = format!("lnk_{}", uuid::Uuid::new_v4().simple());
        let conn = self.conn();
        conn.execute(
            "INSERT INTO item_links (id, item_id, kind, ref_value, meta_json, created_at)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![lid, item_id, kind, ref_value, label, now_unix_ms()],
        )
        .map_err(|e| format!("insert item_link failed: {e}"))?;
        Ok(())
    }

    pub fn list_item_comments(&self, item_id: i64) -> Result<Vec<WorkItemComment>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, actor_kind, actor_id, body, ask_json, answered_at, created_at
                 FROM item_comments WHERE item_id = ?1 ORDER BY created_at ASC",
            )
            .map_err(|e| format!("prepare comments failed: {e}"))?;
        let rows = stmt
            .query_map([item_id], |r| {
                let ask_raw: Option<String> = r.get(4)?;
                let ask = ask_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<NeedsYouAsk>(s).ok());
                Ok(WorkItemComment {
                    id: r.get(0)?,
                    actor_kind: r.get(1)?,
                    actor_id: r.get(2)?,
                    body: r.get(3)?,
                    ask,
                    answered_at: r.get(5)?,
                    created_at: r.get(6)?,
                })
            })
            .map_err(|e| format!("query comments failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read comment row: {e}"))?);
        }
        Ok(out)
    }

    pub fn update_item(&self, mut inp: UpdateItemInput) -> Result<WorkItemSummary, String> {
        let detail = self
            .get_item_detail(inp.item_id)?
            .ok_or_else(|| format!("item_not_found: {}", inp.item_id))?;
        let cur = detail.item;
        if let Some(exp) = inp.expected_version
            && exp != cur.version
        {
            return Err(format!(
                "version_conflict: expected {exp}, current is {}",
                cur.version
            ));
        }

        let next_status = inp.status.unwrap_or(cur.status);
        // Guards apply to the close itself, so later comments or edits on a closed item still work.
        let closing = inp.status.is_some_and(WorkItemStatus::is_closed);
        if closing && !inp.force {
            let blockers = self.open_work_blockers(inp.item_id)?;
            if !blockers.is_empty() {
                let guidance = if next_status == WorkItemStatus::Done {
                    "Wait for this work to finish, or pass `--force --reason '...'` if closing anyway is intentional."
                } else {
                    "Finish or stop this work first, or pass `--force` with `--reason '...'` if dropping it is intentional."
                };
                return Err(format!(
                    "item_has_open_work: Item {} still has open work attached:\n{}\n{guidance}",
                    inp.item_id,
                    blockers.join("\n")
                ));
            }
        }
        if closing && next_status == WorkItemStatus::Canceled && inp.reason.as_deref().unwrap_or("").trim().is_empty() {
            return Err("missing_reason: canceling an item requires --reason".into());
        }

        let now = now_unix_ms();
        let next_title = inp.title.unwrap_or(cur.title);
        let next_desc = inp.description.or(cur.description);
        let next_done = inp.done_means.or(cur.done_means);
        let next_wait_note = if next_status == WorkItemStatus::Waiting {
            inp.wait_note.or(cur.wait_note)
        } else {
            None
        };

        let conn = self.conn();
        conn.execute(
            "UPDATE work_items
             SET title=?1, description=?2, done_means=?3, status=?4, wait_note=?5, version=version+1, updated_at=?6,
                 waiting_since = CASE WHEN ?4 <> 'waiting' THEN NULL WHEN ?8 OR waiting_since IS NULL THEN ?6 ELSE waiting_since END,
                 check_back_at = CASE WHEN ?4 <> 'waiting' OR ?8 THEN NULL ELSE check_back_at END,
                 origin_chat_id = COALESCE(?9, origin_chat_id)
             WHERE id=?7",
            params![
                next_title,
                next_desc,
                next_done,
                next_status.as_str(),
                next_wait_note,
                now,
                inp.item_id,
                inp.status == Some(WorkItemStatus::Waiting),
                inp.origin_chat_id
            ],
        )
        .map_err(|e| format!("update work_item failed: {e}"))?;
        if let Some(mut ask) = inp.ask.take() {
            let cid = format!("cmt_{}", uuid::Uuid::new_v4().simple());
            ask.comment_id = cid.clone();
            let context_body = inp
                .comment_body
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| ask.context.clone());
            if ask.context.is_empty() {
                ask.context = context_body.clone();
            }
            let ask_json = serde_json::to_string(&ask)
                .map_err(|e| format!("serialize ask failed: {e}"))?;
            // Supersede earlier unanswered asks per Orca's Needs-you rule.
            conn.execute(
                "UPDATE item_comments SET answered_at = ?1 WHERE item_id = ?2 AND ask_json IS NOT NULL AND answered_at IS NULL",
                params![now, inp.item_id],
            )
            .map_err(|e| format!("supersede old asks failed: {e}"))?;
            conn.execute(
                "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, ask_json, created_at)
                 VALUES (?1,?2,'bot',?3,?4,?5,?6)",
                params![cid, inp.item_id, cur.bot_ref, context_body, ask_json, now],
            )
            .map_err(|e| format!("insert ask comment failed: {e}"))?;
        } else if let Some(body) = inp.comment_body.filter(|s| !s.trim().is_empty()) {
            let cid = format!("cmt_{}", uuid::Uuid::new_v4().simple());
            conn.execute(
                "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, created_at)
                 VALUES (?1,?2,'bot',?3,?4,?5)",
                params![cid, inp.item_id, cur.bot_ref, body, now],
            )
            .map_err(|e| format!("insert comment failed: {e}"))?;
        } else if let Some(reason) = inp.reason.filter(|s| !s.trim().is_empty()) {
            let cid = format!("cmt_{}", uuid::Uuid::new_v4().simple());
            conn.execute(
                "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, created_at)
                 VALUES (?1,?2,'bot',?3,?4,?5)",
                params![cid, inp.item_id, cur.bot_ref, reason, now],
            )
            .map_err(|e| format!("insert reason comment failed: {e}"))?;
        }
        drop(conn);
        self.get_item_detail(inp.item_id)?
            .map(|d| d.item)
            .ok_or_else(|| "item_missing_after_update".into())
    }

    /// Live workers and active wait automations that closing the item would drop.
    fn open_work_blockers(&self, item_id: i64) -> Result<Vec<String>, String> {
        let conn = self.conn();
        let mut out = Vec::new();
        let mut stmt = conn
            .prepare(
                "SELECT d.id, d.status FROM item_links l
                 JOIN dispatches d ON d.id = l.ref_value
                 WHERE l.item_id = ?1 AND l.kind = 'dispatch'
                   AND d.status IN ('spawning', 'running', 'waiting_reply')",
            )
            .map_err(|e| format!("prepare open workers failed: {e}"))?;
        let rows = stmt
            .query_map([item_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("query open workers failed: {e}"))?;
        for r in rows {
            let (id, status) = r.map_err(|e| format!("read open worker: {e}"))?;
            out.push(format!("- Live worker: dispatch:{id} ({status})"));
        }
        drop(stmt);
        let mut stmt = conn
            .prepare(
                "SELECT id, name FROM automations
                 WHERE linked_item_id = ?1 AND enabled = 1 AND (expires_at IS NULL OR expires_at > ?2)",
            )
            .map_err(|e| format!("prepare open waits failed: {e}"))?;
        let rows = stmt
            .query_map(params![item_id, now_unix_ms()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| format!("query open waits failed: {e}"))?;
        for r in rows {
            let (id, name) = r.map_err(|e| format!("read open wait: {e}"))?;
            out.push(format!("- Active wait: automation:{id} ({name})"));
        }
        Ok(out)
    }

    /// Moves an item to another bot on this host, or hands it to the owner; links, comments and
    /// status stay. Reassigning to the current assignee is a no-op.
    pub fn reassign_item(
        &self,
        item_id: i64,
        target: ReassignTarget<'_>,
        note: Option<&str>,
        expected_version: Option<i64>,
        actor_kind: &str,
    ) -> Result<ReassignOutcome, String> {
        let (owner_bot_id, assignee_kind, version, from_bot_name, from_ref): (String, String, i64, String, String) = {
            let conn = self.conn();
            conn.query_row(
                "SELECT w.owner_bot_id, w.assignee_kind, w.version, b.name, b.host_name || '/' || b.slug
                 FROM work_items w JOIN bots b ON b.id = w.owner_bot_id WHERE w.id = ?1",
                [item_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| format!("query item failed: {e}"))?
            .ok_or_else(|| format!("item_not_found: {item_id}"))?
        };
        if let Some(exp) = expected_version
            && exp != version
        {
            return Err(format!("version_conflict: expected {exp}, current is {version}"));
        }
        let same = match target {
            ReassignTarget::Owner => assignee_kind == "owner",
            ReassignTarget::Bot { id, .. } => assignee_kind == "bot" && owner_bot_id == id,
        };
        if !same {
            let now = now_unix_ms();
            let to_words = match target {
                ReassignTarget::Owner => "the owner".to_string(),
                ReassignTarget::Bot { name, .. } => name.to_string(),
            };
            let note = note.map(str::trim).filter(|n| !n.is_empty());
            let body = match note {
                Some(n) => format!("Reassigned to {to_words} from {from_bot_name}: \"{n}\""),
                None => format!("Reassigned to {to_words} from {from_bot_name}."),
            };
            let actor_id = if actor_kind == "owner" { "owner" } else { from_ref.as_str() };
            let conn = self.conn();
            match target {
                ReassignTarget::Owner => conn.execute(
                    "UPDATE work_items SET assignee_kind='owner', assignee_bot_id=NULL,
                        version=version+1, updated_at=?1 WHERE id=?2",
                    params![now, item_id],
                ),
                ReassignTarget::Bot { id, .. } => conn.execute(
                    "UPDATE work_items SET owner_bot_id=?1, assignee_kind='bot', assignee_bot_id=?1,
                        version=version+1, updated_at=?2 WHERE id=?3",
                    params![id, now, item_id],
                ),
            }
            .map_err(|e| format!("reassign work_item failed: {e}"))?;
            conn.execute(
                "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, created_at)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    format!("cmt_{}", uuid::Uuid::new_v4().simple()),
                    item_id,
                    actor_kind,
                    actor_id,
                    body,
                    now
                ],
            )
            .map_err(|e| format!("insert reassign comment failed: {e}"))?;
        }
        let item = self
            .get_item_detail(item_id)?
            .map(|d| d.item)
            .ok_or_else(|| "item_missing_after_reassign".to_string())?;
        Ok(ReassignOutcome {
            item,
            changed: !same,
            from_bot_name,
        })
    }

    /// One check-back per Waiting episode for bot-assigned items of unpaused bots that waited
    /// `WAITING_CHECK_BACK_MS` with no active wait automation linked: a system comment on the
    /// item plus mail to the bot. Returns `(bot slug, mail body)` per item checked back.
    pub fn run_waiting_check_backs(&self, now: i64) -> Result<Vec<(String, String)>, String> {
        let cli_bin = crate::preamble::CLI_BIN;
        let due: Vec<(i64, String, Option<String>, String, Option<String>)> = {
            let conn = self.conn();
            let mut stmt = conn
                .prepare(
                    "SELECT w.id, b.host_name || '/' || b.slug, b.home_chat_id, w.title, w.wait_note
                     FROM work_items w JOIN bots b ON b.id = w.owner_bot_id
                     WHERE w.status = 'waiting' AND w.assignee_kind = 'bot' AND b.paused = 0
                       AND w.check_back_at IS NULL AND w.waiting_since <= ?1
                       AND NOT EXISTS (
                         SELECT 1 FROM automations a
                         WHERE a.linked_item_id = w.id AND a.enabled = 1
                           AND (a.expires_at IS NULL OR a.expires_at > ?2))",
                )
                .map_err(|e| format!("prepare check-backs failed: {e}"))?;
            let rows = stmt
                .query_map(params![now - WAITING_CHECK_BACK_MS, now], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| format!("query check-backs failed: {e}"))?;
            rows.collect::<Result<_, _>>()
                .map_err(|e| format!("read check-back row: {e}"))?
        };
        let mut checked = Vec::new();
        for (item_id, bot_ref, home_chat_id, title, note) in due {
            let note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
            let waited = match &note {
                Some(n) => format!("Waited 3 days on \"{n}\" with nothing set to wake you."),
                None => "Waited 3 days with nothing set to wake you.".to_string(),
            };
            {
                let conn = self.conn();
                let marked = conn
                    .execute(
                        "UPDATE work_items SET check_back_at=?1 WHERE id=?2 AND check_back_at IS NULL",
                        params![now, item_id],
                    )
                    .map_err(|e| format!("mark check-back failed: {e}"))?;
                if marked == 0 {
                    continue;
                }
                conn.execute(
                    "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, created_at)
                     VALUES (?1,?2,'system','check_back',?3,?4)",
                    params![format!("cmt_{}", uuid::Uuid::new_v4().simple()), item_id, waited, now],
                )
                .map_err(|e| format!("insert check-back comment failed: {e}"))?;
            }
            let on = note.map(|n| format!(" on '{n}'")).unwrap_or_default();
            let body = format!(
                "Item #{item_id} \"{title}\" has waited 3 days{on} with nothing set to wake you. \
                 Check it, then set a wait (`{cli_bin} auto add --bot {bot_ref} --in <duration> --item {item_id} --prompt '...'`), move it, or close it."
            );
            self.send_mail(NewMailInput {
                from_addr: format!("item:{item_id}"),
                to_addr: format!("bot:{bot_ref}"),
                to_chat_id: home_chat_id,
                run_id: None,
                dispatch_id: None,
                item_id: Some(item_id),
                msg_type: "item".into(),
                subject: format!("Item #{item_id} check-back"),
                body: body.clone(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some(format!("item:{item_id}")),
                wake_state: None,
                wake_mode: None,
            })?;
            let slug = bot_ref.split_once('/').map_or(bot_ref.as_str(), |(_, s)| s).to_string();
            checked.push((slug, body));
        }
        Ok(checked)
    }

    pub fn answer_item(
        &self,
        item_id: i64,
        comment_id: Option<&str>,
        answer_text: &str,
        actor_id: &str,
    ) -> Result<WorkItemSummary, String> {
        let trimmed = answer_text.trim();
        if trimmed.is_empty() {
            return Err("empty_answer: answer text cannot be empty".into());
        }
        let detail = self
            .get_item_detail(item_id)?
            .ok_or_else(|| format!("item_not_found: {item_id}"))?;
        let now = now_unix_ms();
        {
            let conn = self.conn();
            if let Some(cid) = comment_id {
                conn.execute(
                    "UPDATE item_comments SET answered_at = ?1 WHERE id = ?2 AND item_id = ?3",
                    params![now, cid, item_id],
                )
                .map_err(|e| format!("mark ask answered failed: {e}"))?;
            } else {
                conn.execute(
                    "UPDATE item_comments SET answered_at = ?1 WHERE item_id = ?2 AND ask_json IS NOT NULL AND answered_at IS NULL",
                    params![now, item_id],
                )
                .map_err(|e| format!("mark asks answered failed: {e}"))?;
            }
            let ans_cid = format!("cmt_{}", uuid::Uuid::new_v4().simple());
            conn.execute(
                "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, created_at)
                 VALUES (?1,?2,'owner',?3,?4,?5)",
                params![ans_cid, item_id, actor_id, trimmed, now],
            )
            .map_err(|e| format!("insert answer comment failed: {e}"))?;

            let next_status = if detail.item.status == WorkItemStatus::NeedsYou {
                WorkItemStatus::InProgress.as_str()
            } else {
                detail.item.status.as_str()
            };
            conn.execute(
                "UPDATE work_items SET status=?1, version=version+1, updated_at=?2 WHERE id=?3",
                params![next_status, now, item_id],
            )
            .map_err(|e| format!("update item after answer failed: {e}"))?;
        }
        self.get_item_detail(item_id)?
            .map(|d| d.item)
            .ok_or_else(|| "item_missing_after_answer".into())
    }

    /// Transitions `needs_you` Work Items back to `in_progress` when the owner replies directly
    /// inside the bot's running terminal session (without pushing a duplicate prompt or mail).
    pub fn sync_needs_you_direct_session_reply(
        &self,
        bot_id: &str,
        matched_chat_id: Option<&str>,
        live_pane_ids: &std::collections::HashSet<u64>,
        pane_id: u64,
        min_age_ms: i64,
    ) -> Result<Vec<i64>, String> {
        let now = now_unix_ms();
        let (chat_panes, candidates): (
            std::collections::HashMap<String, Option<u64>>,
            Vec<(i64, Option<String>, i64)>,
        ) = {
            let conn = self.conn();
            let mut chat_panes = std::collections::HashMap::new();
            let mut cstmt = conn
                .prepare("SELECT id, tern_pane_id FROM bot_chats WHERE bot_id = ?1")
                .map_err(|e| format!("prepare bot_chats failed: {e}"))?;
            let crows = cstmt
                .query_map([bot_id], |r| {
                    let cid: String = r.get(0)?;
                    let pid: Option<i64> = r.get(1)?;
                    Ok((cid, pid.and_then(|v| u64::try_from(v).ok())))
                })
                .map_err(|e| format!("query bot_chats failed: {e}"))?;
            for r in crows {
                let (cid, pid) = r.map_err(|e| format!("read bot_chat row: {e}"))?;
                chat_panes.insert(cid, pid);
            }
            drop(cstmt);

            let mut stmt = conn
                .prepare(
                    "SELECT id, origin_chat_id, updated_at FROM work_items
                     WHERE owner_bot_id = ?1 AND status = 'needs_you'",
                )
                .map_err(|e| format!("prepare direct_reply items failed: {e}"))?;
            let rows = stmt
                .query_map([bot_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| format!("query direct_reply items failed: {e}"))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| format!("read direct_reply item row: {e}"))?);
            }
            (chat_panes, out)
        };

        let mut transitioned = Vec::new();
        let conn = self.conn();
        for (item_id, origin_chat_id, updated_at) in candidates {
            if min_age_ms > 0 && now.saturating_sub(updated_at) < min_age_ms {
                continue;
            }
            let bound_to_other_live = match origin_chat_id.as_deref() {
                Some(cid) => {
                    if matched_chat_id == Some(cid) {
                        false
                    } else {
                        chat_panes
                            .get(cid)
                            .and_then(|p| *p)
                            .is_some_and(|pid| live_pane_ids.contains(&pid))
                    }
                }
                None => false,
            };
            if bound_to_other_live {
                continue;
            }
            let updated = conn
                .execute(
                    "UPDATE work_items SET status='in_progress', version=version+1, updated_at=?1
                     WHERE id=?2 AND status='needs_you'",
                    params![now, item_id],
                )
                .map_err(|e| format!("sync direct reply item failed: {e}"))?;
            if updated == 0 {
                continue;
            }
            conn.execute(
                "UPDATE item_comments SET answered_at = ?1
                 WHERE item_id = ?2 AND ask_json IS NOT NULL AND answered_at IS NULL",
                params![now, item_id],
            )
            .map_err(|e| format!("mark direct reply ask answered failed: {e}"))?;
            let cid = format!("cmt_{}", uuid::Uuid::new_v4().simple());
            let body = format!("Owner replied directly in running session (pane #{pane_id}).");
            conn.execute(
                "INSERT INTO item_comments (id, item_id, actor_kind, actor_id, body, created_at)
                 VALUES (?1,?2,'owner','session',?3,?4)",
                params![cid, item_id, body, now],
            )
            .map_err(|e| format!("insert direct reply comment failed: {e}"))?;
            transitioned.push(item_id);
        }
        Ok(transitioned)
    }
}
