use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{BotAgent, BotChatSummary, MailMessageSummary, UiCommandOp};

use crate::adapters::{AgentLaunchSpec, LaunchOverrides, build_headless_launch_spec};
use crate::db::Db;
use crate::engine::LocalEngine;
use crate::paths::{Paths, atomic_write_text, now_unix_ms};
use crate::preamble::materialize_preamble;

pub const MAX_WAKE_ATTEMPTS: u32 = 5;
pub const MAX_HEADLESS_CONCURRENT_PER_BOT: u32 = 3;
pub const DEFAULT_HEADLESS_TIMEOUT_SECS: u64 = 900;
const _: () = assert!(
    DEFAULT_HEADLESS_TIMEOUT_SECS >= 600,
    "DEFAULT_HEADLESS_TIMEOUT_SECS must stay >= 600s to avoid premature timeouts on heavy turns"
);
pub const STALE_IN_FLIGHT_MS: i64 = 10 * 60 * 1000;
pub const LEASE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);

const _: () = assert!(
    (LEASE_HEARTBEAT_INTERVAL.as_millis() as i64) * 3 <= STALE_IN_FLIGHT_MS,
    "LEASE_HEARTBEAT_INTERVAL must heartbeat at least 3x before STALE_IN_FLIGHT_MS"
);
pub const INLINE_SINGLE_MAX_BYTES: usize = 300;
pub const INLINE_COALESCED_MAX_BYTES: usize = 600;
pub const MAX_POINTER_BYTES: usize = 220;
const MAX_MAIL_FILES: usize = 200;
const MAX_MAIL_FILE_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_HEADLESS_LOG_FILES: usize = 50;
const MAX_HEADLESS_LOG_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_HEADLESS_LOG_BYTES: u64 = 512 * 1024;
const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
const STALE_CRASH_ERROR: &str = "Tiến trình headless đã thoát bất thường";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadlessLockInfo {
    pub pid: u32,
    #[serde(default)]
    pub child_pid: Option<u32>,
    #[serde(default)]
    pub tern_pane_id: Option<u64>,
    #[serde(default)]
    pub tern_session_name: Option<String>,
    pub started_at: i64,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub thread_key: String,
}

static ATTACH_INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub struct HeadlessExecOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Debug, Default)]
pub struct HeadlessLoopSummary {
    pub turns: u32,
    pub delivered_mail_ids: Vec<String>,
    pub provider_session_id: Option<String>,
    pub stopped_reason: String,
}

pub type HeadlessExecFn =
    Arc<dyn Fn(&AgentLaunchSpec, Duration) -> Result<HeadlessExecOutput, String> + Send + Sync>;

pub type HeadlessSpawnerFn =
    Arc<dyn Fn(&str, &str, &str) -> Result<u32, String> + Send + Sync>;

pub fn sanitize_thread_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len().min(96));
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        if out.len() >= 96 {
            break;
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_whitespace() {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        } else if lower.is_ascii_alphanumeric()
            || matches!(lower, ':' | '/' | '-' | '_' | '.')
        {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed_out = out.trim_matches('-').to_string();
    (!trimmed_out.is_empty()).then_some(trimmed_out)
}

pub fn derive_thread_key(
    explicit: Option<&str>,
    item_id: Option<i64>,
    msg_type: &str,
    from_addr: &str,
    parent_thread: Option<&str>,
    reply_to_id: Option<&str>,
) -> String {
    if let Some(tk) = explicit.and_then(sanitize_thread_key) {
        return tk;
    }
    if let Some(id) = item_id {
        return format!("item:{id}");
    }
    if msg_type == "group_mention"
        && let Some(gid) = from_addr.strip_prefix("group:")
        && let Some(clean) = sanitize_thread_key(gid)
    {
        return format!("group:{clean}");
    }
    if let Some(pt) = parent_thread.and_then(sanitize_thread_key) {
        return pt;
    }
    if let Some(rid) = reply_to_id.and_then(sanitize_thread_key) {
        return format!("reply:{rid}");
    }
    if let Some(peer) = from_addr.strip_prefix("bot:")
        && let Some(clean) = sanitize_thread_key(peer)
    {
        return format!("dm:{clean}");
    }
    "home".to_string()
}

/// Decision B (`strict-thread`): item, group, and explicit custom threads ALWAYS get their own
/// dedicated `bot_chats` record even when `home` is open and idle.
pub fn is_strict_isolated_thread(thread_key: &str) -> bool {
    thread_key.starts_with("item:")
        || thread_key.starts_with("group:")
        || thread_key.starts_with("thread:")
}

pub fn thread_chat_title(thread_key: &str, subject: Option<&str>) -> String {
    if let Some(item_id) = thread_key.strip_prefix("item:") {
        return format!("Item #{item_id}");
    }
    if let Some(gid) = thread_key.strip_prefix("group:") {
        if let Some(s) = subject
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return truncate_chars(s, 48);
        }
        return format!("Group {gid}");
    }
    if let Some(peer) = thread_key.strip_prefix("dm:") {
        return format!("DM: {peer}");
    }
    if thread_key == "home" {
        return "Home Chat".to_string();
    }
    if let Some(s) = subject.map(str::trim).filter(|s| !s.is_empty()) {
        return truncate_chars(s, 48);
    }
    format!("Thread: {}", truncate_chars(thread_key, 40))
}

fn sanitize_ascii_single_line(s: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_bytes));
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_whitespace() || ch == '\r' || ch == '\n' {
            if !prev_space && !out.is_empty() {
                if out.len() + 1 > max_bytes {
                    break;
                }
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        let mapped = match ch {
            '\'' | '"' | '`' => '\'',
            '—' | '–' => '-',
            c if c.is_ascii() && !c.is_ascii_control() => c,
            _ => continue,
        };
        if out.len() + 1 > max_bytes {
            break;
        }
        out.push(mapped);
        prev_space = false;
    }
    out.trim().to_string()
}

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

fn is_safe_inline_single_line(s: &str) -> bool {
    !s.contains('\n') && !s.contains('\r') && s.len() <= INLINE_SINGLE_MAX_BYTES
}

fn mail_reply_hint(mail: &MailMessageSummary, bot_ref: &str) -> String {
    let from_lower = mail.from_addr.trim().to_ascii_lowercase();
    if mail.msg_type == "group_mention"
        && let Some(gid) = mail.from_addr.strip_prefix("group:")
    {
        return format!("tern-bot group post {gid} --from {bot_ref} --text-file -");
    }
    if from_lower.starts_with("auto:")
        || from_lower == "owner"
        || from_lower.starts_with("owner:")
    {
        return String::new();
    }
    if let Some(iid) = mail.from_addr.strip_prefix("item:") {
        return format!("tern-bot item comment {iid} --text '...'");
    }
    format!("tern-bot mail reply {} --nudge --body-file -", mail.id)
}

pub(crate) fn chat_match_thread_key(chat: &BotChatSummary) -> Option<&str> {
    if chat.kind == "home" {
        Some("home")
    } else {
        chat.thread_key.as_deref()
    }
}

fn fit_ascii_bytes(s: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_bytes));
    for ch in s.chars() {
        if !ch.is_ascii() || ch.is_ascii_control() {
            continue;
        }
        if out.len() + 1 > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn wake_prefix_tag(urgency: tern_bot_proto::MailUrgency) -> &'static str {
    match urgency {
        tern_bot_proto::MailUrgency::Interrupt => "INTERRUPT Mail",
        tern_bot_proto::MailUrgency::Immediate => "URGENT Mail",
        tern_bot_proto::MailUrgency::Normal | tern_bot_proto::MailUrgency::Passive => "Mail",
    }
}

fn fit_pointer_line(
    mail_id: &str,
    from_addr: &str,
    thread: &str,
    subj: &str,
    reply: &str,
    urgency: tern_bot_proto::MailUrgency,
) -> String {
    let tag = wake_prefix_tag(urgency);
    let ack_cue = if urgency.wakes_when_working() && !reply.is_empty() {
        " (--no-wake if ack only)"
    } else {
        ""
    };
    let reply_part = if reply.is_empty() {
        String::new()
    } else {
        format!(" Reply: {reply}")
    };
    let full_suffix_cue = format!(
        "Read runtime/mail/{mail_id}.md (or: tern-bot mail read {mail_id}).{reply_part}{ack_cue}"
    );
    let full_suffix = format!(
        "Read runtime/mail/{mail_id}.md (or: tern-bot mail read {mail_id}).{reply_part}"
    );
    let short_suffix = format!("Read runtime/mail/{mail_id}.md.{reply_part}");

    // Tier 1: full line with subject and optional ack cue.
    if !subj.is_empty() {
        let t1c = format!(
            "[{tag} {mail_id} from {from_addr} | thread={thread} | s='{subj}'] {full_suffix_cue}"
        );
        if t1c.len() <= MAX_POINTER_BYTES {
            return t1c;
        }
        let t1 = format!(
            "[{tag} {mail_id} from {from_addr} | thread={thread} | s='{subj}'] {full_suffix}"
        );
        if t1.len() <= MAX_POINTER_BYTES {
            return t1;
        }
    }
    // Tier 2: drop subject.
    let t2c = format!("[{tag} {mail_id} from {from_addr} | thread={thread}] {full_suffix_cue}");
    if t2c.len() <= MAX_POINTER_BYTES {
        return t2c;
    }
    let t2 = format!("[{tag} {mail_id} from {from_addr} | thread={thread}] {full_suffix}");
    if t2.len() <= MAX_POINTER_BYTES {
        return t2;
    }
    // Tier 3: drop redundant "(or: tern-bot mail read <id>)".
    let t3 = format!("[{tag} {mail_id} from {from_addr} | thread={thread}] {short_suffix}");
    if t3.len() <= MAX_POINTER_BYTES {
        return t3;
    }
    // Tier 4: shorten thread then from in header while keeping full mail ID, file path, and reply cmd.
    let from_ascii = fit_ascii_bytes(from_addr, from_addr.len());
    let thread_ascii = fit_ascii_bytes(thread, thread.len());
    let fixed_len = format!("[{tag} {mail_id} from  | thread=] {short_suffix}").len();
    if fixed_len <= MAX_POINTER_BYTES {
        let budget = MAX_POINTER_BYTES - fixed_len;
        let (f_keep, th_keep) = if from_ascii.len() <= budget {
            (from_ascii.len(), budget - from_ascii.len())
        } else {
            (budget, 0)
        };
        let f_cut = fit_ascii_bytes(&from_ascii, f_keep);
        let th_cut = fit_ascii_bytes(&thread_ascii, th_keep);
        let t4 = format!("[{tag} {mail_id} from {f_cut} | thread={th_cut}] {short_suffix}");
        if t4.len() <= MAX_POINTER_BYTES {
            return t4;
        }
    }
    let min_fixed_len = format!("[{tag} {mail_id} from ] {short_suffix}").len();
    if min_fixed_len <= MAX_POINTER_BYTES {
        let f_cut = fit_ascii_bytes(&from_ascii, MAX_POINTER_BYTES - min_fixed_len);
        let t4b = format!("[{tag} {mail_id} from {f_cut}] {short_suffix}");
        if t4b.len() <= MAX_POINTER_BYTES {
            return t4b;
        }
    }
    let mut cut = t3;
    while cut.len() > MAX_POINTER_BYTES {
        cut.pop();
    }
    cut
}

/// Formats 1 or more wakes for injection into a pane or headless CLI prompt.
/// - Short single-line body (<= 300 B) is inlined with envelope metadata (0 extra tool call).
/// - Multi-line or > 300 B body emits a single-line ASCII-safe pointer <= 220 B referencing
///   `runtime/mail/<id>.md` and `tern-bot mail read <id>`.
pub fn format_wake_envelope(mails: &[MailMessageSummary], bot_ref: &str) -> String {
    if mails.is_empty() {
        return String::new();
    }
    if mails.len() == 1 {
        let m = &mails[0];
        let urgency = m.parsed_urgency();
        let tag = wake_prefix_tag(urgency);
        let thread = m.thread_key.as_deref().unwrap_or("home");
        let subj = sanitize_ascii_single_line(&m.subject, 28);
        let reply = mail_reply_hint(m, bot_ref);
        if is_safe_inline_single_line(&m.body) {
            let subj_part = if subj.is_empty() {
                String::new()
            } else {
                format!(" | s='{subj}'")
            };
            let reply_part = if reply.is_empty() {
                String::new()
            } else if urgency.wakes_when_working() {
                format!(" (Reply: {reply}; --no-wake if ack only)")
            } else {
                format!(" (Reply: {reply})")
            };
            return format!(
                "[{tag} {} from {} | thread={thread}{subj_part}] {}{reply_part}",
                m.id, m.from_addr, m.body
            );
        }
        return fit_pointer_line(&m.id, &m.from_addr, thread, &subj, &reply, urgency);
    }

    let max_urgency = if mails
        .iter()
        .any(|m| m.parsed_urgency() == tern_bot_proto::MailUrgency::Interrupt)
    {
        tern_bot_proto::MailUrgency::Interrupt
    } else if mails
        .iter()
        .any(|m| m.parsed_urgency() == tern_bot_proto::MailUrgency::Immediate)
    {
        tern_bot_proto::MailUrgency::Immediate
    } else {
        tern_bot_proto::MailUrgency::Normal
    };
    let coal_tag = match max_urgency {
        tern_bot_proto::MailUrgency::Interrupt => "INTERRUPT Coalesced",
        tern_bot_proto::MailUrgency::Immediate => "URGENT Coalesced",
        _ => "Coalesced",
    };

    let all_single = mails
        .iter()
        .all(|m| !m.body.contains('\n') && !m.body.contains('\r'));
    let total_bytes: usize = mails.iter().map(|m| m.body.len()).sum();
    let thread = mails[0].thread_key.as_deref().unwrap_or("home");
    if all_single && total_bytes <= INLINE_COALESCED_MAX_BYTES {
        let parts: Vec<String> = mails
            .iter()
            .enumerate()
            .map(|(i, m)| {
                format!(
                    "[{}/{} {} from {}] {}",
                    i + 1,
                    mails.len(),
                    m.id,
                    m.from_addr,
                    m.body
                )
            })
            .collect();
        let reply = mail_reply_hint(&mails[mails.len() - 1], bot_ref);
        let reply_part = if reply.is_empty() {
            String::new()
        } else if max_urgency.wakes_when_working() {
            format!(" (Reply: {reply}; --no-wake if ack only)")
        } else {
            format!(" (Reply: {reply})")
        };
        return format!(
            "[{coal_tag} {} mails | thread={thread}] {}{reply_part}",
            mails.len(),
            parts.join(" | ")
        );
    }

    let id_preview = mails
        .iter()
        .take(3)
        .map(|m| m.id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let suffix_more = if mails.len() > 3 { ",.." } else { "" };
    let first_id = &mails[0].id;
    let line = format!(
        "[{coal_tag} {} mails | thread={thread} | ids={id_preview}{suffix_more}] Read runtime/mail/{first_id}.md (or: tern-bot mail read {first_id})",
        mails.len()
    );
    if line.len() <= MAX_POINTER_BYTES {
        line
    } else {
        let mut cut = line;
        while cut.len() > MAX_POINTER_BYTES {
            cut.pop();
        }
        cut
    }
}

/// Formats urgent (`immediate` / `interrupt`) wakes for mid-turn injection without passive notes.
pub fn format_immediate_wake_envelope(mails: &[MailMessageSummary], bot_ref: &str) -> String {
    format_wake_envelope(mails, bot_ref)
}

/// Appends a compact single-line ASCII-safe digest of unacked passive FYI notes
/// so `--no-wake` notes reach the bot on its next turn with zero extra LLM spawns.
pub fn append_passive_fyi_digest(base_prompt: &str, passive: &[MailMessageSummary]) -> String {
    if passive.is_empty() {
        return base_prompt.to_string();
    }
    const MAX_SUFFIX_BYTES: usize = 320;
    let shown = passive.len().min(5);
    let mut items = Vec::with_capacity(shown);
    for m in passive.iter().take(shown) {
        let from_ascii = fit_ascii_bytes(&m.from_addr, 36);
        items.push(format!("{} from {from_ascii} (runtime/mail/{}.md)", m.id, m.id));
    }
    let more = if passive.len() > shown {
        format!("; +{} more", passive.len() - shown)
    } else {
        String::new()
    };
    let mut suffix = format!(" [Passive FYI ({}): {}{more}]", passive.len(), items.join("; "));
    if suffix.len() > MAX_SUFFIX_BYTES {
        let short_items: Vec<String> = passive
            .iter()
            .take(shown)
            .map(|m| format!("{} (runtime/mail/{}.md)", m.id, m.id))
            .collect();
        suffix = format!(" [Passive FYI ({}): {}{more}]", passive.len(), short_items.join("; "));
    }
    if suffix.len() > MAX_SUFFIX_BYTES {
        suffix.truncate(MAX_SUFFIX_BYTES.saturating_sub(1));
        suffix.push(']');
    }
    format!("{base_prompt}{suffix}")
}

pub fn mail_file_path(bot_home: &Path, mail_id: &str) -> PathBuf {
    let safe_id: String = mail_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect();
    bot_home.join("runtime").join("mail").join(format!("{safe_id}.md"))
}

pub fn write_mail_file(bot_home: &Path, mail: &MailMessageSummary) -> Result<PathBuf, String> {
    let dir = bot_home.join("runtime").join("mail");
    fs::create_dir_all(&dir).map_err(|e| format!("create runtime/mail dir failed: {e}"))?;
    let path = mail_file_path(bot_home, &mail.id);

    let mut content = String::with_capacity(mail.body.len() + 256);
    content.push_str("---\n");
    content.push_str(&format!("id: {}\n", mail.id));
    content.push_str(&format!("from: {}\n", mail.from_addr));
    if let Some(fcid) = &mail.from_chat_id {
        content.push_str(&format!("from_chat_id: {fcid}\n"));
    }
    content.push_str(&format!("to: {}\n", mail.to_addr));
    if let Some(tcid) = &mail.to_chat_id {
        content.push_str(&format!("to_chat_id: {tcid}\n"));
    }
    content.push_str(&format!("msg_type: {}\n", mail.msg_type));
    if let Some(tk) = &mail.thread_key {
        content.push_str(&format!("thread: {tk}\n"));
    }
    if !mail.subject.is_empty() {
        content.push_str(&format!(
            "subject: {}\n",
            mail.subject.replace(['\r', '\n'], " ")
        ));
    }
    if let Some(item_id) = mail.item_id {
        content.push_str(&format!("item_id: {item_id}\n"));
    }
    if let Some(rid) = &mail.reply_to_id {
        content.push_str(&format!("reply_to_id: {rid}\n"));
    }
    content.push_str(&format!("created_at: {}\n", mail.created_at));
    content.push_str("---\n\n");
    content.push_str(&mail.body);

    atomic_write_text(&path, &content, false)
        .map_err(|e| format!("write mail file failed: {e}"))?;
    prune_mail_dir(&dir);
    Ok(path)
}

fn prune_mail_dir(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("md") {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, p))
        })
        .collect();
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(MAX_MAIL_FILE_AGE_SECS));
    if let Some(cut) = cutoff {
        files.retain(|(mtime, p)| {
            if *mtime < cut {
                let _ = fs::remove_file(p);
                false
            } else {
                true
            }
        });
    }
    if files.len() > MAX_MAIL_FILES {
        files.sort_by_key(|(mtime, _)| *mtime);
        let drop_n = files.len() - MAX_MAIL_FILES;
        for (_, p) in files.into_iter().take(drop_n) {
            let _ = fs::remove_file(p);
        }
    }
}

fn find_session_id_in_value(val: &Value) -> Option<String> {
    if let Some(obj) = val.as_object() {
        for key in [
            "conversation_id",
            "session_id",
            "thread_id",
            "sessionId",
            "conversationId",
        ] {
            if let Some(s) = obj
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.len() >= 8)
            {
                return Some(s.to_string());
            }
        }
        for nested in ["result", "session", "thread", "data"] {
            if let Some(child) = obj.get(nested)
                && let Some(found) = find_session_id_in_value(child)
            {
                return Some(found);
            }
        }
    }
    None
}

pub fn extract_provider_session_id(_agent: &BotAgent, stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(sid) = find_session_id_in_value(&val)
    {
        return Some(sid);
    }
    let mut found = None;
    for line in trimmed.lines() {
        let l = line.trim();
        if !l.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(l)
            && let Some(sid) = find_session_id_in_value(&val)
        {
            found = Some(sid);
        }
    }
    found
}

fn find_text_in_value(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(obj) = val.as_object() {
        for key in ["response", "result", "text", "message", "content", "output"] {
            if let Some(child) = obj.get(key)
                && let Some(t) = find_text_in_value(child)
            {
                return Some(t);
            }
        }
        if let Some(item) = obj.get("item")
            && let Some(t) = find_text_in_value(item)
        {
            return Some(t);
        }
    }
    if let Some(arr) = val.as_array() {
        for el in arr.iter().rev() {
            if let Some(t) = find_text_in_value(el) {
                return Some(t);
            }
        }
    }
    None
}

pub fn extract_assistant_preview(_agent: &BotAgent, stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(t) = find_text_in_value(&val)
    {
        return Some(truncate_chars(&t.replace(['\r', '\n'], " "), 240));
    }
    let mut last_text = None;
    for line in trimmed.lines() {
        let l = line.trim();
        if !l.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(l)
            && let Some(t) = find_text_in_value(&val)
        {
            last_text = Some(t);
        }
    }
    last_text
        .map(|t| truncate_chars(&t.replace(['\r', '\n'], " "), 240))
        .or_else(|| Some(truncate_chars(&trimmed.replace(['\r', '\n'], " "), 240)))
}

pub fn is_session_not_found_error(stderr: &str, stdout: &str) -> bool {
    let hay = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    (hay.contains("session") || hay.contains("conversation") || hay.contains("thread"))
        && (hay.contains("not found")
            || hay.contains("does not exist")
            || hay.contains("unknown session")
            || hay.contains("no saved session")
            || hay.contains("invalid session"))
}

pub fn headless_timeout() -> Duration {
    let secs = std::env::var("TERN_BOT_HEADLESS_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_HEADLESS_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

pub fn headless_disabled() -> bool {
    std::env::var("TERN_BOT_DISABLE_HEADLESS")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Resolves the `tern-bot` executable path; refuses to return a `cargo test` harness binary
/// unless `TERN_BOT_BIN` is explicitly configured.
pub fn resolve_tern_bot_exe() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("TERN_BOT_BIN") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let stem = exe.file_stem()?.to_string_lossy().to_ascii_lowercase();
    (stem == "tern-bot").then_some(exe)
}

pub fn spawn_detached_headless_turn(
    paths: &Paths,
    slug: &str,
    chat_id: &str,
    thread_key: &str,
) -> Result<u32, String> {
    if headless_disabled() {
        return Err("headless_disabled: TERN_BOT_DISABLE_HEADLESS is set".into());
    }
    let exe = resolve_tern_bot_exe().ok_or_else(|| {
        "headless_bin_unavailable: current executable is not tern-bot (set TERN_BOT_BIN)".to_string()
    })?;
    let mut cmd = Command::new(exe);
    cmd.arg("--data-dir")
        .arg(&paths.root)
        .arg("headless-turn")
        .arg("--slug")
        .arg(slug)
        .arg("--chat")
        .arg(chat_id)
        .arg("--thread")
        .arg(thread_key)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn headless-turn failed: {e}"))?;
    let pid = child.id();
    // Reap detached child on a background thread to prevent Linux `<defunct>` zombies.
    std::thread::Builder::new()
        .name("tern-bot-hl-reap".into())
        .spawn(move || {
            let mut c = child;
            let _ = c.wait();
        })
        .ok();
    Ok(pid)
}

pub fn headless_dir(bot_home: &Path) -> PathBuf {
    bot_home.join("runtime").join("headless")
}

pub fn headless_lock_path(bot_home: &Path, chat_id: &str) -> PathBuf {
    headless_dir(bot_home).join(format!("{chat_id}.lock"))
}

pub fn headless_log_path(bot_home: &Path, chat_id: &str) -> PathBuf {
    headless_dir(bot_home).join(format!("{chat_id}.log"))
}

pub fn headless_handoff_path(bot_home: &Path, chat_id: &str) -> PathBuf {
    headless_dir(bot_home).join(format!("{chat_id}.handoff"))
}

pub fn write_handoff_marker(bot_home: &Path, chat_id: &str) -> Result<PathBuf, String> {
    let dir = headless_dir(bot_home);
    fs::create_dir_all(&dir).map_err(|e| format!("create runtime/headless dir failed: {e}"))?;
    let path = headless_handoff_path(bot_home, chat_id);
    atomic_write_text(&path, &format!("{}\n", now_unix_ms()), false)
        .map_err(|e| format!("write handoff marker failed: {e}"))?;
    Ok(path)
}

pub fn has_handoff_marker(bot_home: &Path, chat_id: &str) -> bool {
    headless_handoff_path(bot_home, chat_id).is_file()
}

pub fn clear_handoff_marker(bot_home: &Path, chat_id: &str) {
    let _ = fs::remove_file(headless_handoff_path(bot_home, chat_id));
}

pub fn read_lock_info(bot_home: &Path, chat_id: &str) -> Option<HeadlessLockInfo> {
    let raw = fs::read_to_string(headless_lock_path(bot_home, chat_id)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(info) = serde_json::from_str::<HeadlessLockInfo>(trimmed) {
        return Some(info);
    }
    // Backward compatibility with legacy `<pid>:<started_ms>` lockfiles.
    let (pid_s, ts_s) = trimmed.split_once(':')?;
    let pid = pid_s.trim().parse::<u32>().ok()?;
    let started_at = ts_s.trim().parse::<i64>().unwrap_or(0);
    Some(HeadlessLockInfo {
        pid,
        child_pid: None,
        tern_pane_id: None,
        tern_session_name: None,
        started_at,
        agent: String::new(),
        thread_key: String::new(),
    })
}

pub fn list_active_headless_chat_ids(paths: &Paths, slugs: &[String]) -> Vec<String> {
    let mut active = Vec::new();
    for slug in slugs {
        let bot_home = paths.bot_home(slug);
        let dir = headless_dir(&bot_home);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("lock") {
                continue;
            }
            let Some(chat_id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Some(lock) = read_lock_info(&bot_home, chat_id)
                && is_pid_alive(lock.pid)
            {
                active.push(chat_id.to_string());
            }
        }
    }
    active
}

pub(crate) fn write_lock_info(path: &Path, info: &HeadlessLockInfo) -> Result<(), String> {
    let encoded = serde_json::to_string(info).map_err(|e| format!("encode lock info: {e}"))?;
    atomic_write_text(path, &format!("{encoded}\n"), false)
        .map_err(|e| format!("write lock info failed: {e}"))
}

#[cfg(windows)]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: u32 = 5;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit_handle: i32, process_id: u32) -> *mut core::ffi::c_void;
        fn GetExitCodeProcess(process: *mut core::ffi::c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE
    }
}

#[cfg(target_os = "linux")]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(close_idx) = stat.rfind(')') else {
        return true;
    };
    let state = stat[close_idx + 1..]
        .trim_start()
        .chars()
        .next()
        .unwrap_or('R');
    state != 'Z' && state != 'X'
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn terminate_pid(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn notify_local_daemon(paths: &Paths) {
    if cfg!(test) || std::env::var_os("TERN_BOT_SKIP_DAEMON_NOTIFY").is_some() {
        return;
    }
    let _ = crate::daemon::call_daemon_rpc_with_timeout(
        paths,
        "hub.notify_headless_change",
        json!({}),
        Duration::from_millis(300),
    );
}

fn prune_headless_logs(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("log") {
                return None;
            }
            let stem = p.file_stem()?.to_str()?;
            if dir.join(format!("{stem}.lock")).exists() {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, p))
        })
        .collect();
    let cutoff = SystemTime::now().checked_sub(Duration::from_secs(MAX_HEADLESS_LOG_AGE_SECS));
    if let Some(cut) = cutoff {
        files.retain(|(mtime, p)| {
            if *mtime < cut {
                let _ = fs::remove_file(p);
                false
            } else {
                true
            }
        });
    }
    if files.len() > MAX_HEADLESS_LOG_FILES {
        files.sort_by_key(|(mtime, _)| *mtime);
        let drop_n = files.len() - MAX_HEADLESS_LOG_FILES;
        for (_, p) in files.into_iter().take(drop_n) {
            let _ = fs::remove_file(p);
        }
    }
}

fn append_log_line(log_file: &Arc<Mutex<fs::File>>, line: &str) {
    if let Ok(mut f) = log_file.lock() {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

fn prepare_log_file_for_turn(
    bot_home: &Path,
    chat_id: &str,
    turn_num: u32,
    agent: &str,
    thread_key: &str,
    prompt: &str,
) -> Option<Arc<Mutex<fs::File>>> {
    let dir = headless_dir(bot_home);
    let _ = fs::create_dir_all(&dir);
    prune_headless_logs(&dir);
    let log_path = headless_log_path(bot_home, chat_id);
    let truncate = fs::metadata(&log_path)
        .map(|m| m.len() > MAX_HEADLESS_LOG_BYTES)
        .unwrap_or(false);
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    let mut f = opts.open(&log_path).ok()?;
    let now_tag = Local::now().format("%H:%M:%S");
    let _ = writeln!(
        f,
        "\n=== Turn #{turn_num} · {agent} · {thread_key} · {now_tag} ==="
    );
    let preview = truncate_chars(&prompt.replace(['\r', '\n'], " "), 180);
    if !preview.is_empty() {
        let _ = writeln!(f, "→ {preview}");
    }
    let _ = f.flush();
    Some(Arc::new(Mutex::new(f)))
}

fn format_headless_stream_line(_agent: &BotAgent, raw_line: &str) -> Option<String> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with('{') {
        return Some(truncate_chars(trimmed, 400));
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return Some(truncate_chars(trimmed, 400));
    };
    let ev_type = val
        .get("type")
        .or_else(|| val.get("event"))
        .and_then(Value::as_str)
        .unwrap_or("");
    // Surface tool invocations cleanly across JSONL agent streams.
    if let Some(tool_name) = val
        .get("tool")
        .or_else(|| val.get("tool_name"))
        .or_else(|| val.get("name"))
        .and_then(Value::as_str)
        .filter(|_| ev_type.contains("tool") || val.get("tool").is_some() || val.get("tool_name").is_some())
    {
        return Some(format!("[tool] {tool_name}"));
    }
    if let Some(item) = val.get("item").and_then(Value::as_object) {
        let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
        if itype == "command_execution"
            && let Some(cmd) = item.get("command").and_then(Value::as_str)
        {
            return Some(format!("[cmd] {}", truncate_chars(cmd, 240)));
        }
        if let Some(t) = find_text_in_value(&Value::Object(item.clone())) {
            return Some(truncate_chars(&t.replace(['\r', '\n'], " "), 400));
        }
    }
    if let Some(text) = find_text_in_value(&val) {
        return Some(truncate_chars(&text.replace(['\r', '\n'], " "), 400));
    }
    if let Some(sid) = find_session_id_in_value(&val) {
        return Some(format!("[session] {sid}"));
    }
    if matches!(
        ev_type,
        "thread.started" | "turn.started" | "turn.completed" | "session" | "done" | "error"
    ) {
        return Some(format!("[{ev_type}]"));
    }
    None
}

pub(crate) struct ChatLockGuard {
    path: PathBuf,
}

impl Drop for ChatLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct HeadlessStreamContext {
    log_file: Arc<Mutex<fs::File>>,
    lock_path: PathBuf,
    lock_info: Arc<Mutex<HeadlessLockInfo>>,
    agent: BotAgent,
    on_session_id: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

pub(crate) fn acquire_chat_lock(
    bot_home: &Path,
    chat_id: &str,
    info: &HeadlessLockInfo,
    stale_after: Duration,
) -> Result<Option<(ChatLockGuard, PathBuf)>, String> {
    let dir = headless_dir(bot_home);
    fs::create_dir_all(&dir).map_err(|e| format!("create runtime/headless dir failed: {e}"))?;
    let lock_path = headless_lock_path(bot_home, chat_id);
    for attempt in 0..2 {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                let encoded = serde_json::to_string(info)
                    .map_err(|e| format!("encode lock info: {e}"))?;
                let _ = writeln!(f, "{encoded}");
                return Ok(Some((ChatLockGuard { path: lock_path.clone() }, lock_path)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if attempt == 0 {
                    let dead_pid = read_lock_info(bot_home, chat_id)
                        .is_some_and(|existing| !is_pid_alive(existing.pid));
                    let expired = fs::metadata(&lock_path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|mt| mt.elapsed().ok())
                        .is_some_and(|el| el > stale_after);
                    if dead_pid || expired {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                }
                return Ok(None);
            }
            Err(e) => return Err(format!("acquire headless lock failed: {e}")),
        }
    }
    Ok(None)
}

fn push_capped(buf: &mut String, chunk: &str) {
    if buf.len() >= MAX_CAPTURE_BYTES {
        return;
    }
    let remain = MAX_CAPTURE_BYTES - buf.len();
    if chunk.len() <= remain {
        buf.push_str(chunk);
    } else {
        let mut end = remain;
        while end > 0 && !chunk.is_char_boundary(end) {
            end -= 1;
        }
        buf.push_str(&chunk[..end]);
    }
}

fn exec_agent_with_timeout(
    spec: &AgentLaunchSpec,
    timeout: Duration,
    stream_ctx: Option<&HeadlessStreamContext>,
    on_heartbeat: Option<&dyn Fn()>,
) -> Result<HeadlessExecOutput, String> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn headless agent '{}' failed: {e}", spec.program))?;
    if let Some(ctx) = stream_ctx
        && let Ok(mut li) = ctx.lock_info.lock()
    {
        li.child_pid = Some(child.id());
        let _ = write_lock_info(&ctx.lock_path, &li);
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_log = stream_ctx.map(|c| Arc::clone(&c.log_file));
    let out_agent = stream_ctx.map(|c| c.agent.clone());
    let out_sid_cb = stream_ctx.and_then(|c| c.on_session_id.clone());
    let out_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        let mut sid_emitted = false;
        let mut last_log_line: Option<String> = None;
        if let Some(pipe) = stdout_pipe {
            let mut reader = BufReader::new(pipe);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        push_capped(&mut buf, &line);
                        if !sid_emitted
                            && let (Some(cb), Some(ag)) = (&out_sid_cb, &out_agent)
                            && let Some(sid) = extract_provider_session_id(ag, &line)
                        {
                            sid_emitted = true;
                            cb(&sid);
                        }
                        if let (Some(lf), Some(ag)) = (&out_log, &out_agent)
                            && let Some(fmt) = format_headless_stream_line(ag, &line)
                            && last_log_line.as_deref() != Some(fmt.as_str())
                        {
                            append_log_line(lf, &fmt);
                            last_log_line = Some(fmt);
                        }
                    }
                }
            }
        }
        buf
    });

    let err_log = stream_ctx.map(|c| Arc::clone(&c.log_file));
    let err_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(pipe) = stderr_pipe {
            let mut reader = BufReader::new(pipe);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        push_capped(&mut buf, &line);
                        let trimmed = line.trim();
                        if !trimmed.is_empty()
                            && let Some(lf) = &err_log
                        {
                            append_log_line(lf, &format!("[stderr] {}", truncate_chars(trimmed, 400)));
                        }
                    }
                }
            }
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let mut last_heartbeat = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {
                if last_heartbeat.elapsed() >= LEASE_HEARTBEAT_INTERVAL {
                    last_heartbeat = Instant::now();
                    if let Some(hb) = on_heartbeat {
                        hb();
                    }
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    if let Some(ctx) = stream_ctx
                        && let Ok(mut li) = ctx.lock_info.lock()
                    {
                        li.child_pid = None;
                        let _ = write_lock_info(&ctx.lock_path, &li);
                    }
                    return Err(format!(
                        "headless_timeout: agent '{}' exceeded {}s",
                        spec.program,
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                if let Some(ctx) = stream_ctx
                    && let Ok(mut li) = ctx.lock_info.lock()
                {
                    li.child_pid = None;
                    let _ = write_lock_info(&ctx.lock_path, &li);
                }
                return Err(format!("wait headless agent failed: {e}"));
            }
        }
    };
    if let Some(ctx) = stream_ctx
        && let Ok(mut li) = ctx.lock_info.lock()
    {
        li.child_pid = None;
        let _ = write_lock_info(&ctx.lock_path, &li);
    }
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(HeadlessExecOutput {
        status,
        stdout,
        stderr,
    })
}

pub fn inspect_and_heal_headless_chat(
    db: &Db,
    bot_home: &Path,
    chat: &mut BotChatSummary,
) {
    if chat.tern_pane_id.is_some() {
        chat.headless_pid = None;
        chat.headless_pane_id = None;
        chat.headless_started_at = None;
        return;
    }
    match read_lock_info(bot_home, &chat.id) {
        Some(lock) if is_pid_alive(lock.pid) => {
            if chat.status != "waiting" {
                chat.status = "working".into();
            }
            chat.headless_pid = Some(lock.pid);
            chat.headless_pane_id = lock.tern_pane_id;
            chat.headless_started_at = Some(lock.started_at);
            chat.headless_state = Some(
                if has_handoff_marker(bot_home, &chat.id) {
                    "handoff"
                } else {
                    "running"
                }
                .into(),
            );
            if chat.last_headless_at.is_none() {
                chat.last_headless_at = Some(lock.started_at);
            }
        }
        Some(_) => {
            let _ = fs::remove_file(headless_lock_path(bot_home, &chat.id));
            clear_handoff_marker(bot_home, &chat.id);
            let _ = db.mark_headless_finished(&chat.id, "failed", Some(STALE_CRASH_ERROR), None);
            chat.status = "open".into();
            chat.headless_state = Some("failed".into());
            chat.last_headless_error = Some(STALE_CRASH_ERROR.into());
            chat.headless_pid = None;
            chat.headless_pane_id = None;
            chat.headless_started_at = None;
        }
        None => {
            if chat.status == "working"
                || matches!(chat.headless_state.as_deref(), Some("running" | "handoff"))
            {
                clear_handoff_marker(bot_home, &chat.id);
                let _ = db.mark_headless_finished(&chat.id, "failed", Some(STALE_CRASH_ERROR), None);
                chat.status = "open".into();
                chat.headless_state = Some("failed".into());
                chat.last_headless_error = Some(STALE_CRASH_ERROR.into());
            }
            chat.headless_pid = None;
            chat.headless_pane_id = None;
            chat.headless_started_at = None;
        }
    }
}

pub fn stop_headless_chat(
    engine: &LocalEngine,
    slug: &str,
    chat_id: &str,
) -> Result<bool, String> {
    let bot = engine
        .db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    let chat = engine
        .db
        .get_chat(chat_id)?
        .ok_or_else(|| format!("chat_not_found: '{chat_id}'"))?;
    if chat.bot_id != bot.id {
        return Err(format!("chat_not_found: '{chat_id}' does not belong to '{slug}'"));
    }
    let bot_home = engine.paths.bot_home(&bot.slug);
    let lock_opt = read_lock_info(&bot_home, chat_id);
    let mut was_running = false;
    if let Some(lock) = lock_opt {
        if let Some(bid) = lock.tern_pane_id
            && let Some(tern_exe) = crate::tern_headless::resolve_tern_exe()
        {
            let sess = lock
                .tern_session_name
                .as_deref()
                .unwrap_or("")
                .to_string();
            let fallback_sess = if sess.is_empty() {
                format!("hl:{}", bot.slug)
            } else {
                sess
            };
            was_running = true;
            crate::tern_headless::close_bg_pane(&tern_exe, bid, &fallback_sess);
        }
        if let Some(cpid) = lock.child_pid
            && is_pid_alive(cpid)
        {
            was_running = true;
            terminate_pid(cpid);
        }
        if is_pid_alive(lock.pid) {
            was_running = true;
            terminate_pid(lock.pid);
        }
        if was_running {
            std::thread::sleep(Duration::from_millis(150));
        }
        let _ = fs::remove_file(headless_lock_path(&bot_home, chat_id));
    }
    clear_handoff_marker(&bot_home, chat_id);
    engine
        .db
        .mark_headless_finished(chat_id, "stopped", None, None)?;
    notify_local_daemon(&engine.paths);
    Ok(was_running)
}

#[cfg(windows)]
fn install_ctrl_c_handler() {
    unsafe extern "system" fn handler(_ctrl_type: u32) -> i32 {
        ATTACH_INTERRUPTED.store(true, Ordering::SeqCst);
        1
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(handler), 1);
    }
}

#[cfg(unix)]
fn install_ctrl_c_handler() {
    extern "C" fn handler(_sig: i32) {
        ATTACH_INTERRUPTED.store(true, Ordering::SeqCst);
    }
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    const SIGINT: i32 = 2;
    unsafe {
        let _ = signal(SIGINT, handler as *const () as usize);
    }
}

#[cfg(windows)]
fn resolve_windows_program(program: &str) -> PathBuf {
    let p = Path::new(program);
    if p.is_file() {
        return p.to_path_buf();
    }
    let has_ext = p.extension().is_some();
    let pathext_raw =
        std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let exts: Vec<String> = if has_ext {
        vec![String::new()]
    } else {
        pathext_raw
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    };
    if p.components().count() > 1 {
        for ext in &exts {
            let cand = PathBuf::from(format!("{program}{ext}"));
            if cand.is_file() {
                return cand;
            }
        }
        return p.to_path_buf();
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for ext in &exts {
                let cand = dir.join(format!("{program}{ext}"));
                if cand.is_file() {
                    return cand;
                }
            }
        }
    }
    p.to_path_buf()
}

fn flush_log_tail(log_path: &Path, offset: &mut u64, heartbeat_shown: &mut bool) {
    let Ok(mut f) = fs::File::open(log_path) else {
        return;
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len < *offset {
        *offset = 0;
    }
    if len == *offset {
        return;
    }
    if f.seek(SeekFrom::Start(*offset)).is_err() {
        return;
    }
    let mut chunk = Vec::new();
    if f.read_to_end(&mut chunk).is_ok() && !chunk.is_empty() {
        *offset += chunk.len() as u64;
        if *heartbeat_shown {
            let _ = write!(std::io::stderr(), "\r\x1b[K");
            let _ = std::io::stderr().flush();
            *heartbeat_shown = false;
        }
        let _ = std::io::stdout().write_all(&chunk);
        let _ = std::io::stdout().flush();
    }
}

pub fn run_headless_attach(
    engine: &LocalEngine,
    slug: &str,
    chat_id: &str,
) -> Result<(), String> {
    ATTACH_INTERRUPTED.store(false, Ordering::SeqCst);
    install_ctrl_c_handler();

    let bot = engine
        .db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    let chat = engine
        .db
        .get_chat(chat_id)?
        .ok_or_else(|| format!("chat_not_found: '{chat_id}'"))?;
    let bot_home = engine.paths.bot_home(&bot.slug);
    let log_path = headless_log_path(&bot_home, chat_id);
    let tk_display = chat.thread_key.as_deref().unwrap_or("home");

    if let Some(lock) = read_lock_info(&bot_home, chat_id)
        && is_pid_alive(lock.pid)
    {
        let _ = write_handoff_marker(&bot_home, chat_id);
        notify_local_daemon(&engine.paths);
        let _ = writeln!(
            std::io::stderr(),
            "[Headless → UI] {} ({} · {tk_display})",
            chat.title,
            chat.agent
        );
        let _ = writeln!(
            std::io::stderr(),
            "Đang theo dõi turn chạy ngầm — xong turn sẽ tự chuyển sang phiên tương tác (Ctrl+C để ngắt ngay)."
        );
        let _ = std::io::stderr().flush();

        let mut offset: u64 = 0;
        let mut last_output = Instant::now();
        let mut heartbeat_shown = false;
        let attach_started = Instant::now();

        loop {
            let prev_offset = offset;
            flush_log_tail(&log_path, &mut offset, &mut heartbeat_shown);
            if offset > prev_offset {
                last_output = Instant::now();
            }
            let Some(cur_lock) = read_lock_info(&bot_home, chat_id) else {
                break;
            };
            if !is_pid_alive(cur_lock.pid) {
                break;
            }
            if ATTACH_INTERRUPTED.load(Ordering::SeqCst) {
                if heartbeat_shown {
                    let _ = write!(std::io::stderr(), "\r\x1b[K");
                    heartbeat_shown = false;
                }
                let _ = writeln!(
                    std::io::stderr(),
                    "\n[Headless → UI] Đã nhận Ctrl+C — đang dừng turn headless và chuyển sang phiên tương tác..."
                );
                let _ = std::io::stderr().flush();
                if let Some(cpid) = cur_lock.child_pid
                    && is_pid_alive(cpid)
                {
                    terminate_pid(cpid);
                }
                if is_pid_alive(cur_lock.pid) {
                    terminate_pid(cur_lock.pid);
                }
                std::thread::sleep(Duration::from_millis(150));
                let _ = fs::remove_file(headless_lock_path(&bot_home, chat_id));
                clear_handoff_marker(&bot_home, chat_id);
                let _ = engine
                    .db
                    .mark_headless_finished(chat_id, "stopped", None, None);
                notify_local_daemon(&engine.paths);
                break;
            }
            if last_output.elapsed() >= Duration::from_secs(2) {
                let elapsed_s = if cur_lock.started_at > 0 {
                    ((now_unix_ms() - cur_lock.started_at) / 1000).max(0) as u64
                } else {
                    attach_started.elapsed().as_secs()
                };
                let _ = write!(
                    std::io::stderr(),
                    "\r\x1b[K⏳ Đang chạy {}... ({elapsed_s}s)",
                    chat.agent
                );
                let _ = std::io::stderr().flush();
                heartbeat_shown = true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        flush_log_tail(&log_path, &mut offset, &mut heartbeat_shown);
        if heartbeat_shown {
            let _ = write!(std::io::stderr(), "\r\x1b[K");
        }
        let _ = writeln!(std::io::stderr());
        clear_handoff_marker(&bot_home, chat_id);
    }

    let fresh_chat = engine
        .db
        .get_chat(chat_id)?
        .ok_or_else(|| format!("chat_not_found: '{chat_id}'"))?;
    let eff_agent = BotAgent::from_str_lossy(&fresh_chat.agent);
    let mut fallback_prompt: Option<String> = None;
    if eff_agent == BotAgent::Agy && fresh_chat.provider_session_id.is_none() {
        let _ = writeln!(
            std::io::stderr(),
            "[Lưu ý] Turn 1 của agy bị ngắt trước khi có conversation_id — mở phiên tương tác mới kèm ngữ cảnh gần nhất."
        );
        let host_name = engine.local_host_name();
        let to_addr = format!("bot:{host_name}/{}", bot.slug);
        if let Ok(mails) = engine
            .db
            .list_pending_wakes_for_chat(
                &to_addr,
                &fresh_chat.id,
                chat_match_thread_key(&fresh_chat),
                MAX_WAKE_ATTEMPTS,
                5,
            )
            && !mails.is_empty()
        {
            fallback_prompt = Some(format_wake_envelope(&mails, &format!("{host_name}/{}", bot.slug)));
        }
    }

    let prep = engine.prepare_open_chat_with_options(
        slug,
        Some(chat_id),
        false,
        &fresh_chat.kind,
        Some(&fresh_chat.title),
        fallback_prompt,
        true,
        LaunchOverrides::default(),
        Some(fresh_chat.title.clone()),
    )?;
    let UiCommandOp::OpenBotChat {
        cwd,
        program,
        args,
        env,
        ..
    } = prep.op
    else {
        return Err("unexpected_open_chat_op".into());
    };

    let _ = writeln!(
        std::io::stderr(),
        "[Headless hoàn tất → Chuyển sang phiên {program} tương tác...]\n"
    );
    let _ = write!(
        std::io::stdout(),
        "\x1b]0;{}: {}\x07",
        fresh_chat.agent,
        fresh_chat.title
    );
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(&program);
        cmd.args(&args).current_dir(&cwd).envs(&env);
        let err = cmd.exec();
        Err(format!("exec interactive agent '{program}' failed: {err}"))
    }
    #[cfg(windows)]
    {
        let resolved = resolve_windows_program(&program);
        let ext = resolved
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut cmd = if ext == "cmd" || ext == "bat" {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&resolved).args(&args);
            c
        } else {
            let mut c = Command::new(&resolved);
            c.args(&args);
            c
        };
        cmd.current_dir(&cwd)
            .envs(&env)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let status = cmd
            .status()
            .map_err(|e| format!("spawn interactive agent '{program}' failed: {e}"))?;
        if !status.success() {
            return Err(format!("interactive agent '{program}' exited with {status}"));
        }
        Ok(())
    }
}

pub(crate) struct PreparedHeadlessTurn {
    pub claimed_ids: Vec<String>,
    pub passive_ids: Vec<String>,
    pub ack: bool,
    pub preamble_path: PathBuf,
    pub eff_agent: BotAgent,
    pub is_new_session: bool,
    pub prompt: String,
}

pub(crate) fn prepare_headless_turn_payload(
    engine: &LocalEngine,
    bot: &crate::db::bots::BotRecord,
    chat: &mut BotChatSummary,
    bot_home: &Path,
    to_addr: &str,
    bot_ref: &str,
    claimed: &[MailMessageSummary],
) -> Result<PreparedHeadlessTurn, String> {
    let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();
    let _ = engine.db.set_mails_to_chat_id_if_null(&claimed_ids, &chat.id);
    for m in claimed {
        let _ = write_mail_file(bot_home, m);
    }
    let passive: Vec<MailMessageSummary> = engine
        .db
        .list_unacked_passive_notes(to_addr, &format!("bot:local/{}", bot.slug), 5)
        .unwrap_or_default()
        .into_iter()
        .filter(|pm| !claimed_ids.iter().any(|cid| cid == &pm.id))
        .collect();
    let passive_ids: Vec<String> = passive.iter().map(|m| m.id.clone()).collect();
    for m in &passive {
        let _ = write_mail_file(bot_home, m);
    }
    let preamble_path = materialize_preamble(bot_home, bot)?;
    let eff_agent = BotAgent::from_str_lossy(&chat.agent);

    let mut is_new_session = chat.provider_session_id.is_none();
    if chat.provider_session_id.is_none()
        && matches!(eff_agent, BotAgent::Omp | BotAgent::Claude)
    {
        let new_sid = uuid::Uuid::new_v4().to_string();
        engine.db.set_chat_provider_session_id(&chat.id, Some(&new_sid))?;
        chat.provider_session_id = Some(new_sid);
        is_new_session = true;
    }

    let prompt = append_passive_fyi_digest(&format_wake_envelope(claimed, bot_ref), &passive);
    let ack = claimed.iter().all(|m| m.msg_type != "worker_done");
    Ok(PreparedHeadlessTurn {
        claimed_ids,
        passive_ids,
        ack,
        preamble_path,
        eff_agent,
        is_new_session,
        prompt,
    })
}

pub(crate) fn complete_headless_turn_delivery(
    engine: &LocalEngine,
    chat_id: &str,
    turn: &PreparedHeadlessTurn,
    delivery_tag: &str,
) {
    let _ = engine
        .db
        .mark_wakes_delivered(&turn.claimed_ids, delivery_tag, turn.ack);
    if !turn.passive_ids.is_empty() {
        let _ = engine
            .db
            .mark_passive_mails_acked(&turn.passive_ids, delivery_tag);
    }
    let _ = engine
        .db
        .set_mails_to_chat_id_if_null(&turn.claimed_ids, chat_id);
}

pub fn run_headless_turn_loop(
    engine: &LocalEngine,
    slug: &str,
    chat_id: &str,
    thread_key: &str,
    custom_exec: Option<&HeadlessExecFn>,
) -> Result<HeadlessLoopSummary, String> {
    if custom_exec.is_none()
        && let Some(tern_exe) = crate::tern_headless::is_tern_daemon_available()
    {
        return crate::tern_headless::run_tern_headless_turn_loop(
            engine,
            slug,
            chat_id,
            thread_key,
            &tern_exe,
        );
    }
    let bot = engine
        .db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    let bot_home = engine.paths.bot_home(&bot.slug);
    let timeout = headless_timeout();
    let lock_started = now_unix_ms();
    let lock_info = Arc::new(Mutex::new(HeadlessLockInfo {
        pid: std::process::id(),
        child_pid: None,
        tern_pane_id: None,
        tern_session_name: None,
        started_at: lock_started,
        agent: bot.agent.clone(),
        thread_key: thread_key.to_string(),
    }));
    let initial_lock = lock_info.lock().unwrap().clone();
    let Some((lock_guard, lock_path)) =
        acquire_chat_lock(&bot_home, chat_id, &initial_lock, timeout + Duration::from_secs(60))?
    else {
        return Ok(HeadlessLoopSummary {
            stopped_reason: "already_locked".into(),
            ..Default::default()
        });
    };

    let mut summary = HeadlessLoopSummary::default();
    let host_name = engine.local_host_name();
    let to_addr = format!("bot:{host_name}/{}", bot.slug);
    let bot_ref = format!("{host_name}/{}", bot.slug);
    let delivery_tag = format!("headless:{}", std::process::id());
    let mut turn_num: u32 = 0;

    loop {
        if has_handoff_marker(&bot_home, chat_id) {
            summary.stopped_reason = "gui_handoff".into();
            break;
        }
        let Some(bot) = engine.db.get_bot_by_slug(slug)? else {
            summary.stopped_reason = "bot_deleted".into();
            break;
        };
        if bot.paused {
            summary.stopped_reason = "paused".into();
            break;
        }
        let Some(mut chat) = engine.db.get_chat(chat_id)? else {
            summary.stopped_reason = "chat_deleted".into();
            break;
        };
        if chat.tern_pane_id.is_some() {
            summary.stopped_reason = "gui_attached".into();
            break;
        }
        if engine.db.count_working_headless_chats(&bot.id, &chat.id)?
            >= MAX_HEADLESS_CONCURRENT_PER_BOT
        {
            summary.stopped_reason = "concurrency_limited".into();
            break;
        }

        let pending = engine.db.list_pending_wakes_for_chat(
            &to_addr,
            &chat.id,
            chat_match_thread_key(&chat),
            MAX_WAKE_ATTEMPTS,
            20,
        )?;
        if pending.is_empty() {
            if summary.stopped_reason.is_empty() {
                summary.stopped_reason = "drained".into();
            }
            break;
        }
        let ids: Vec<String> = pending.iter().map(|m| m.id.clone()).collect();
        let claimed = engine.db.claim_pending_wakes(&ids)?;
        if claimed.is_empty() {
            continue;
        }
        let turn = prepare_headless_turn_payload(
            engine,
            &bot,
            &mut chat,
            &bot_home,
            &to_addr,
            &bot_ref,
            &claimed,
        )?;
        let mut is_new_session = turn.is_new_session;

        turn_num += 1;
        let turn_started = now_unix_ms();
        if let Ok(mut li) = lock_info.lock() {
            li.agent = turn.eff_agent.as_str().to_string();
            let _ = write_lock_info(&lock_path, &li);
        }
        let _ = engine.db.mark_headless_started(&chat.id, turn_started);
        notify_local_daemon(&engine.paths);

        let log_file_opt = prepare_log_file_for_turn(
            &bot_home,
            &chat.id,
            turn_num,
            turn.eff_agent.as_str(),
            thread_key,
            &turn.prompt,
        );
        let db_path_for_sid = engine.paths.db_path();
        let chat_id_for_sid = chat.id.clone();
        let on_sid: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |sid: &str| {
            if let Ok(db2) = Db::open(&db_path_for_sid) {
                let _ = db2.set_chat_provider_session_id(&chat_id_for_sid, Some(sid));
            }
        });
        let stream_ctx = log_file_opt.as_ref().map(|lf| HeadlessStreamContext {
            log_file: Arc::clone(lf),
            lock_path: lock_path.clone(),
            lock_info: Arc::clone(&lock_info),
            agent: turn.eff_agent.clone(),
            on_session_id: Some(on_sid),
        });

        let run_once = |chat_state: &BotChatSummary, new_flag: bool| -> Result<HeadlessExecOutput, String> {
            let spec = build_headless_launch_spec(
                &bot,
                chat_state,
                &bot_home,
                &turn.preamble_path,
                &engine.paths.root,
                &turn.prompt,
                new_flag,
                &LaunchOverrides::default(),
            )?;
            if let Some(exec) = custom_exec {
                let res = exec(&spec, timeout);
                if let (Ok(out), Some(lf)) = (&res, &log_file_opt) {
                    for l in out.stdout.lines() {
                        if let Some(fmt) = format_headless_stream_line(&turn.eff_agent, l) {
                            append_log_line(lf, &fmt);
                        }
                    }
                    for l in out.stderr.lines() {
                        if !l.trim().is_empty() {
                            append_log_line(lf, &format!("[stderr] {}", truncate_chars(l.trim(), 400)));
                        }
                    }
                }
                res
            } else {
                let on_hb = || {
                    let _ = engine.db.touch_in_flight_wakes(&turn.claimed_ids);
                    if let Ok(li) = lock_info.lock() {
                        let _ = write_lock_info(&lock_path, &li);
                    }
                };
                exec_agent_with_timeout(&spec, timeout, stream_ctx.as_ref(), Some(&on_hb))
            }
        };

        let mut exec_res = run_once(&chat, is_new_session);
        // Stale session recovery: clear provider_session_id and retry once as a fresh session.
        if let Ok(ref out) = exec_res
            && out.status != 0
            && chat.provider_session_id.is_some()
            && is_session_not_found_error(&out.stderr, &out.stdout)
        {
            let replacement = matches!(turn.eff_agent, BotAgent::Omp | BotAgent::Claude)
                .then(|| uuid::Uuid::new_v4().to_string());
            let _ = engine
                .db
                .set_chat_provider_session_id(&chat.id, replacement.as_deref());
            chat.provider_session_id = replacement;
            is_new_session = true;
            exec_res = run_once(&chat, is_new_session);
        }

        match exec_res {
            Ok(out) if out.status == 0 => {
                if let Some(sid) = extract_provider_session_id(&turn.eff_agent, &out.stdout) {
                    let _ = engine.db.set_chat_provider_session_id(&chat.id, Some(&sid));
                    summary.provider_session_id = Some(sid);
                } else {
                    summary.provider_session_id = chat.provider_session_id.clone();
                }
                let preview = extract_assistant_preview(&turn.eff_agent, &out.stdout);
                let handoff_req = has_handoff_marker(&bot_home, chat_id);
                let _ = engine.db.mark_headless_finished(
                    &chat.id,
                    "completed",
                    None,
                    preview.as_deref(),
                );
                complete_headless_turn_delivery(engine, &chat.id, &turn, &delivery_tag);
                summary.turns += 1;
                summary.delivered_mail_ids.extend(turn.claimed_ids);
                if handoff_req {
                    summary.stopped_reason = "gui_handoff".into();
                    break;
                }
            }
            Ok(out) => {
                let err = format!(
                    "headless_exit_{}: {}",
                    out.status,
                    truncate_chars(
                        if !out.stderr.trim().is_empty() {
                            out.stderr.trim()
                        } else {
                            out.stdout.trim()
                        },
                        180
                    )
                );
                let _ = engine
                    .db
                    .requeue_or_fail_wakes(&turn.claimed_ids, &err, MAX_WAKE_ATTEMPTS);
                let _ = engine
                    .db
                    .mark_headless_finished(&chat.id, "failed", Some(&err), None);
                summary.stopped_reason = err;
                break;
            }
            Err(err) => {
                let _ = engine
                    .db
                    .requeue_or_fail_wakes(&turn.claimed_ids, &err, MAX_WAKE_ATTEMPTS);
                let _ = engine
                    .db
                    .mark_headless_finished(&chat.id, "failed", Some(&err), None);
                summary.stopped_reason = err;
                break;
            }
        }
    }

    drop(lock_guard);
    clear_handoff_marker(&bot_home, chat_id);
    notify_local_daemon(&engine.paths);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tern_bot_proto::{BotRole, CreateBotInput};

    fn temp_engine(tag: &str) -> LocalEngine {
        let dir = std::env::temp_dir().join(format!(
            "tern_bot_hl_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&dir);
        let eng = LocalEngine::open(Paths { root: dir }).unwrap();
        eng.set_local_host_name("TT-PC-2");
        eng
    }

    #[test]
    fn derive_thread_key_and_strict_isolation() {
        assert_eq!(derive_thread_key(Some("Item: 42"), Some(9), "note", "bot:a/b", None, None), "item:-42");
        assert_eq!(derive_thread_key(None, Some(30), "note", "bot:devmain/kk", None, None), "item:30");
        assert_eq!(derive_thread_key(None, None, "group_mention", "group:grp_abc", None, None), "group:grp_abc");
        assert_eq!(derive_thread_key(None, None, "reply", "bot:a/b", Some("item:28"), Some("msg_1")), "item:28");
        assert_eq!(derive_thread_key(None, None, "note", "bot:devmain/kkworkspace", None, None), "dm:devmain/kkworkspace");
        assert_eq!(derive_thread_key(None, None, "note", "owner", None, None), "home");
        assert!(is_strict_isolated_thread("item:30"));
        assert!(is_strict_isolated_thread("group:grp_1"));
        assert!(is_strict_isolated_thread("thread:custom"));
        assert!(!is_strict_isolated_thread("dm:devmain/kkworkspace"));
        assert!(!is_strict_isolated_thread("home"));
    }

    #[test]
    fn envelope_inline_short_and_ascii_pointer_for_3914b_utf8() {
        let short = MailMessageSummary {
            id: "msg_short".into(),
            from_addr: "bot:devmain/kk".into(),
            to_addr: "bot:TT-PC-2/kk2".into(),
            msg_type: "note".into(),
            subject: "Ping".into(),
            body: "All green".into(),
            thread_key: Some("item:30".into()),
            ..Default::default()
        };
        let env_short = format_wake_envelope(&[short], "TT-PC-2/kk2");
        assert!(env_short.contains("All green"));
        assert!(env_short.contains("msg_short"));
        assert!(env_short.contains("thread=item:30"));

        let mut big_body = String::from("Chào KKWorkspace — kiểm tra $id='abc' & \"quoted\"\n```\ncode line\n```\n");
        while big_body.len() < 3914 {
            big_body.push_str("Nội dung tiếng Việt dài giữ nguyên byte-for-byte $VAR 'x' \"y\"\n");
        }
        big_body.truncate(3914);
        while !big_body.is_char_boundary(3914) {
            big_body.pop();
        }
        let long_mail = MailMessageSummary {
            id: "msg_long123456".into(),
            from_addr: "bot:devmain/kkworkspace".into(),
            to_addr: "bot:TT-PC-2/kkworkspace-2".into(),
            msg_type: "note".into(),
            subject: "KKAUTO-518 Phase 4 + 5 — rất dài với ký tự tiếng Việt".into(),
            body: big_body.clone(),
            thread_key: Some("item:30".into()),
            ..Default::default()
        };
        let env_long = format_wake_envelope(&[long_mail.clone()], "TT-PC-2/kkworkspace-2");
        assert!(env_long.len() <= MAX_POINTER_BYTES, "pointer too long: {} B: {env_long}", env_long.len());
        assert!(!env_long.contains('\n') && !env_long.contains('\r'));
        assert!(env_long.is_ascii(), "pointer must be ASCII-safe: {env_long}");
        assert!(env_long.contains("msg_long123456"));
        assert!(env_long.contains("runtime/mail/msg_long123456.md"));
        assert!(env_long.contains("thread=item:30"));

        // Verify mail file preserves exact UTF-8 body byte-for-byte.
        let tmp = std::env::temp_dir().join(format!("tern_bot_mf_{}", uuid::Uuid::new_v4().simple()));
        let mf = write_mail_file(&tmp, &long_mail).unwrap();
        let disk = fs::read_to_string(&mf).unwrap();
        assert!(disk.ends_with(&big_body), "mail file body corrupted");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_session_id_and_preview_across_all_four_formats() {
        assert_eq!(
            extract_provider_session_id(&BotAgent::Agy, r#"{"conversation_id":"conv-98765432","response":"Done ok"}"#).as_deref(),
            Some("conv-98765432")
        );
        assert_eq!(
            extract_provider_session_id(&BotAgent::Claude, r#"{"session_id":"11111111-2222-3333-4444-555555555555","result":"All good"}"#).as_deref(),
            Some("11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(
            extract_provider_session_id(&BotAgent::Codex, "{\"type\":\"thread.started\",\"thread_id\":\"thread-abcdef12\"}\n{\"type\":\"turn.completed\",\"text\":\"Fixed\"}").as_deref(),
            Some("thread-abcdef12")
        );
        assert_eq!(
            extract_provider_session_id(&BotAgent::Omp, "{\"event\":\"session\",\"sessionId\":\"omp-uuid-12345678\"}\n{\"type\":\"message\",\"content\":\"Ok\"}").as_deref(),
            Some("omp-uuid-12345678")
        );
        assert_eq!(
            extract_assistant_preview(&BotAgent::Agy, r#"{"conversation_id":"conv-98765432","response":"Done ok"}"#).as_deref(),
            Some("Done ok")
        );
    }

    #[test]
    fn extract_session_id_and_preview_from_live_agy_164_json() {
        let live_json = r#"{"conversation_id":"65c006ad-93fe-4855-9910-cd841cb77494","status":"SUCCESS","response":"OK\n","duration_seconds":37.7540286,"num_turns":1,"usage":{"input_tokens":15475,"output_tokens":2,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":15477}}"#;
        assert_eq!(
            extract_provider_session_id(&BotAgent::Agy, live_json).as_deref(),
            Some("65c006ad-93fe-4855-9910-cd841cb77494")
        );
        assert_eq!(
            extract_assistant_preview(&BotAgent::Agy, live_json).as_deref(),
            Some("OK")
        );
    }

    #[test]
    fn headless_loop_captures_session_retries_stale_and_drains_new_mail() {
        let eng = temp_engine("loop");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "Coder".into(),
                slug: Some("coder".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("agy".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let chat = eng
            .db
            .create_thread_chat(
                &bot.id,
                "thread",
                "Item #30",
                "agy",
                Some("bot:coder".into()),
                Some("item:30"),
                Some("stale-conv-9999"),
            )
            .unwrap();
        let m1 = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "bot:devmain/kk".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/coder".into(),
                to_chat_id: Some(chat.id.clone()),
                run_id: None,
                dispatch_id: None,
                item_id: Some(30),
                msg_type: "note".into(),
                subject: "First".into(),
                body: "Handle item 30".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("item:30".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();

        let calls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let calls_c = Arc::clone(&calls);
        let db_injected = Arc::new(Mutex::new(false));
        let eng_db_path = eng.paths.db_path();
        let exec: HeadlessExecFn = Arc::new(move |spec, _timeout| {
            calls_c.lock().unwrap().push(spec.args.clone());
            let n = calls_c.lock().unwrap().len();
            if n == 1 {
                // Simulate stale conversation ID on first attempt.
                return Ok(HeadlessExecOutput {
                    status: 1,
                    stdout: String::new(),
                    stderr: "conversation not found: stale-conv-9999".into(),
                });
            }
            if n == 2 {
                // While turn 1 succeeds, inject a second pending mail to verify drain loop.
                let mut inj = db_injected.lock().unwrap();
                if !*inj {
                    *inj = true;
                    let db2 = crate::db::Db::open(&eng_db_path).unwrap();
                    let _ = db2.send_mail(crate::db::mail::NewMailInput {
                        from_addr: "bot:devmain/kk".into(),
                        from_chat_id: None,
                        to_addr: "bot:TT-PC-2/coder".into(),
                        to_chat_id: None,
                        run_id: None,
                        dispatch_id: None,
                        item_id: Some(30),
                        msg_type: "note".into(),
                        subject: "Follow-up".into(),
                        body: "Extra check".into(),
                        payload_json: None,
                        reply_to_id: None,
                        thread_key: Some("item:30".into()),
                        wake_state: Some("pending".into()),
                        wake_mode: Some("headless".into()),
                        urgency: tern_bot_proto::MailUrgency::Normal,
                    });
                }
                return Ok(HeadlessExecOutput {
                    status: 0,
                    stdout: r#"{"conversation_id":"fresh-conv-12345","response":"Turn 1 done"}"#.into(),
                    stderr: String::new(),
                });
            }
            Ok(HeadlessExecOutput {
                status: 0,
                stdout: r#"{"conversation_id":"fresh-conv-12345","response":"Turn 2 done"}"#.into(),
                stderr: String::new(),
            })
        });

        let summary = run_headless_turn_loop(&eng, "coder", &chat.id, "item:30", Some(&exec)).unwrap();
        assert_eq!(summary.turns, 2);
        assert_eq!(summary.provider_session_id.as_deref(), Some("fresh-conv-12345"));
        assert!(summary.delivered_mail_ids.contains(&m1.id));
        let seen = calls.lock().unwrap();
        assert_eq!(seen.len(), 3, "expected stale attempt + retry + drain turn");
        assert!(seen[0].windows(2).any(|w| w == ["--resume", "stale-conv-9999"]));
        assert!(!seen[1].iter().any(|a| a == "--resume"), "retry must drop stale resume ID");
        assert!(seen[2].windows(2).any(|w| w == ["--resume", "fresh-conv-12345"]), "drain turn must resume new ID");
        let saved_chat = eng.db.get_chat(&chat.id).unwrap().unwrap();
        assert_eq!(saved_chat.status, "open");
        assert_eq!(saved_chat.provider_session_id.as_deref(), Some("fresh-conv-12345"));
        assert_eq!(saved_chat.last_answer.as_deref(), Some("Turn 2 done"));
        assert_eq!(saved_chat.headless_state.as_deref(), Some("completed"));
        assert!(saved_chat.last_headless_at.is_some());
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn migration_v8_adds_headless_columns_and_backfills_threads() {
        let dir = std::env::temp_dir().join(format!("tern_bot_v8_{}", uuid::Uuid::new_v4().simple()));
        let db_path = dir.join("bots.db");
        fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&db_path).unwrap();
        let rec = crate::db::bots::BotRecord {
            id: "bot_v8".into(),
            slug: "v8".into(),
            name: "V8".into(),
            host_name: "TT-PC-2".into(),
            agent: "omp".into(),
            model: None,
            effort: None,
            automation_config: tern_bot_proto::AutomationExecConfig::default(),
            role: BotRole::WorkerBot,
            purpose: "test".into(),
            paused: false,
            default_cwd: None,
            working_dirs: Vec::new(),
            avatar_color: "#58a6ff".into(),
            home_chat_id: None,
            created_at: 1000,
            updated_at: 1000,
        };
        db.insert_bot(&rec).unwrap();
        let th = db
            .create_thread_chat("bot_v8", "thread", "Thread V8", "omp", Some("bot:v8".into()), Some("item:8"), None)
            .unwrap();
        {
            let conn = db.conn();
            conn.execute("DELETE FROM schema_migrations WHERE version >= 8", []).unwrap();
            conn.execute("UPDATE bot_chats SET last_headless_at = NULL, last_headless_status = NULL WHERE id = ?1", [&th.id]).unwrap();
            crate::db::migrations::apply_all(&conn).unwrap();
        }
        let reloaded = db.get_chat(&th.id).unwrap().unwrap();
        assert_eq!(reloaded.headless_state.as_deref(), Some("completed"));
        assert!(reloaded.last_headless_at.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn headless_lock_liveness_and_stale_self_heal() {
        let eng = temp_engine("heal");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "Healer".into(),
                slug: Some("healer".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("agy".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let bot_home = eng.paths.bot_home(&bot.slug);
        let chat = eng
            .db
            .create_thread_chat(&bot.id, "thread", "Item #9", "agy", Some("bot:healer".into()), Some("item:9"), None)
            .unwrap();

        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(999_999_999));

        // 1. Live PID lock -> running.
        let lp = headless_lock_path(&bot_home, &chat.id);
        fs::create_dir_all(lp.parent().unwrap()).unwrap();
        write_lock_info(
            &lp,
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "agy".into(),
                thread_key: "item:9".into(),
            },
        )
        .unwrap();
        let mut live_chat = eng.db.get_chat(&chat.id).unwrap().unwrap();
        inspect_and_heal_headless_chat(&eng.db, &bot_home, &mut live_chat);
        assert_eq!(live_chat.status, "working");
        assert_eq!(live_chat.headless_state.as_deref(), Some("running"));
        assert_eq!(live_chat.headless_pid, Some(std::process::id()));

        // Handoff marker switches state to "handoff".
        write_handoff_marker(&bot_home, &chat.id).unwrap();
        let mut ho_chat = eng.db.get_chat(&chat.id).unwrap().unwrap();
        inspect_and_heal_headless_chat(&eng.db, &bot_home, &mut ho_chat);
        assert_eq!(ho_chat.headless_state.as_deref(), Some("handoff"));
        clear_handoff_marker(&bot_home, &chat.id);

        // 2. Dead PID lock -> immediately cleaned & healed to failed/open.
        write_lock_info(
            &lp,
            &HeadlessLockInfo {
                pid: 999_999_999,
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "agy".into(),
                thread_key: "item:9".into(),
            },
        )
        .unwrap();
        let mut dead_chat = eng.db.get_chat(&chat.id).unwrap().unwrap();
        inspect_and_heal_headless_chat(&eng.db, &bot_home, &mut dead_chat);
        assert_eq!(dead_chat.status, "open");
        assert_eq!(dead_chat.headless_state.as_deref(), Some("failed"));
        assert!(dead_chat.headless_pid.is_none());
        assert!(!lp.exists(), "stale lockfile must be deleted immediately");
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn headless_streaming_log_and_handoff_stops_loop() {
        let eng = temp_engine("handoff");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "Streamer".into(),
                slug: Some("streamer".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("omp".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let bot_home = eng.paths.bot_home(&bot.slug);
        let chat = eng
            .db
            .create_thread_chat(&bot.id, "thread", "Item #11", "omp", Some("bot:streamer".into()), Some("item:11"), None)
            .unwrap();
        let _ = eng.db.send_mail(crate::db::mail::NewMailInput {
            from_addr: "owner".into(),
            from_chat_id: None,
            to_addr: "bot:TT-PC-2/streamer".into(),
            to_chat_id: Some(chat.id.clone()),
            run_id: None,
            dispatch_id: None,
            item_id: Some(11),
            msg_type: "note".into(),
            subject: "Stream".into(),
            body: "Run turn 1".into(),
            payload_json: None,
            reply_to_id: None,
            thread_key: Some("item:11".into()),
            wake_state: Some("pending".into()),
            wake_mode: Some("headless".into()),
            urgency: tern_bot_proto::MailUrgency::Normal,
        });

        let bot_home_c = bot_home.clone();
        let chat_id_c = chat.id.clone();
        let db_path = eng.paths.db_path();
        let exec: HeadlessExecFn = Arc::new(move |_spec, _timeout| {
            // Queue a second mail and drop a handoff marker mid-turn.
            let _ = write_handoff_marker(&bot_home_c, &chat_id_c);
            let db2 = Db::open(&db_path).unwrap();
            let _ = db2.send_mail(crate::db::mail::NewMailInput {
                from_addr: "owner".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/streamer".into(),
                to_chat_id: None,
                run_id: None,
                dispatch_id: None,
                item_id: Some(11),
                msg_type: "note".into(),
                subject: "Second".into(),
                body: "Should wait for GUI".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("item:11".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            });
            Ok(HeadlessExecOutput {
                status: 0,
                stdout: "{\"type\":\"message\",\"content\":\"Streamed line 1\"}\n".into(),
                stderr: String::new(),
            })
        });

        let summary = run_headless_turn_loop(&eng, "streamer", &chat.id, "item:11", Some(&exec)).unwrap();
        assert_eq!(summary.turns, 1, "loop must stop after active turn when handoff is set");
        assert_eq!(summary.stopped_reason, "gui_handoff");
        let log_txt = fs::read_to_string(headless_log_path(&bot_home, &chat.id)).unwrap();
        assert!(log_txt.contains("Turn #1"));
        assert!(log_txt.contains("Streamed line 1"));
        let saved = eng.db.get_chat(&chat.id).unwrap().unwrap();
        assert_eq!(saved.headless_state.as_deref(), Some("completed"));
        assert!(!has_handoff_marker(&bot_home, &chat.id));
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn prepare_promote_headless_switches_between_attach_and_direct_resume() {
        let eng = temp_engine("promote");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "Promoter".into(),
                slug: Some("promoter".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("omp".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let bot_home = eng.paths.bot_home(&bot.slug);
        // Thread chat uses `agy` even though bot default is `omp`!
        let chat = eng
            .db
            .create_thread_chat(
                &bot.id,
                "thread",
                "Item #42",
                "agy",
                Some("bot:promoter".into()),
                Some("item:42"),
                Some("conv-xyz-123456"),
            )
            .unwrap();

        // 1. Live lock -> returns headless-attach op + creates .handoff + sets tab_title.
        let lp = headless_lock_path(&bot_home, &chat.id);
        fs::create_dir_all(lp.parent().unwrap()).unwrap();
        write_lock_info(
            &lp,
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: Some(42),
                tern_session_name: Some("hl:promoter".into()),
                started_at: now_unix_ms(),
                agent: "agy".into(),
                thread_key: "item:42".into(),
            },
        )
        .unwrap();
        let prep_tern = eng.prepare_promote_headless("promoter", &chat.id, true).unwrap();
        assert!(has_handoff_marker(&bot_home, &chat.id));
        match prep_tern.op {
            UiCommandOp::PromoteHeadlessPane {
                source_pane_id,
                source_session_name,
                target_session_name,
                tab_title,
                ..
            } => {
                assert_eq!(source_pane_id, 42);
                assert_eq!(source_session_name, "hl:promoter");
                assert_eq!(target_session_name, "bot:promoter");
                assert_eq!(tab_title.as_deref(), Some("Item #42"));
            }
            _ => panic!("expected PromoteHeadlessPane"),
        }

        // 2. Live lock without tern_pane_id (print-mode fallback) -> headless-attach op.
        clear_handoff_marker(&bot_home, &chat.id);
        write_lock_info(
            &lp,
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "agy".into(),
                thread_key: "item:42".into(),
            },
        )
        .unwrap();
        let prep_live = eng.prepare_promote_headless("promoter", &chat.id, true).unwrap();
        assert!(has_handoff_marker(&bot_home, &chat.id));
        match prep_live.op {
            UiCommandOp::OpenBotChat { args, tab_title, use_tern_native_agent, .. } => {
                assert!(args.iter().any(|a| a == "headless-attach"));
                assert_eq!(tab_title.as_deref(), Some("Item #42"));
                assert!(!use_tern_native_agent);
            }
            _ => panic!("expected OpenBotChat"),
        }

        // 3. No lock -> direct interactive resume prioritizing chat.agent ("agy") + tab_title.
        let _ = fs::remove_file(&lp);
        clear_handoff_marker(&bot_home, &chat.id);
        let prep_idle = eng.prepare_promote_headless("promoter", &chat.id, true).unwrap();
        match prep_idle.op {
            UiCommandOp::OpenBotChat { program, args, tab_title, .. } => {
                assert_eq!(program, "agy");
                assert!(args.windows(2).any(|w| w == ["--resume", "conv-xyz-123456"]));
                assert_eq!(tab_title.as_deref(), Some("Item #42"));
            }
            _ => panic!("expected OpenBotChat"),
        }
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn hub_snapshot_preserves_running_headless_and_sets_bot_working() {
        let eng = Arc::new(temp_engine("hub_snap"));
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "HeadlessBot".into(),
                slug: Some("hlbot".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("agy".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let bot_home = eng.paths.bot_home(&bot.slug);
        let chat = eng
            .db
            .create_thread_chat(&bot.id, "thread", "Item #7", "agy", Some("bot:hlbot".into()), Some("item:7"), None)
            .unwrap();
        let lp = headless_lock_path(&bot_home, &chat.id);
        fs::create_dir_all(lp.parent().unwrap()).unwrap();
        write_lock_info(
            &lp,
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "agy".into(),
                thread_key: "item:7".into(),
            },
        )
        .unwrap();

        let hub = crate::hub::Hub::new(Arc::clone(&eng));
        let snap = hub.build_bots_snapshot();
        let b = snap.bots.iter().find(|b| b.slug == "hlbot").unwrap();
        assert_eq!(b.status, tern_bot_proto::BotRunStatus::Working);
        let c = b.chats.iter().find(|c| c.id == chat.id).unwrap();
        assert_eq!(c.status, "working");
        assert_eq!(c.headless_state.as_deref(), Some("running"));
        assert_eq!(c.headless_pid, Some(std::process::id()));

        let _ = fs::remove_file(&lp);
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn stop_headless_marks_stopped_and_clears_lock() {
        let eng = temp_engine("stop");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "Stopper".into(),
                slug: Some("stopper".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("omp".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let bot_home = eng.paths.bot_home(&bot.slug);
        let chat = eng
            .db
            .create_thread_chat(&bot.id, "thread", "Item #12", "omp", Some("bot:stopper".into()), Some("item:12"), None)
            .unwrap();
        let lp = headless_lock_path(&bot_home, &chat.id);
        fs::create_dir_all(lp.parent().unwrap()).unwrap();
        write_lock_info(
            &lp,
            &HeadlessLockInfo {
                pid: 999_999_998,
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "omp".into(),
                thread_key: "item:12".into(),
            },
        )
        .unwrap();
        write_handoff_marker(&bot_home, &chat.id).unwrap();

        let was_running = stop_headless_chat(&eng, "stopper", &chat.id).unwrap();
        assert!(!was_running);
        assert!(!lp.exists());
        assert!(!has_handoff_marker(&bot_home, &chat.id));
        let saved = eng.db.get_chat(&chat.id).unwrap().unwrap();
        assert_eq!(saved.status, "open");
        assert_eq!(saved.headless_state.as_deref(), Some("stopped"));
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn headless_lock_info_round_trips_and_remains_backward_compatible() {
        let legacy = r#"{"pid":123,"started_at":456,"agent":"omp","thread_key":"home"}"#;
        let parsed_legacy: HeadlessLockInfo = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed_legacy.pid, 123);
        assert!(parsed_legacy.tern_pane_id.is_none());
        assert!(parsed_legacy.tern_session_name.is_none());

        let modern = HeadlessLockInfo {
            pid: 321,
            child_pid: None,
            tern_pane_id: Some(987654321),
            tern_session_name: Some("hl:kkworkspace".into()),
            started_at: 999,
            agent: "omp".into(),
            thread_key: "daily-check-client".into(),
        };
        let encoded = serde_json::to_string(&modern).unwrap();
        let decoded: HeadlessLockInfo = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.tern_pane_id, Some(987654321));
        assert_eq!(decoded.tern_session_name.as_deref(), Some("hl:kkworkspace"));
    }

    #[test]
    fn pointer_envelope_never_truncates_mail_id_or_reply_cmd() {
        let mut long_body = String::from("Chi tiết rất dài với tiếng Việt\n");
        while long_body.len() < 600 {
            long_body.push_str("dòng nội dung dài $VAR 'a' \"b\"\n");
        }
        // Exact real-world case from TTKK1/studio-dao-duc-kinh.
        let mail = MailMessageSummary {
            id: "msg_a1e6f6f8ee55".into(),
            from_addr: "bot:TTKK1/studio-dao-duc-kinh".into(),
            to_addr: "bot:TTKK1/studio-dao-duc-kinh".into(),
            msg_type: "note".into(),
            subject: "Tập 1: yêu cầu chỗ ngồi và tay cầm".into(),
            body: long_body.clone(),
            thread_key: Some("dm:ttkk1/studio-dao-duc-kinh".into()),
            ..Default::default()
        };
        let env = format_wake_envelope(&[mail], "TTKK1/studio-dao-duc-kinh");
        assert!(env.len() <= MAX_POINTER_BYTES, "len={} > {MAX_POINTER_BYTES}: {env}", env.len());
        assert!(env.is_ascii(), "not ASCII: {env}");
        assert!(!env.contains('\n') && !env.contains('\r'), "multiline: {env}");
        assert!(env.contains("msg_a1e6f6f8ee55"), "missing full mail id: {env}");
        assert!(
            env.contains("runtime/mail/msg_a1e6f6f8ee55.md"),
            "missing mail file path: {env}"
        );
        assert!(
            env.contains("Reply: tern-bot mail reply msg_a1e6f6f8ee55 --nudge --body-file -"),
            "reply command truncated: {env}"
        );

        // Even with extraordinarily long from_addr and thread_key, mail ID & reply cmd stay intact.
        let huge_mail = MailMessageSummary {
            id: "msg_deadbeef1234".into(),
            from_addr: "bot:very-long-production-host-name/extremely-long-studio-bot-slug-identifier".into(),
            to_addr: "bot:very-long-production-host-name/target-bot".into(),
            msg_type: "note".into(),
            subject: "Extremely long subject line that should be dropped first".into(),
            body: long_body,
            thread_key: Some("dm:very-long-production-host-name/extremely-long-studio-bot-slug-identifier-thread".into()),
            ..Default::default()
        };
        let huge_env = format_wake_envelope(&[huge_mail], "target");
        assert!(huge_env.len() <= MAX_POINTER_BYTES, "len={} > {MAX_POINTER_BYTES}: {huge_env}", huge_env.len());
        assert!(huge_env.is_ascii(), "not ASCII: {huge_env}");
        assert!(!huge_env.contains('\n') && !huge_env.contains('\r'), "multiline: {huge_env}");
        assert!(
            huge_env.contains("Read runtime/mail/msg_deadbeef1234.md"),
            "missing mail file path: {huge_env}"
        );
        assert!(
            huge_env.contains("Reply: tern-bot mail reply msg_deadbeef1234 --nudge --body-file -"),
            "reply command truncated: {huge_env}"
        );
    }

    #[test]
    fn headless_loop_drains_to_chat_pinned_reply_with_different_thread_key() {
        let eng = temp_engine("pinned_chat");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "BotA".into(),
                slug: Some("bota".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("agy".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let task_chat = eng
            .db
            .create_thread_chat(&bot.id, "task", "Task Chat", "agy", Some("bot:bota".into()), None, None)
            .unwrap();
        let pinned = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "bot:TT-PC-2/botb".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/bota".into(),
                to_chat_id: Some(task_chat.id.clone()),
                run_id: None,
                dispatch_id: None,
                item_id: None,
                msg_type: "reply".into(),
                subject: "Re: ep01".into(),
                body: "Pinned reply for task_chat".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("ep01-khach-duong".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();
        let unrelated = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "bot:TT-PC-2/botc".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/bota".into(),
                to_chat_id: None,
                run_id: None,
                dispatch_id: None,
                item_id: None,
                msg_type: "note".into(),
                subject: "Unrelated".into(),
                body: "Should stay pending".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("ep01-khach-duong".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();

        let exec: HeadlessExecFn = Arc::new(move |_spec, _timeout| {
            Ok(HeadlessExecOutput {
                status: 0,
                stdout: r#"{"conversation_id":"conv-pinned-12345","response":"Received"}"#.into(),
                stderr: String::new(),
            })
        });
        let summary =
            run_headless_turn_loop(&eng, "bota", &task_chat.id, "ep01-khach-duong", Some(&exec))
                .unwrap();
        assert_eq!(summary.turns, 1);
        assert_eq!(summary.delivered_mail_ids, vec![pinned.id.clone()]);
        assert!(eng.db.is_mail_acked(&pinned.id).unwrap());
        let still_pending = eng.db.get_mail(&unrelated.id).unwrap().unwrap();
        assert_eq!(still_pending.wake_state.as_deref(), Some("pending"));
        assert!(still_pending.acked_at.is_none());
        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn touch_and_exclude_protect_active_in_flight_wakes_and_avoid_dup_spawn() {
        let eng = temp_engine("in_flight_protect");
        let bot = eng
            .create_bot(CreateBotInput {
                host: "TT-PC-2".into(),
                name: "Worker".into(),
                slug: Some("worker".into()),
                purpose: "test".into(),
                template: None,
                agent: Some("omp".into()),
                model: None,
                effort: None,
                role: Some(BotRole::WorkerBot),
                default_cwd: None,
                working_dirs: Vec::new(),
            })
            .unwrap();
        let active_chat = eng
            .db
            .create_thread_chat(&bot.id, "thread", "Active", "omp", Some("bot:worker".into()), Some("item:1"), None)
            .unwrap();
        let stale_chat = eng
            .db
            .create_thread_chat(&bot.id, "thread", "Stale", "omp", Some("bot:worker".into()), Some("item:2"), None)
            .unwrap();
        let bot_home = eng.paths.bot_home(&bot.slug);
        fs::create_dir_all(headless_dir(&bot_home)).unwrap();
        write_lock_info(
            &headless_lock_path(&bot_home, &active_chat.id),
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "omp".into(),
                thread_key: "item:1".into(),
            },
        )
        .unwrap();
        write_lock_info(
            &headless_lock_path(&bot_home, &stale_chat.id),
            &HeadlessLockInfo {
                pid: 999_999_999,
                child_pid: None,
                tern_pane_id: None,
                tern_session_name: None,
                started_at: now_unix_ms(),
                agent: "omp".into(),
                thread_key: "item:2".into(),
            },
        )
        .unwrap();

        let active_ids = list_active_headless_chat_ids(&eng.paths, &[bot.slug.clone()]);
        assert_eq!(active_ids, vec![active_chat.id.clone()]);

        // spawn_headless_turn returns existing live lock PID instead of spawning a duplicate.
        let pid = eng
            .spawn_headless_turn(&bot.slug, &active_chat.id, "item:1")
            .unwrap();
        assert_eq!(pid, std::process::id());

        let m_touch = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "owner".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/worker".into(),
                to_chat_id: Some(stale_chat.id.clone()),
                run_id: None,
                dispatch_id: None,
                item_id: Some(2),
                msg_type: "note".into(),
                subject: "Touch".into(),
                body: "keep alive".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("item:2".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();
        let m_active = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "owner".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/worker".into(),
                to_chat_id: Some(active_chat.id.clone()),
                run_id: None,
                dispatch_id: None,
                item_id: Some(1),
                msg_type: "note".into(),
                subject: "Active".into(),
                body: "still running".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("item:1".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();
        let m_stale = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "owner".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/worker".into(),
                to_chat_id: Some(stale_chat.id.clone()),
                run_id: None,
                dispatch_id: None,
                item_id: Some(2),
                msg_type: "note".into(),
                subject: "Stale".into(),
                body: "lost worker".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("item:2".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();
        let m_null_chat = eng
            .db
            .send_mail(crate::db::mail::NewMailInput {
                from_addr: "owner".into(),
                from_chat_id: None,
                to_addr: "bot:TT-PC-2/worker".into(),
                to_chat_id: None,
                run_id: None,
                dispatch_id: None,
                item_id: None,
                msg_type: "note".into(),
                subject: "Null".into(),
                body: "unassigned stale".into(),
                payload_json: None,
                reply_to_id: None,
                thread_key: Some("home".into()),
                wake_state: Some("pending".into()),
                wake_mode: Some("headless".into()),
                urgency: tern_bot_proto::MailUrgency::Normal,
            })
            .unwrap();

        eng.db
            .claim_pending_wakes(&[
                m_touch.id.clone(),
                m_active.id.clone(),
                m_stale.id.clone(),
                m_null_chat.id.clone(),
            ])
            .unwrap();

        // Backdate leased_at on all four rows beyond the cutoff.
        let old_ts = now_unix_ms() - STALE_IN_FLIGHT_MS - 60_000;
        {
            let conn = eng.db.conn();
            conn.execute("UPDATE mail_messages SET leased_at = ?1", [old_ts])
                .unwrap();
        }

        // Touching refreshes leased_at and protects m_touch from recovery.
        let touched = eng.db.touch_in_flight_wakes(&[m_touch.id.clone()]).unwrap();
        assert_eq!(touched, 1);

        let cutoff = now_unix_ms() - STALE_IN_FLIGHT_MS;
        let recovered = eng
            .db
            .recover_stale_in_flight_wakes(cutoff, MAX_WAKE_ATTEMPTS, &active_ids)
            .unwrap();
        assert_eq!(recovered, 2);

        assert_eq!(
            eng.db.get_mail(&m_touch.id).unwrap().unwrap().wake_state.as_deref(),
            Some("in_flight")
        );
        assert_eq!(
            eng.db.get_mail(&m_active.id).unwrap().unwrap().wake_state.as_deref(),
            Some("in_flight")
        );
        assert_eq!(
            eng.db.get_mail(&m_stale.id).unwrap().unwrap().wake_state.as_deref(),
            Some("pending")
        );
        assert_eq!(
            eng.db.get_mail(&m_null_chat.id).unwrap().unwrap().wake_state.as_deref(),
            Some("pending")
        );

        // Replying clears prior wake_error on the original message.
        eng.db
            .set_mail_wake_state(&m_stale.id, "pending", Some("headless"), Some("headless_timeout: prior"))
            .unwrap();
        eng.db
            .reply_to_mail_with_chat(&m_stale.id, "bot:TT-PC-2/worker", Some(&stale_chat.id), "done")
            .unwrap();
        let after_reply = eng.db.get_mail(&m_stale.id).unwrap().unwrap();
        assert_eq!(after_reply.wake_state.as_deref(), Some("delivered"));
        assert_eq!(after_reply.wake_error, None);
        assert!(after_reply.acked_at.is_some());

        let _ = fs::remove_dir_all(&eng.paths.root);
    }
}
