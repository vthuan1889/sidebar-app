use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use tern_bot_proto::{MailMessageSummary, MailUrgency};

use crate::paths::now_unix_ms;

use super::Db;

const MAIL_SELECT_COLS: &str = "id, from_addr, to_addr, to_chat_id, run_id, dispatch_id, item_id, \
    msg_type, subject, body, reply_to_id, thread_key, wake_state, wake_mode, wake_attempts, \
    wake_error, delivery_id, acked_at, created_at, from_chat_id, urgency";

/// Marks a mail already redriven once after a bot resume, so it is not redriven again.
pub const PAUSE_REDRIVE_MARKER: &str = "pause_redrive_once";

#[derive(Clone, Debug, Default)]
pub struct NewMailInput {
    pub from_addr: String,
    pub from_chat_id: Option<String>,
    pub to_addr: String,
    pub to_chat_id: Option<String>,
    pub run_id: Option<String>,
    pub dispatch_id: Option<String>,
    pub item_id: Option<i64>,
    pub msg_type: String,
    pub subject: String,
    pub body: String,
    pub payload_json: Option<String>,
    pub reply_to_id: Option<String>,
    pub thread_key: Option<String>,
    pub wake_state: Option<String>,
    pub wake_mode: Option<String>,
    pub urgency: MailUrgency,
}

impl Db {
    pub fn send_mail(&self, input: NewMailInput) -> Result<MailMessageSummary, String> {
        let id = format!("msg_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = now_unix_ms();
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO mail_messages (
                    id, from_addr, to_addr, to_chat_id, run_id, dispatch_id, item_id,
                    msg_type, subject, body, payload_json, reply_to_id,
                    thread_key, wake_state, wake_mode, wake_attempts, created_at, from_chat_id, urgency
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,0,?16,?17,?18)",
                params![
                    id,
                    input.from_addr,
                    input.to_addr,
                    input.to_chat_id,
                    input.run_id,
                    input.dispatch_id,
                    input.item_id,
                    input.msg_type,
                    input.subject,
                    input.body,
                    input.payload_json,
                    input.reply_to_id,
                    input.thread_key,
                    input.wake_state,
                    input.wake_mode,
                    now,
                    input.from_chat_id,
                    input.urgency.as_str()
                ],
            )
            .map_err(|e| format!("insert mail failed: {e}"))?;
        }
        self.get_mail(&id)?
            .ok_or_else(|| "mail_missing_after_insert".into())
    }

    pub fn get_mail(&self, id: &str) -> Result<Option<MailMessageSummary>, String> {
        let conn = self.conn();
        let sql = format!("SELECT {MAIL_SELECT_COLS} FROM mail_messages WHERE id = ?1");
        conn.query_row(&sql, [id], row_to_mail)
            .optional()
            .map_err(|e| format!("query mail failed: {e}"))
    }

    pub fn ack_mail_delivery(&self, delivery_id: &str) -> Result<usize, String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE mail_messages
             SET acked_at = ?1,
                 wake_state = CASE WHEN wake_state IS NOT NULL THEN 'delivered' ELSE NULL END,
                 wake_error = NULL
             WHERE delivery_id = ?2 AND acked_at IS NULL",
            params![now_unix_ms(), delivery_id],
        )
        .map_err(|e| format!("ack delivery failed: {e}"))
    }

    pub fn mark_mail_delivered(
        &self,
        mail_id: &str,
        delivery_tag: &str,
        ack: bool,
    ) -> Result<bool, String> {
        let now = now_unix_ms();
        let conn = self.conn();
        let n = if ack {
            conn.execute(
                "UPDATE mail_messages
                 SET delivery_id = ?1,
                     leased_at = COALESCE(leased_at, ?2),
                     acked_at = COALESCE(acked_at, ?2),
                     wake_state = CASE WHEN wake_state IS NOT NULL THEN 'delivered' ELSE NULL END,
                     wake_error = NULL
                 WHERE id = ?3 AND acked_at IS NULL",
                params![delivery_tag, now, mail_id],
            )
        } else {
            conn.execute(
                "UPDATE mail_messages
                 SET delivery_id = ?1,
                     leased_at = COALESCE(leased_at, ?2),
                     wake_state = CASE WHEN wake_state IS NOT NULL THEN 'delivered' ELSE NULL END,
                     wake_error = NULL
                 WHERE id = ?3",
                params![delivery_tag, now, mail_id],
            )
        }
        .map_err(|e| format!("mark mail delivered failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn set_mail_wake_state(
        &self,
        mail_id: &str,
        state: &str,
        mode: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE mail_messages
             SET wake_state = ?1,
                 wake_mode = COALESCE(?2, wake_mode),
                 wake_error = CASE
                     WHEN wake_error GLOB 'pause_redrive_once*' AND ?3 IS NULL AND ?1 = 'skipped_paused'
                         THEN wake_error
                     WHEN wake_error GLOB 'pause_redrive_once*' AND ?3 IS NOT NULL
                         THEN 'pause_redrive_once: ' || ?3
                     ELSE ?3
                 END
             WHERE id = ?4",
            params![state, mode, error, mail_id],
        )
        .map_err(|e| format!("set mail wake state failed: {e}"))?;
        Ok(())
    }

    /// Monotonic pending guard: only sets `wake_state = 'pending'` when the mail has not
    /// already been claimed (`in_flight`), delivered, failed, or acked.
    pub fn ensure_mail_pending_if_unclaimed(
        &self,
        mail_id: &str,
        mode: Option<&str>,
    ) -> Result<bool, String> {
        self.ensure_mail_pending_if_unclaimed_with_note(mail_id, mode, None)
    }

    pub fn ensure_mail_pending_if_unclaimed_with_note(
        &self,
        mail_id: &str,
        mode: Option<&str>,
        note: Option<&str>,
    ) -> Result<bool, String> {
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE mail_messages
                 SET wake_state = 'pending',
                     wake_mode = COALESCE(?1, wake_mode),
                     wake_error = CASE
                         WHEN wake_error GLOB 'pause_redrive_once*' AND ?2 IS NULL THEN wake_error
                         WHEN wake_error GLOB 'pause_redrive_once*' AND ?2 IS NOT NULL
                             THEN 'pause_redrive_once: ' || ?2
                         ELSE ?2
                     END
                 WHERE id = ?3
                   AND acked_at IS NULL
                   AND (wake_state IS NULL OR wake_state = 'pending')",
                params![mode, note, mail_id],
            )
            .map_err(|e| format!("ensure mail pending if unclaimed failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn set_mail_urgency(&self, mail_id: &str, urgency: MailUrgency) -> Result<(), String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE mail_messages SET urgency = ?1 WHERE id = ?2",
            params![urgency.as_str(), mail_id],
        )
        .map_err(|e| format!("set mail urgency failed: {e}"))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_pending_immediate_wakes_for_chat(
        &self,
        to_addr: &str,
        local_alias_addr: &str,
        chat_id: &str,
        chat_thread_key: Option<&str>,
        is_home_chat: bool,
        max_attempts: u32,
        limit: usize,
    ) -> Result<Vec<MailMessageSummary>, String> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages \
             WHERE wake_state = 'pending' \
               AND acked_at IS NULL \
               AND wake_attempts < ?1 \
               AND urgency IN ('immediate', 'interrupt') \
               AND LOWER(to_addr) IN (LOWER(?2), LOWER(?3)) \
               AND ( \
                   to_chat_id = ?4 \
                   OR ( \
                       (to_chat_id IS NULL OR TRIM(to_chat_id) = '') \
                       AND ( \
                           (?5 IS NOT NULL AND COALESCE(thread_key, 'home') = ?5) \
                           OR (?6 = 1 AND COALESCE(thread_key, 'home') = 'home') \
                       ) \
                   ) \
               ) \
             ORDER BY CASE urgency WHEN 'interrupt' THEN 0 ELSE 1 END, created_at ASC \
             LIMIT ?7"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare immediate wakes for chat failed: {e}"))?;
        let rows = stmt
            .query_map(
                params![
                    max_attempts as i64,
                    to_addr,
                    local_alias_addr,
                    chat_id,
                    chat_thread_key,
                    if is_home_chat { 1i64 } else { 0i64 },
                    limit.clamp(1, 50) as i64
                ],
                row_to_mail,
            )
            .map_err(|e| format!("query immediate wakes for chat failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read immediate wake row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn count_recent_immediate_mails_in_thread(
        &self,
        thread_key: &str,
        since_ms: i64,
    ) -> Result<usize, String> {
        let conn = self.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mail_messages \
                 WHERE urgency IN ('immediate', 'interrupt') \
                   AND LOWER(from_addr) LIKE 'bot:%' \
                   AND LOWER(to_addr) LIKE 'bot:%' \
                   AND COALESCE(thread_key, 'home') = ?1 \
                   AND created_at >= ?2",
                params![thread_key, since_ms],
                |r| r.get(0),
            )
            .map_err(|e| format!("count recent immediate mails failed: {e}"))?;
        Ok(count.max(0) as usize)
    }

    pub fn list_pending_wakes(
        &self,
        to_addr: Option<&str>,
        thread_key: Option<&str>,
        max_attempts: u32,
        limit: usize,
    ) -> Result<Vec<MailMessageSummary>, String> {
        let conn = self.conn();
        let mut sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages \
             WHERE wake_state = 'pending' AND acked_at IS NULL AND wake_attempts < ?"
        );
        let mut args: Vec<rusqlite::types::Value> = vec![(max_attempts as i64).into()];
        if let Some(to) = to_addr {
            sql.push_str(" AND to_addr = ?");
            args.push(to.to_string().into());
        }
        if let Some(tk) = thread_key {
            sql.push_str(" AND COALESCE(thread_key, 'home') = ?");
            args.push(tk.to_string().into());
        }
        sql.push_str(" ORDER BY created_at ASC LIMIT ?");
        args.push((limit.clamp(1, 200) as i64).into());

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare pending wakes failed: {e}"))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), row_to_mail)
            .map_err(|e| format!("query pending wakes failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read pending wake row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_pending_wakes_for_chat(
        &self,
        to_addr: &str,
        chat_id: &str,
        chat_thread_key: Option<&str>,
        max_attempts: u32,
        limit: usize,
    ) -> Result<Vec<MailMessageSummary>, String> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages \
             WHERE wake_state = 'pending' \
               AND acked_at IS NULL \
               AND wake_attempts < ?1 \
               AND to_addr = ?2 \
               AND ( \
                   to_chat_id = ?3 \
                   OR (to_chat_id IS NULL AND ?4 IS NOT NULL AND COALESCE(thread_key, 'home') = ?4) \
               ) \
             ORDER BY created_at ASC \
             LIMIT ?5"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare pending wakes for chat failed: {e}"))?;
        let rows = stmt
            .query_map(
                params![
                    max_attempts as i64,
                    to_addr,
                    chat_id,
                    chat_thread_key,
                    limit.clamp(1, 200) as i64
                ],
                row_to_mail,
            )
            .map_err(|e| format!("query pending wakes for chat failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read pending wake for chat row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn set_mails_to_chat_id_if_null(
        &self,
        mail_ids: &[String],
        chat_id: &str,
    ) -> Result<usize, String> {
        let cid = chat_id.trim();
        if mail_ids.is_empty() || cid.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin set_mails_to_chat_id tx failed: {e}"))?;
        let mut total = 0usize;
        for mid in mail_ids {
            let n = tx
                .execute(
                    "UPDATE mail_messages
                     SET to_chat_id = ?1
                     WHERE id = ?2 AND (to_chat_id IS NULL OR TRIM(to_chat_id) = '')",
                    params![cid, mid],
                )
                .map_err(|e| format!("set mail to_chat_id failed: {e}"))?;
            total += n;
        }
        tx.commit()
            .map_err(|e| format!("commit set_mails_to_chat_id tx failed: {e}"))?;
        Ok(total)
    }

    pub fn infer_reply_target_chat(
        &self,
        sender_addr: &str,
        recipient_addr: &str,
        sender_chat_id: Option<&str>,
        sender_chat_is_home: bool,
        sender_chat_thread_key: Option<&str>,
        explicit_thread_key: Option<&str>,
    ) -> Result<Option<String>, String> {
        let conn = self.conn();
        if let Some(tk) = explicit_thread_key.map(str::trim).filter(|s| !s.is_empty()) {
            return conn
                .query_row(
                    "SELECT from_chat_id FROM mail_messages
                     WHERE LOWER(from_addr) = LOWER(?1)
                       AND LOWER(to_addr) = LOWER(?2)
                       AND COALESCE(thread_key, 'home') = ?3
                       AND from_chat_id IS NOT NULL
                       AND TRIM(from_chat_id) != ''
                     ORDER BY created_at DESC
                     LIMIT 1",
                    params![recipient_addr, sender_addr, tk],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| format!("infer reply target chat by thread failed: {e}"));
        }
        let Some(cid) = sender_chat_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let non_home_tk = if sender_chat_is_home {
            None
        } else {
            sender_chat_thread_key
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "home")
        };
        let latest: Option<(String, i64)> = conn
            .query_row(
                "SELECT from_chat_id, created_at FROM mail_messages
                 WHERE LOWER(from_addr) = LOWER(?1)
                   AND LOWER(to_addr) = LOWER(?2)
                   AND from_chat_id IS NOT NULL
                   AND TRIM(from_chat_id) != ''
                   AND (
                       to_chat_id = ?3
                       OR (?4 IS NOT NULL AND COALESCE(thread_key, 'home') = ?4)
                   )
                 ORDER BY created_at DESC
                 LIMIT 1",
                params![recipient_addr, sender_addr, cid, non_home_tk],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("infer reply target chat by sender chat failed: {e}"))?;
        let Some((target_chat_id, created_at)) = latest else {
            return Ok(None);
        };
        if !sender_chat_is_home {
            return Ok(Some(target_chat_id));
        }
        if created_at < now_unix_ms() - 30 * 60 * 1000 {
            return Ok(None);
        }
        let already_replied: i64 = conn
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM mail_messages
                    WHERE LOWER(from_addr) = LOWER(?1)
                      AND LOWER(to_addr) = LOWER(?2)
                      AND created_at > ?3
                )",
                params![sender_addr, recipient_addr, created_at],
                |r| r.get(0),
            )
            .map_err(|e| format!("check subsequent outgoing mail failed: {e}"))?;
        Ok((already_replied == 0).then_some(target_chat_id))
    }

    pub fn has_any_pending_wakes(&self) -> Result<bool, String> {
        let conn = self.conn();
        let exists: i64 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM mail_messages WHERE wake_state = 'pending' AND acked_at IS NULL)",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("check pending wakes failed: {e}"))?;
        Ok(exists != 0)
    }

    pub fn count_all_pending_wakes(&self, max_attempts: u32) -> Result<usize, String> {
        let conn = self.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mail_messages
                 WHERE wake_state = 'pending' AND acked_at IS NULL AND wake_attempts < ?1",
                [max_attempts as i64],
                |r| r.get(0),
            )
            .map_err(|e| format!("count all pending wakes failed: {e}"))?;
        Ok(count.max(0) as usize)
    }

    /// Resets a bounded number of paused mails for `to_addrs` back to pending, at most once each.
    pub fn redrive_skipped_paused_for_addrs(
        &self,
        to_addrs: &[String],
        limit: usize,
    ) -> Result<usize, String> {
        if to_addrs.is_empty() || limit == 0 {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin paused redrive tx failed: {e}"))?;
        let placeholders = vec!["LOWER(?)"; to_addrs.len()].join(",");
        let sql = format!(
            "SELECT id FROM mail_messages
             WHERE wake_state = 'skipped_paused'
               AND acked_at IS NULL
               AND COALESCE(wake_error, '') NOT GLOB 'pause_redrive_once*'
               AND LOWER(to_addr) IN ({placeholders})
             ORDER BY created_at ASC
             LIMIT ?"
        );
        let mut args: Vec<rusqlite::types::Value> = to_addrs
            .iter()
            .map(|addr| addr.to_lowercase().into())
            .collect();
        args.push((limit as i64).into());
        let ids: Vec<String> = {
            let mut stmt = tx
                .prepare(&sql)
                .map_err(|e| format!("prepare paused redrive failed: {e}"))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(args.iter()), |r| r.get(0))
                .map_err(|e| format!("query paused redrive failed: {e}"))?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row.map_err(|e| format!("read paused redrive id failed: {e}"))?);
            }
            ids
        };
        let mut total = 0usize;
        for id in ids {
            let n = tx
                .execute(
                    "UPDATE mail_messages
                     SET wake_state = 'pending',
                         wake_attempts = 0,
                         wake_error = ?1,
                         leased_at = NULL
                     WHERE id = ?2 AND wake_state = 'skipped_paused' AND acked_at IS NULL",
                    params![PAUSE_REDRIVE_MARKER, id],
                )
                .map_err(|e| format!("redrive paused mail failed: {e}"))?;
            total += n;
        }
        tx.commit()
            .map_err(|e| format!("commit paused redrive tx failed: {e}"))?;
        Ok(total)
    }

    pub fn sqlite_data_version(&self) -> Result<i64, String> {
        let conn = self.conn();
        conn.query_row("PRAGMA data_version", [], |r| r.get(0))
            .map_err(|e| format!("query PRAGMA data_version failed: {e}"))
    }

    pub fn arm_mail_for_wake(
        &self,
        mail_id: &str,
        to_chat_id: Option<&str>,
        thread_key: Option<&str>,
        body: Option<&str>,
        wake_mode: &str,
    ) -> Result<Option<MailMessageSummary>, String> {
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE mail_messages
                 SET to_chat_id = COALESCE(?1, to_chat_id),
                     thread_key = COALESCE(?2, thread_key),
                     body = COALESCE(?3, body),
                     wake_state = 'pending',
                     wake_mode = ?4,
                     wake_error = NULL
                 WHERE id = ?5",
                params![to_chat_id, thread_key, body, wake_mode, mail_id],
            )
            .map_err(|e| format!("arm mail for wake failed: {e}"))?;
        }
        self.get_mail(mail_id)
    }

    pub fn count_pending_wakes_for_bot(&self, to_addr: &str) -> Result<usize, String> {
        let conn = self.conn();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mail_messages WHERE to_addr = ?1 AND wake_state = 'pending' AND acked_at IS NULL",
                [to_addr],
                |r| r.get(0),
            )
            .map_err(|e| format!("count pending wakes failed: {e}"))?;
        Ok(count.max(0) as usize)
    }

    pub fn claim_pending_wakes(&self, mail_ids: &[String]) -> Result<Vec<MailMessageSummary>, String> {
        if mail_ids.is_empty() {
            return Ok(Vec::new());
        }
        let now = now_unix_ms();
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin claim tx failed: {e}"))?;
        let select_sql = format!("SELECT {MAIL_SELECT_COLS} FROM mail_messages WHERE id = ?1");
        let mut claimed = Vec::new();
        for mid in mail_ids {
            let n = tx
                .execute(
                    "UPDATE mail_messages
                     SET wake_state = 'in_flight',
                         wake_attempts = wake_attempts + 1,
                         leased_at = ?1,
                         wake_error = CASE WHEN wake_error LIKE 'queued_%' THEN NULL ELSE wake_error END
                     WHERE id = ?2 AND wake_state = 'pending' AND acked_at IS NULL",
                    params![now, mid],
                )
                .map_err(|e| format!("claim wake failed: {e}"))?;
            if n > 0
                && let Some(row) = tx
                    .query_row(&select_sql, [mid], row_to_mail)
                    .optional()
                    .map_err(|e| format!("read claimed wake failed: {e}"))?
            {
                claimed.push(row);
            }
        }
        tx.commit().map_err(|e| format!("commit claim tx failed: {e}"))?;
        Ok(claimed)
    }

    pub fn mark_wakes_delivered(
        &self,
        mail_ids: &[String],
        delivery_tag: &str,
        ack: bool,
    ) -> Result<usize, String> {
        if mail_ids.is_empty() {
            return Ok(0);
        }
        let now = now_unix_ms();
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin mark delivered tx failed: {e}"))?;
        let mut total = 0usize;
        for mid in mail_ids {
            let n = if ack {
                tx.execute(
                    "UPDATE mail_messages
                     SET wake_state = 'delivered',
                         delivery_id = ?1,
                         leased_at = COALESCE(leased_at, ?2),
                         acked_at = COALESCE(acked_at, ?2),
                         wake_error = NULL
                     WHERE id = ?3",
                    params![delivery_tag, now, mid],
                )
            } else {
                tx.execute(
                    "UPDATE mail_messages
                     SET wake_state = 'delivered',
                         delivery_id = ?1,
                         leased_at = COALESCE(leased_at, ?2),
                         wake_error = NULL
                     WHERE id = ?3",
                    params![delivery_tag, now, mid],
                )
            }
            .map_err(|e| format!("mark wake delivered failed: {e}"))?;
            total += n;
        }
        tx.commit()
            .map_err(|e| format!("commit mark delivered tx failed: {e}"))?;
        Ok(total)
    }

    pub fn requeue_or_fail_wakes(
        &self,
        mail_ids: &[String],
        error: &str,
        max_attempts: u32,
    ) -> Result<usize, String> {
        if mail_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin requeue tx failed: {e}"))?;
        let mut total = 0usize;
        for mid in mail_ids {
            let n = tx
                .execute(
                    "UPDATE mail_messages
                     SET wake_state = CASE WHEN wake_attempts >= ?1 THEN 'failed' ELSE 'pending' END,
                         wake_error = CASE
                             WHEN wake_error GLOB 'pause_redrive_once*'
                                 THEN 'pause_redrive_once: ' || ?2
                             ELSE ?2
                         END
                     WHERE id = ?3 AND acked_at IS NULL",
                    params![max_attempts as i64, error, mid],
                )
                .map_err(|e| format!("requeue wake failed: {e}"))?;
            total += n;
        }
        tx.commit().map_err(|e| format!("commit requeue tx failed: {e}"))?;
        Ok(total)
    }

    pub fn touch_in_flight_wakes(&self, mail_ids: &[String]) -> Result<usize, String> {
        if mail_ids.is_empty() {
            return Ok(0);
        }
        let now = now_unix_ms();
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin touch_in_flight_wakes tx failed: {e}"))?;
        let mut total = 0usize;
        for mid in mail_ids {
            let n = tx
                .execute(
                    "UPDATE mail_messages
                     SET leased_at = ?1
                     WHERE id = ?2 AND wake_state = 'in_flight' AND acked_at IS NULL",
                    params![now, mid],
                )
                .map_err(|e| format!("touch in_flight wake failed: {e}"))?;
            total += n;
        }
        tx.commit()
            .map_err(|e| format!("commit touch_in_flight_wakes tx failed: {e}"))?;
        Ok(total)
    }

    pub fn recover_stale_in_flight_wakes(
        &self,
        stale_before_ms: i64,
        max_attempts: u32,
        active_chat_ids: &[String],
    ) -> Result<usize, String> {
        let conn = self.conn();
        let mut sql = String::from(
            "UPDATE mail_messages
             SET wake_state = CASE WHEN wake_attempts >= ? THEN 'failed' ELSE 'pending' END,
                 wake_error = COALESCE(wake_error, 'recovered_stale_in_flight')
             WHERE wake_state = 'in_flight'
               AND acked_at IS NULL
               AND COALESCE(leased_at, created_at) < ?",
        );
        let mut args: Vec<rusqlite::types::Value> = vec![
            (max_attempts as i64).into(),
            stale_before_ms.into(),
        ];
        if !active_chat_ids.is_empty() {
            let placeholders = vec!["?"; active_chat_ids.len()].join(", ");
            sql.push_str(&format!(
                " AND (to_chat_id IS NULL OR to_chat_id NOT IN ({placeholders}))"
            ));
            for cid in active_chat_ids {
                args.push(cid.clone().into());
            }
        }
        conn.execute(&sql, rusqlite::params_from_iter(args))
            .map_err(|e| format!("recover stale in_flight wakes failed: {e}"))
    }

    pub fn is_mail_acked(&self, mail_id: &str) -> Result<bool, String> {
        let conn = self.conn();
        let acked: Option<Option<i64>> = conn
            .query_row(
                "SELECT acked_at FROM mail_messages WHERE id = ?1",
                [mail_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("query mail acked failed: {e}"))?;
        Ok(matches!(acked, Some(Some(_))))
    }

    pub fn check_inbox(
        &self,
        to_addr: &str,
        types_filter: &[String],
        ack_delivery_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MailMessageSummary>, String> {
        if let Some(dlv) = ack_delivery_id
            && !dlv.trim().is_empty()
        {
            self.ack_mail_delivery(dlv.trim())?;
        }

        let now = now_unix_ms();
        let conn = self.conn();
        let mut sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages WHERE to_addr = ? AND acked_at IS NULL"
        );
        let mut args: Vec<String> = vec![to_addr.to_string()];
        if !types_filter.is_empty() {
            let placeholders = vec!["?"; types_filter.len()].join(",");
            sql.push_str(&format!(" AND msg_type IN ({placeholders})"));
            for t in types_filter {
                args.push(t.clone());
            }
        }
        sql.push_str(" ORDER BY created_at ASC LIMIT ?");
        let lim = limit.clamp(1, 50).to_string();
        args.push(lim);

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare inbox failed: {e}"))?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), row_to_mail)
            .map_err(|e| format!("query inbox failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read mail row failed: {e}"))?);
        }
        drop(stmt);

        for m in &mut out {
            if m.delivery_id.is_none() {
                let did = format!("dlv_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                conn.execute(
                    "UPDATE mail_messages SET delivery_id=?1, leased_at=?2 WHERE id=?3",
                    params![did, now, m.id],
                )
                .map_err(|e| format!("lease mail failed: {e}"))?;
                m.delivery_id = Some(did);
            }
        }
        Ok(out)
    }

    pub fn reply_to_mail(
        &self,
        question_msg_id: &str,
        from_addr: &str,
        body: &str,
    ) -> Result<MailMessageSummary, String> {
        self.reply_to_mail_with_chat(question_msg_id, from_addr, None, body)
    }

    pub fn reply_to_mail_with_chat(
        &self,
        question_msg_id: &str,
        from_addr: &str,
        from_chat_id: Option<&str>,
        body: &str,
    ) -> Result<MailMessageSummary, String> {
        let orig = self
            .get_mail(question_msg_id)?
            .ok_or_else(|| format!("message_not_found: '{question_msg_id}'"))?;
        if let Some(dispatch_id) = orig.from_addr.strip_prefix("dispatch:")
            && let Some(dispatch) = self.get_dispatch(dispatch_id)?
            && matches!(dispatch.status.as_str(), "settled" | "released" | "abandoned")
        {
            return Err(format!(
                "dispatch_inactive: worker dispatch '{dispatch_id}' has ended ({}) and will not read replies; nothing was sent. Follow up with `worker start --reuse-dispatch {dispatch_id}` or a new worker",
                dispatch.status
            ));
        }
        {
            let conn = self.conn();
            let _ = conn.execute(
                "UPDATE mail_messages
                 SET acked_at = COALESCE(acked_at, ?1),
                     wake_state = CASE WHEN wake_state IS NOT NULL THEN 'delivered' ELSE NULL END,
                     wake_error = NULL
                 WHERE id = ?2",
                params![now_unix_ms(), question_msg_id],
            );
        }
        let orig_thread_key_clone = orig.thread_key.clone();
        let reply_thread_key = match orig.thread_key.as_deref() {
            Some(tk) if tk.starts_with("dm:") => {
                if let Some(orig_peer) = orig.from_addr.strip_prefix("bot:")
                    && let Some(orig_peer_clean) = crate::headless::sanitize_thread_key(orig_peer)
                    && tk == format!("dm:{orig_peer_clean}")
                    && let Some(replier_peer) = from_addr.strip_prefix("bot:")
                    && let Some(replier_clean) = crate::headless::sanitize_thread_key(replier_peer)
                {
                    Some(format!("dm:{replier_clean}"))
                } else {
                    orig.thread_key
                }
            }
            _ => orig.thread_key,
        };
        let mut clean_from_chat_id = from_chat_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Some(ref sender_cid) = clean_from_chat_id.clone() {
            let orig_to_cid = orig
                .to_chat_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if orig_to_cid != Some(sender_cid.as_str()) {
                let sender_chat = self.get_chat(sender_cid).ok().flatten();
                if let Some(ocid) = orig_to_cid {
                    if let Some(orig_chat) = self.get_chat(ocid).ok().flatten()
                        && let Some(ref sc) = sender_chat
                        && sc.bot_id == orig_chat.bot_id
                        && is_dedicated_thread_key(orig_chat.thread_key.as_deref())
                        && sc.thread_key.as_deref() != orig_chat.thread_key.as_deref()
                    {
                        clean_from_chat_id = Some(ocid.to_string());
                    }
                } else if is_dedicated_thread_key(orig_thread_key_clone.as_deref())
                    && sender_chat
                        .as_ref()
                        .is_some_and(|sc| sc.kind == "task" && sc.thread_key.is_none())
                {
                    clean_from_chat_id = None;
                }
            }
        }
        self.send_mail(NewMailInput {
            from_addr: from_addr.to_string(),
            from_chat_id: clean_from_chat_id,
            to_addr: orig.from_addr,
            to_chat_id: orig.from_chat_id,
            run_id: orig.run_id,
            dispatch_id: orig.dispatch_id,
            item_id: orig.item_id,
            msg_type: "reply".into(),
            subject: format!("Re: {}", orig.subject),
            body: body.to_string(),
            payload_json: None,
            reply_to_id: Some(question_msg_id.to_string()),
            thread_key: reply_thread_key,
            wake_state: None,
            wake_mode: None,
            urgency: MailUrgency::Normal,
        })
    }

    pub fn find_reply_for(&self, question_msg_id: &str) -> Result<Option<MailMessageSummary>, String> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages WHERE reply_to_id = ?1 ORDER BY created_at DESC LIMIT 1"
        );
        conn.query_row(&sql, [question_msg_id], row_to_mail)
            .optional()
            .map_err(|e| format!("query reply failed: {e}"))
    }

    pub fn count_mail_badges_by_bot(&self) -> Result<HashMap<String, (u32, u32)>, String> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT LOWER(to_addr),
                        SUM(CASE WHEN wake_state IN ('pending', 'in_flight', 'failed', 'skipped_paused', 'hop_capped')
                                   OR (wake_state IS NULL AND (wake_mode = 'passive' OR msg_type IN ('note', 'reply')))
                                 THEN 1 ELSE 0 END) AS unread_cnt,
                        SUM(CASE WHEN wake_state IN ('failed', 'skipped_paused', 'hop_capped')
                                 THEN 1 ELSE 0 END) AS failed_cnt
                 FROM mail_messages
                 WHERE acked_at IS NULL AND LOWER(to_addr) LIKE 'bot:%'
                 GROUP BY LOWER(to_addr)",
            )
            .map_err(|e| format!("prepare mail badges query failed: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                let to_addr: String = r.get(0)?;
                let unread: i64 = r.get(1)?;
                let failed: i64 = r.get(2)?;
                Ok((to_addr, (unread.max(0) as u32, failed.max(0) as u32)))
            })
            .map_err(|e| format!("query mail badges failed: {e}"))?;
        let mut out = HashMap::new();
        for r in rows {
            let (addr, counts) = r.map_err(|e| format!("read mail badge row failed: {e}"))?;
            if counts.0 > 0 || counts.1 > 0 {
                out.insert(addr, counts);
            }
        }
        Ok(out)
    }

    pub fn list_bot_mails(
        &self,
        bot_addr: &str,
        local_alias_addr: &str,
        limit: usize,
    ) -> Result<Vec<MailMessageSummary>, String> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages \
             WHERE LOWER(to_addr) IN (LOWER(?1), LOWER(?2)) \
                OR LOWER(from_addr) IN (LOWER(?1), LOWER(?2)) \
             ORDER BY created_at DESC \
             LIMIT ?3"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare list_bot_mails failed: {e}"))?;
        let rows = stmt
            .query_map(params![bot_addr, local_alias_addr, limit.clamp(1, 100) as i64], row_to_mail)
            .map_err(|e| format!("query list_bot_mails failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read bot mail row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_unacked_passive_notes(
        &self,
        to_addr: &str,
        local_alias_addr: &str,
        limit: usize,
    ) -> Result<Vec<MailMessageSummary>, String> {
        let conn = self.conn();
        let sql = format!(
            "SELECT {MAIL_SELECT_COLS} FROM mail_messages \
             WHERE LOWER(to_addr) IN (LOWER(?1), LOWER(?2)) \
               AND wake_state IS NULL \
               AND acked_at IS NULL \
               AND (wake_mode = 'passive' OR msg_type IN ('note', 'reply')) \
             ORDER BY created_at ASC \
             LIMIT ?3"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare passive notes query failed: {e}"))?;
        let rows = stmt
            .query_map(params![to_addr, local_alias_addr, limit.clamp(1, 20) as i64], row_to_mail)
            .map_err(|e| format!("query passive notes failed: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("read passive note row failed: {e}"))?);
        }
        Ok(out)
    }

    pub fn reset_and_arm_mail_for_wake(
        &self,
        mail_id: &str,
        wake_mode: &str,
    ) -> Result<Option<MailMessageSummary>, String> {
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE mail_messages
                 SET wake_state = 'pending',
                     wake_mode = ?1,
                     wake_attempts = 0,
                     wake_error = CASE
                         WHEN wake_error GLOB 'pause_redrive_once*' THEN wake_error
                         ELSE NULL
                     END,
                     acked_at = NULL
                 WHERE id = ?2",
                params![wake_mode, mail_id],
            )
            .map_err(|e| format!("reset and arm mail for wake failed: {e}"))?;
        }
        self.get_mail(mail_id)
    }

    pub fn ack_mail_by_id(&self, mail_id: &str) -> Result<bool, String> {
        let now = now_unix_ms();
        let conn = self.conn();
        let n = conn
            .execute(
                "UPDATE mail_messages
                 SET acked_at = COALESCE(acked_at, ?1),
                     wake_state = CASE WHEN wake_state IS NOT NULL THEN 'delivered' ELSE wake_state END,
                     wake_error = NULL
                 WHERE id = ?2
                   AND (acked_at IS NULL OR wake_state IN ('failed', 'skipped_paused', 'hop_capped'))",
                params![now, mail_id],
            )
            .map_err(|e| format!("ack mail by id failed: {e}"))?;
        Ok(n > 0)
    }

    pub fn mark_passive_mails_acked(
        &self,
        mail_ids: &[String],
        delivery_tag: &str,
    ) -> Result<usize, String> {
        if mail_ids.is_empty() {
            return Ok(0);
        }
        let now = now_unix_ms();
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| format!("begin mark_passive_mails_acked tx failed: {e}"))?;
        let mut total = 0usize;
        for mid in mail_ids {
            let n = tx
                .execute(
                    "UPDATE mail_messages
                     SET delivery_id = COALESCE(delivery_id, ?1),
                         leased_at = COALESCE(leased_at, ?2),
                         acked_at = ?2
                     WHERE id = ?3 AND wake_state IS NULL AND acked_at IS NULL",
                    params![delivery_tag, now, mid],
                )
                .map_err(|e| format!("mark passive mail acked failed: {e}"))?;
            total += n;
        }
        tx.commit()
            .map_err(|e| format!("commit mark_passive_mails_acked tx failed: {e}"))?;
        Ok(total)
    }
}

fn is_dedicated_thread_key(tk: Option<&str>) -> bool {
    tk.map(str::trim).is_some_and(|s| {
        s.starts_with("dm:") || s.starts_with("item:") || s.starts_with("group:")
    })
}

fn row_to_mail(r: &rusqlite::Row<'_>) -> rusqlite::Result<MailMessageSummary> {
    let attempts_i: Option<i64> = r.get(14)?;
    let urgency_s: Option<String> = r.get(20)?;
    Ok(MailMessageSummary {
        id: r.get(0)?,
        from_addr: r.get(1)?,
        from_chat_id: r.get(19)?,
        to_addr: r.get(2)?,
        to_chat_id: r.get(3)?,
        run_id: r.get(4)?,
        dispatch_id: r.get(5)?,
        item_id: r.get(6)?,
        msg_type: r.get(7)?,
        subject: r.get(8)?,
        body: r.get(9)?,
        reply_to_id: r.get(10)?,
        thread_key: r.get(11)?,
        wake_state: r.get(12)?,
        wake_mode: r.get(13)?,
        urgency: urgency_s
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "normal".into()),
        wake_attempts: attempts_i.unwrap_or(0).max(0) as u32,
        wake_error: r.get(15)?,
        delivery_id: r.get(16)?,
        acked_at: r.get(17)?,
        created_at: r.get(18)?,
    })
}
