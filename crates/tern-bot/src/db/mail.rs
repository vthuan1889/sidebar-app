use rusqlite::{OptionalExtension, params};
use tern_bot_proto::MailMessageSummary;

use crate::paths::now_unix_ms;

use super::Db;

#[derive(Clone, Debug)]
pub struct NewMailInput {
    pub from_addr: String,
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
                    msg_type, subject, body, payload_json, reply_to_id, created_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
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
                    now
                ],
            )
            .map_err(|e| format!("insert mail failed: {e}"))?;
        }
        self.get_mail(&id)?
            .ok_or_else(|| "mail_missing_after_insert".into())
    }

    pub fn get_mail(&self, id: &str) -> Result<Option<MailMessageSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, from_addr, to_addr, run_id, dispatch_id, item_id, msg_type, subject, body,
                    reply_to_id, delivery_id, acked_at, created_at
             FROM mail_messages WHERE id = ?1",
            [id],
            row_to_mail,
        )
        .optional()
        .map_err(|e| format!("query mail failed: {e}"))
    }

    pub fn ack_mail_delivery(&self, delivery_id: &str) -> Result<usize, String> {
        let conn = self.conn();
        conn.execute(
            "UPDATE mail_messages SET acked_at = ?1 WHERE delivery_id = ?2 AND acked_at IS NULL",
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
                     acked_at = COALESCE(acked_at, ?2)
                 WHERE id = ?3 AND acked_at IS NULL",
                params![delivery_tag, now, mail_id],
            )
        } else {
            conn.execute(
                "UPDATE mail_messages
                 SET delivery_id = ?1,
                     leased_at = COALESCE(leased_at, ?2)
                 WHERE id = ?3",
                params![delivery_tag, now, mail_id],
            )
        }
        .map_err(|e| format!("mark mail delivered failed: {e}"))?;
        Ok(n > 0)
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
        let mut sql = String::from(
            "SELECT id, from_addr, to_addr, run_id, dispatch_id, item_id, msg_type, subject, body,
                    reply_to_id, delivery_id, acked_at, created_at
             FROM mail_messages
             WHERE to_addr = ? AND acked_at IS NULL",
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
                "UPDATE mail_messages SET acked_at = COALESCE(acked_at, ?1) WHERE id = ?2",
                params![now_unix_ms(), question_msg_id],
            );
        }
        self.send_mail(NewMailInput {
            from_addr: from_addr.to_string(),
            to_addr: orig.from_addr,
            to_chat_id: None,
            run_id: orig.run_id,
            dispatch_id: orig.dispatch_id,
            item_id: orig.item_id,
            msg_type: "reply".into(),
            subject: format!("Re: {}", orig.subject),
            body: body.to_string(),
            payload_json: None,
            reply_to_id: Some(question_msg_id.to_string()),
        })
    }

    pub fn find_reply_for(&self, question_msg_id: &str) -> Result<Option<MailMessageSummary>, String> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, from_addr, to_addr, run_id, dispatch_id, item_id, msg_type, subject, body,
                    reply_to_id, delivery_id, acked_at, created_at
             FROM mail_messages
             WHERE reply_to_id = ?1
             ORDER BY created_at DESC LIMIT 1",
            [question_msg_id],
            row_to_mail,
        )
        .optional()
        .map_err(|e| format!("query reply failed: {e}"))
    }
}

fn row_to_mail(r: &rusqlite::Row<'_>) -> rusqlite::Result<MailMessageSummary> {
    Ok(MailMessageSummary {
        id: r.get(0)?,
        from_addr: r.get(1)?,
        to_addr: r.get(2)?,
        run_id: r.get(3)?,
        dispatch_id: r.get(4)?,
        item_id: r.get(5)?,
        msg_type: r.get(6)?,
        subject: r.get(7)?,
        body: r.get(8)?,
        reply_to_id: r.get(9)?,
        delivery_id: r.get(10)?,
        acked_at: r.get(11)?,
        created_at: r.get(12)?,
    })
}
