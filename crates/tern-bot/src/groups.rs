use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{BotGroupMemberSummary, BotGroupMessageSummary};

use crate::db::mail::NewMailInput;
use crate::hub::Hub;

pub const MAX_GROUP_HANDOFFS: u32 = 4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupPostResult {
    pub message: BotGroupMessageSummary,
    pub delivered_to: Vec<String>,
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

pub fn extract_mentions(
    text: &str,
    members: &[BotGroupMemberSummary],
    author_kind: &str,
    author_ref: &str,
) -> Vec<BotGroupMemberSummary> {
    let masked = mask_unaddressed(text);
    let tokens: Vec<String> = masked
        .split_whitespace()
        .filter_map(|w| w.strip_prefix('@'))
        .map(|s| {
            s.trim_matches(|c: char| matches!(c, ',' | '.' | ':' | ';' | '!' | '?' | ')' | ']'))
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect();

    let mut matched = Vec::new();
    let mut seen = HashSet::new();

    if author_kind == "owner" && tokens.iter().any(|t| t == "all" || t == "everyone") {
        for m in members {
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if !full.eq_ignore_ascii_case(author_ref) && seen.insert(full) {
                matched.push(m.clone());
            }
        }
        return matched;
    }

    for tok in tokens {
        for m in members {
            let full = format!("{}/{}", m.host_name, m.bot_slug);
            if full.eq_ignore_ascii_case(author_ref) {
                continue;
            }
            let slug_match = m.bot_slug.eq_ignore_ascii_case(&tok);
            let full_match = full.eq_ignore_ascii_case(&tok);
            let name_match = m.bot_name.to_ascii_lowercase().replace(' ', "-") == tok;
            if (slug_match || full_match || name_match) && seen.insert(full) {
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
    let mut delivery_errors = Vec::new();
    let mut handoff_capped = false;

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
            });
            match hub.route_rpc(&target.host_name, "groups.deliver_mention", payload) {
                Ok(_) => delivered_to.push(full_ref),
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
        delivery_errors,
        handoff_capped,
    })
}

pub fn handle_local_group_mention(hub: &Hub, params: &Value) -> Result<Value, String> {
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

    let rec = hub
        .engine
        .db
        .get_bot_by_slug(bot_slug)?
        .ok_or_else(|| format!("bot_not_found: '{bot_slug}'"))?;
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
        to_addr: format!("bot:{}/{}", hub.engine.local_host_name(), rec.slug),
        to_chat_id: rec.home_chat_id.clone(),
        run_id: None,
        dispatch_id: None,
        item_id: None,
        msg_type: "group_mention".into(),
        subject: format!("Group {group_name} mention"),
        body: body.clone(),
        payload_json: Some(params.to_string()),
        reply_to_id: None,
    })?;

    if hub.has_bridge_subscriber()
        && let Some(cid) = &rec.home_chat_id
        && let Ok(Some(chat)) = hub.engine.db.get_chat(cid)
        && let Some(pid) = chat.tern_pane_id
    {
        hub.push_bot_turn(&rec.slug, cid, pid, &body, Duration::from_secs(5));
    }

    Ok(json!({ "ok": true, "mail_id": mail.id }))
}
