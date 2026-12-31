use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{
    BotGroupMemberSummary, BotGroupMessageSummary, MailMessageSummary, WakeDeliveryReceipt,
};

use crate::db::mail::NewMailInput;
use crate::headless::write_mail_file;
use crate::hub::{Hub, WakeMode, WakePolicy, WakeRequest};

pub const MAX_GROUP_HANDOFFS: u32 = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupPostResult {
    pub message: BotGroupMessageSummary,
    pub delivered_to: Vec<String>,
    #[serde(default)]
    pub deliveries: HashMap<String, WakeDeliveryReceipt>,
    pub delivery_errors: Vec<String>,
    pub handoff_capped: bool,
}

/// End (exclusive) of a quoted file reference (`@"..."`, `@'...'`) starting at `i`.
fn quoted_file_ref_end(c: &[char], i: usize) -> Option<usize> {
    if c[i] != '@' {
        return None;
    }
    match c.get(i + 1)? {
        '"' => {
            let (mut j, mut last_escaped) = (i + 2, None);
            while j < c.len() {
                match c[j] {
                    '"' => return Some(j + 1),
                    // `\"` stays inside the span unless nothing closes it later.
                    '\\' if c.get(j + 1) == Some(&'"') => {
                        last_escaped = Some(j + 2);
                        j += 2;
                    }
                    _ => j += 1,
                }
            }
            last_escaped
        }
        '\'' => c[i + 2..].iter().position(|&x| x == '\'').map(|p| i + 3 + p),
        _ => None,
    }
}

/// End (exclusive) of the code, quoted prose or rooted `@path` span starting at `i`.
fn unaddressed_end(c: &[char], i: usize) -> Option<usize> {
    let next = |from: usize, stop: &dyn Fn(char) -> bool| {
        c.get(from..).and_then(|s| s.iter().position(|&x| stop(x))).map(|p| from + p)
    };
    let fence = |mark: char| {
        let is_fence = |j: usize| c.get(j..j + 3).is_some_and(|s| s.iter().all(|&x| x == mark));
        is_fence(i).then(|| {
            (i + 3..c.len()).find(|&j| is_fence(j)).map_or(c.len(), |j| j + 3)
        })
    };
    match c[i] {
        '@' => {
            let rooted = match (c.get(i + 1), c.get(i + 2), c.get(i + 3)) {
                (Some('\\' | '/' | '~'), ..) => true,
                (Some(d), Some(':'), Some('\\' | '/')) => d.is_ascii_alphabetic(),
                _ => false,
            };
            rooted.then(|| next(i, &char::is_whitespace).unwrap_or(c.len()))
        }
        '`' => fence('`').or_else(|| {
            next(i + 1, &|x| x == '`' || x == '\n').filter(|&j| c[j] == '`').map(|j| j + 1)
        }),
        '~' => fence('~'),
        ' ' | '\t' | '>' if i == 0 || c[i - 1] == '\n' => {
            let gt = next(i, &|x| x != ' ' && x != '\t').filter(|&j| c[j] == '>')?;
            Some(next(gt, &|x| x == '\n' || x == '\r').unwrap_or(c.len()))
        }
        '\u{201c}' => next(i + 1, &|x| x == '\u{201d}').map(|j| j + 1),
        '"' => next(i + 1, &|x| x == '"' || x == '\n').filter(|&j| c[j] == '"').map(|j| j + 1),
        _ => None,
    }
}

fn blank_spans(c: &mut [char], end_of: fn(&[char], usize) -> Option<usize>) {
    let mut i = 0;
    while i < c.len() {
        match end_of(c, i) {
            Some(end) => {
                c[i..end].fill(' ');
                i = end;
            }
            None => i += 1,
        }
    }
}

/// Blanks what is data, never an address: fenced and inline code, block quotes, quoted prose and
/// file `@path` references. Quoted file references go first so a stray quote before one never
/// pairs with its opening quote; the rest share one left-to-right pass so the span that opens
/// first owns its closing quote or backtick.
pub fn mask_unaddressed(text: &str) -> String {
    let mut c: Vec<char> = text.chars().collect();
    blank_spans(&mut c, quoted_file_ref_end);
    blank_spans(&mut c, unaddressed_end);
    c.into_iter().collect()
}

/// The mail body a member receives for a group mention.
pub fn group_mention_body(
    group_name: &str,
    group_id: &str,
    author_ref: &str,
    next_depth: u64,
    text: &str,
    bot_ref: &str,
) -> String {
    format!(
        "[Group '{group_name}' ({group_id}) mention from {author_ref} | handoff_depth={next_depth}]\n{text}\n\nReply back with: `tern-bot group post {group_id} --from {bot_ref} --handoff-depth {next_depth} --text \"...\"`\nOnly an @name of a group member in your final reply message hands work to that member, not one in interim progress; don't @ members you don't need, since any @name wakes them."
    )
}

// CJK runs the next word or full-width punctuation straight onto a name (`@Sage에게`, `@Sage，`).
fn is_glued_end(after: &[char]) -> bool {
    let Some(&c) = after.first() else { return false };
    let cjk = matches!(
        c as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x2FDF
            | 0x3005
            | 0x3007
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9D
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2EBEF
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x323AF
    );
    cjk || matches!(
        c,
        '\u{FF0C}'
            | '\u{3001}'
            | '\u{3002}'
            | '\u{FF1A}'
            | '\u{FF1B}'
            | '\u{FF01}'
            | '\u{FF1F}'
            | '\u{FF09}'
    )
}

fn is_name_end(after: &[char]) -> bool {
    let Some(&c) = after.first() else { return true };
    c.is_whitespace()
        || matches!(c, ',' | ':' | ';' | '!' | '?' | ')' | ']')
        || (c == '.' && after.get(1).is_none_or(|next| next.is_whitespace()))
}

fn is_mention_word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '@')
}

fn matches_at(rest: &[char], key: &str) -> bool {
    let mut key_chars = key.chars();
    for &c in rest {
        let Some(k) = key_chars.next() else { return true };
        if !c.eq_ignore_ascii_case(&k) {
            return false;
        }
    }
    key_chars.next().is_none()
}

pub fn extract_mentions(
    text: &str,
    members: &[BotGroupMemberSummary],
    author_kind: &str,
    author_ref: &str,
) -> Vec<BotGroupMemberSummary> {
    let masked: Vec<char> = mask_unaddressed(text).chars().collect();
    let mut matched = Vec::new();
    let mut seen = HashSet::new();
    let mut previous_end: Option<usize> = None;

    for i in 0..masked.len() {
        if masked[i] != '@' || (i > 0 && is_mention_word_char(masked[i - 1])) {
            continue;
        }
        // `/`, `=` and `#` glue an `@` into a link (`example.org/@Alice`, `?to=@x`) unless right
        // after a mention (`@Alice/@Bob`).
        if i > 0
            && matches!(masked[i - 1], '/' | '=' | '#')
            && previous_end.is_none_or(|end| i - 1 > end)
        {
            continue;
        }
        let rest = &masked[i + 1..];
        let mut longest_spelled = 0usize;
        let mut strong_len = 0usize;
        let mut strong: Vec<usize> = Vec::new();
        let mut glued_len = 0usize;
        let mut glued: Vec<usize> = Vec::new();

        for (idx, m) in members.iter().enumerate() {
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if full.eq_ignore_ascii_case(author_ref) {
                continue;
            }
            for key in [
                m.bot_slug.clone(),
                full,
                m.bot_name.replace(' ', "-"),
            ] {
                if !matches_at(rest, &key) {
                    continue;
                }
                let len = key.chars().count();
                longest_spelled = longest_spelled.max(len);
                let after = &rest[len..];
                if is_name_end(after) {
                    if len > strong_len {
                        strong_len = len;
                        strong.clear();
                    }
                    if len == strong_len && !strong.contains(&idx) {
                        strong.push(idx);
                    }
                } else if len >= longest_spelled && is_glued_end(after) {
                    if len > glued_len {
                        glued_len = len;
                        glued.clear();
                    }
                    if len == glued_len && !glued.contains(&idx) {
                        glued.push(idx);
                    }
                }
            }
        }

        let (chosen_len, chosen) = if glued_len > 0 && glued_len == longest_spelled {
            (glued_len, glued)
        } else {
            (strong_len, strong)
        };

        if author_kind == "owner" {
            let broadcast = ["everyone", "all"].into_iter().find_map(|word| {
                if !matches_at(rest, word) {
                    return None;
                }
                let len = word.chars().count();
                let after = &rest[len..];
                (is_name_end(after) || (len >= longest_spelled && is_glued_end(after)))
                    .then_some(len)
            });
            if let Some(word_len) = broadcast
                && chosen_len <= word_len
            {
                let mut all = Vec::new();
                let mut seen_all = HashSet::new();
                for m in members {
                    let full = format!("{}/{}", m.host_name, m.bot_slug);
                    if !full.eq_ignore_ascii_case(author_ref) && seen_all.insert(full) {
                        all.push(m.clone());
                    }
                }
                return all;
            }
        }

        previous_end = Some(if chosen.is_empty() {
            i + 1
                + masked[i + 1..]
                    .iter()
                    .take_while(|&&c| !c.is_whitespace() && c != '@')
                    .count()
        } else {
            i + 1 + chosen_len
        });
        for idx in chosen {
            let m = &members[idx];
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if seen.insert(full) {
                matched.push(m.clone());
            }
        }
    }
    matched
}

pub fn post_group_message(
    hub: &Arc<Hub>,
    group_id: &str,
    author_kind: &str,
    author_ref: &str,
    text: &str,
    handoff_depth: u32,
) -> Result<GroupPostResult, String> {
    post_group_message_with_mode(
        hub,
        group_id,
        author_kind,
        author_ref,
        text,
        handoff_depth,
        WakeMode::Auto,
    )
}

pub fn post_group_message_with_mode(
    hub: &Arc<Hub>,
    group_id: &str,
    author_kind: &str,
    author_ref: &str,
    text: &str,
    handoff_depth: u32,
    wake_mode: WakeMode,
) -> Result<GroupPostResult, String> {
    let grp = hub
        .engine
        .db
        .find_group_by_id_or_name(group_id)?
        .ok_or_else(|| format!("group_not_found: '{group_id}'"))?;

    let targets = extract_mentions(text, &grp.members, author_kind, author_ref);
    let mention_refs: Vec<String> = targets
        .iter()
        .map(|m| format!("{}/{}", m.host_name, m.bot_slug))
        .collect();

    let msg = hub.engine.db.append_group_message(
        &grp.id,
        author_kind,
        author_ref,
        text,
        &mention_refs,
        handoff_depth,
    )?;

    let mut delivered_to = Vec::new();
    let mut deliveries: HashMap<String, WakeDeliveryReceipt> = HashMap::new();
    let mut delivery_errors = Vec::new();
    let mut handoff_capped = false;
    let thread_key = format!("group:{}", grp.id);

    if author_kind == "bot" && handoff_depth >= MAX_GROUP_HANDOFFS {
        handoff_capped = !targets.is_empty();
    } else {
        let next_depth = if author_kind == "bot" {
            handoff_depth + 1
        } else {
            1
        };
        for target in &targets {
            let full_ref = format!("{}/{}", target.host_name, target.bot_slug);
            let payload = json!({
                "group_id": grp.id,
                "group_name": grp.name,
                "bot_slug": target.bot_slug,
                "author_kind": author_kind,
                "author_ref": author_ref,
                "text": text,
                "handoff_depth": next_depth,
                "seq": msg.seq,
                "wake_mode": wake_mode.as_str(),
            });
            match hub.route_rpc(&target.host_name, "groups.deliver_mention", payload) {
                Ok(resp) => {
                    hub.notify_mail_change();
                    let mail_summary: Option<MailMessageSummary> = resp
                        .get("mail")
                        .and_then(|m| serde_json::from_value(m.clone()).ok());
                    let mail_id = resp
                        .get("mail_id")
                        .or_else(|| resp.get("mail").and_then(|m| m.get("id")))
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let body = group_mention_body(
                        &grp.name,
                        &grp.id,
                        author_ref,
                        next_depth as u64,
                        text,
                        &full_ref,
                    );
                    let receipt = hub.deliver_bot_wake(WakeRequest {
                        host: target.host_name.clone(),
                        bot_slug: target.bot_slug.clone(),
                        target_chat_id: None,
                        thread_key: Some(thread_key.clone()),
                        title: Some(format!("Group: {}", grp.name)),
                        mail_id,
                        mail_summary,
                        msg_type: "group_mention".into(),
                        body,
                        policy: WakePolicy::AutoOpen,
                        wake_mode,
                        urgency: tern_bot_proto::MailUrgency::Normal,
                        ack_on_push: true,
                        hop_count: next_depth,
                        timeout: Duration::from_secs(5),
                    });
                    if let Some(cid) = receipt.chat_id.as_deref() {
                        let _ = hub.engine.db.set_group_member_chat_id(
                            &grp.id,
                            &target.host_name,
                            &target.bot_slug,
                            cid,
                        );
                    }
                    deliveries.insert(full_ref.clone(), receipt);
                    delivered_to.push(full_ref);
                }
                Err(err) => {
                    delivery_errors.push(format!("{full_ref}: {err}"));
                }
            }
        }
    }

    hub.broadcast_snapshot();
    Ok(GroupPostResult {
        message: msg,
        delivered_to,
        deliveries,
        delivery_errors,
        handoff_capped,
    })
}

pub fn handle_local_group_mention(hub: &Arc<Hub>, params: &Value) -> Result<Value, String> {
    let group_id = params
        .get("group_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let group_name = params
        .get("group_name")
        .and_then(Value::as_str)
        .unwrap_or(group_id);
    let bot_slug = params
        .get("bot_slug")
        .and_then(Value::as_str)
        .ok_or_else(|| "invalid_params: missing 'bot_slug'".to_string())?;
    let author_ref = params
        .get("author_ref")
        .and_then(Value::as_str)
        .unwrap_or("owner");
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let next_depth = params.get("handoff_depth").and_then(Value::as_u64).unwrap_or(1);
    let wake_mode = WakeMode::from_str_lossy(
        params.get("wake_mode").and_then(Value::as_str).unwrap_or("auto"),
    );

    let rec = hub
        .engine
        .db
        .get_bot_by_slug(bot_slug)?
        .ok_or_else(|| format!("bot_not_found: '{bot_slug}'"))?;
    let thread_key = format!("group:{group_id}");
    let body = group_mention_body(
        group_name,
        group_id,
        author_ref,
        next_depth,
        text,
        &format!("{}/{}", rec.host_name, rec.slug),
    );
    let mail = hub.engine.db.send_mail(NewMailInput {
        from_addr: format!("group:{group_id}"),
        from_chat_id: None,
        to_addr: format!("bot:{}/{}", hub.engine.local_host_name(), rec.slug),
        to_chat_id: None,
        run_id: None,
        dispatch_id: None,
        item_id: None,
        msg_type: "group_mention".into(),
        subject: format!("Group {group_name} mention"),
        body: body.clone(),
        payload_json: Some(params.to_string()),
        reply_to_id: None,
        thread_key: Some(thread_key.clone()),
        wake_state: Some("pending".into()),
        wake_mode: Some(wake_mode.as_str().into()),
        urgency: tern_bot_proto::MailUrgency::Normal,
    })?;
    let _ = write_mail_file(&hub.engine.paths.bot_home(&rec.slug), &mail);
    hub.notify_mail_change();

    let host = hub.engine.local_host_name();
    let receipt = hub.deliver_bot_wake(WakeRequest {
        host,
        bot_slug: rec.slug,
        target_chat_id: None,
        thread_key: Some(thread_key),
        title: Some(format!("Group: {group_name}")),
        mail_id: Some(mail.id.clone()),
        mail_summary: Some(mail.clone()),
        msg_type: "group_mention".into(),
        body,
        policy: WakePolicy::AutoOpen,
        wake_mode,
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
        hop_count: next_depth as u32,
        timeout: Duration::from_secs(5),
    });
    if let Some(cid) = receipt.chat_id.as_deref() {
        let _ = hub.engine.db.set_group_member_chat_id(
            group_id,
            &rec.host_name,
            bot_slug,
            cid,
        );
    }

    Ok(json!({ "ok": true, "mail_id": mail.id, "mail": mail, "delivery": receipt }))
}
