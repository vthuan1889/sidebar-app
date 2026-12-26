use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use tern_bot_proto::{BotAgent, MailMessageSummary};

use crate::adapters::{AgentLaunchSpec, LaunchOverrides, build_headless_launch_spec};
use crate::engine::LocalEngine;
use crate::paths::{Paths, atomic_write_text, now_unix_ms};
use crate::preamble::materialize_preamble;

pub const MAX_WAKE_ATTEMPTS: u32 = 5;
pub const MAX_HEADLESS_CONCURRENT_PER_BOT: u32 = 3;
pub const DEFAULT_HEADLESS_TIMEOUT_SECS: u64 = 300;
pub const STALE_IN_FLIGHT_MS: i64 = 10 * 60 * 1000;
pub const INLINE_SINGLE_MAX_BYTES: usize = 300;
pub const INLINE_COALESCED_MAX_BYTES: usize = 600;
pub const MAX_POINTER_BYTES: usize = 220;
const MAX_MAIL_FILES: usize = 200;
const MAX_MAIL_FILE_AGE_SECS: u64 = 7 * 24 * 60 * 60;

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

fn truncate_chars(s: &str, max_chars: usize) -> String {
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
    if mail.msg_type == "group_mention"
        && let Some(gid) = mail.from_addr.strip_prefix("group:")
    {
        return format!("tern-bot group post {gid} --from {bot_ref} --text-file -");
    }
    format!("tern-bot mail reply {} --nudge --body-file -", mail.id)
}

fn fit_pointer_line(prefix: &str, subj: &str, suffix: &str) -> String {
    let full = if subj.is_empty() {
        format!("{prefix}] {suffix}")
    } else {
        format!("{prefix} | s='{subj}'] {suffix}")
    };
    if full.len() <= MAX_POINTER_BYTES {
        return full;
    }
    // Drop subject first if needed to strictly respect MAX_POINTER_BYTES.
    let no_subj = format!("{prefix}] {suffix}");
    if no_subj.len() <= MAX_POINTER_BYTES {
        return no_subj;
    }
    let mut cut = no_subj;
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
        let thread = m.thread_key.as_deref().unwrap_or("home");
        let subj = sanitize_ascii_single_line(&m.subject, 28);
        let reply = mail_reply_hint(m, bot_ref);
        if is_safe_inline_single_line(&m.body) {
            let subj_part = if subj.is_empty() {
                String::new()
            } else {
                format!(" | s='{subj}'")
            };
            return format!(
                "[Mail {} from {} | thread={thread}{subj_part}] {} (Reply: {reply})",
                m.id, m.from_addr, m.body
            );
        }
        let prefix = format!("[Mail {} from {} | thread={thread}", m.id, m.from_addr);
        let suffix = format!(
            "Read runtime/mail/{}.md (or: tern-bot mail read {}). Reply: {reply}",
            m.id, m.id
        );
        return fit_pointer_line(&prefix, &subj, &suffix);
    }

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
        return format!(
            "[Coalesced {} mails | thread={thread}] {} (Reply: {})",
            mails.len(),
            parts.join(" | "),
            mail_reply_hint(&mails[mails.len() - 1], bot_ref)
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
        "[Coalesced {} mails | thread={thread} | ids={id_preview}{suffix_more}] Read runtime/mail/{first_id}.md (or: tern-bot mail read {first_id})",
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
    content.push_str(&format!("to: {}\n", mail.to_addr));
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
    Ok(child.id())
}

struct ChatLockGuard {
    path: PathBuf,
}

impl Drop for ChatLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn acquire_chat_lock(bot_home: &Path, chat_id: &str, stale_after: Duration) -> Result<Option<ChatLockGuard>, String> {
    let dir = bot_home.join("runtime").join("headless");
    fs::create_dir_all(&dir).map_err(|e| format!("create runtime/headless dir failed: {e}"))?;
    let lock_path = dir.join(format!("{chat_id}.lock"));
    for attempt in 0..2 {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}:{}", std::process::id(), now_unix_ms());
                return Ok(Some(ChatLockGuard { path: lock_path }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if attempt == 0
                    && let Ok(meta) = fs::metadata(&lock_path)
                    && let Ok(modified) = meta.modified()
                    && modified.elapsed().unwrap_or_default() > stale_after
                {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                return Ok(None);
            }
            Err(e) => return Err(format!("acquire headless lock failed: {e}")),
        }
    }
    Ok(None)
}

fn exec_agent_with_timeout(spec: &AgentLaunchSpec, timeout: Duration) -> Result<HeadlessExecOutput, String> {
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
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = String::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_string(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = String::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(format!(
                        "headless_timeout: agent '{}' exceeded {}s",
                        spec.program,
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("wait headless agent failed: {e}")),
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(HeadlessExecOutput {
        status,
        stdout,
        stderr,
    })
}

pub fn run_headless_turn_loop(
    engine: &LocalEngine,
    slug: &str,
    chat_id: &str,
    thread_key: &str,
    custom_exec: Option<&HeadlessExecFn>,
) -> Result<HeadlessLoopSummary, String> {
    let bot = engine
        .db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    let bot_home = engine.paths.bot_home(&bot.slug);
    let timeout = headless_timeout();
    let Some(_lock) = acquire_chat_lock(&bot_home, chat_id, timeout + Duration::from_secs(60))? else {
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

    loop {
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

        let pending =
            engine
                .db
                .list_pending_wakes(Some(&to_addr), Some(thread_key), MAX_WAKE_ATTEMPTS, 20)?;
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
        let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();

        for m in &claimed {
            let _ = write_mail_file(&bot_home, m);
        }
        let preamble_path = materialize_preamble(&bot_home, &bot)?;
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

        let _ = engine.db.set_chat_status(&chat.id, "working", None);
        let prompt = format_wake_envelope(&claimed, &bot_ref);

        let run_once = |chat_state: &tern_bot_proto::BotChatSummary, new_flag: bool| -> Result<HeadlessExecOutput, String> {
            let spec = build_headless_launch_spec(
                &bot,
                chat_state,
                &bot_home,
                &preamble_path,
                &engine.paths.root,
                &prompt,
                new_flag,
                &LaunchOverrides::default(),
            )?;
            if let Some(exec) = custom_exec {
                exec(&spec, timeout)
            } else {
                exec_agent_with_timeout(&spec, timeout)
            }
        };

        let mut exec_res = run_once(&chat, is_new_session);
        // Stale session recovery: clear provider_session_id and retry once as a fresh session.
        if let Ok(ref out) = exec_res
            && out.status != 0
            && chat.provider_session_id.is_some()
            && is_session_not_found_error(&out.stderr, &out.stdout)
        {
            let replacement = matches!(eff_agent, BotAgent::Omp | BotAgent::Claude)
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
                if let Some(sid) = extract_provider_session_id(&eff_agent, &out.stdout) {
                    let _ = engine.db.set_chat_provider_session_id(&chat.id, Some(&sid));
                    summary.provider_session_id = Some(sid);
                } else {
                    summary.provider_session_id = chat.provider_session_id.clone();
                }
                let preview = extract_assistant_preview(&eff_agent, &out.stdout);
                let _ = engine.db.set_chat_status(&chat.id, "open", preview.as_deref());
                let ack = claimed.iter().all(|m| m.msg_type != "worker_done");
                let _ = engine
                    .db
                    .mark_wakes_delivered(&claimed_ids, &delivery_tag, ack);
                summary.turns += 1;
                summary.delivered_mail_ids.extend(claimed_ids);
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
                    .requeue_or_fail_wakes(&claimed_ids, &err, MAX_WAKE_ATTEMPTS);
                let _ = engine.db.set_chat_status(&chat.id, "open", None);
                summary.stopped_reason = err;
                break;
            }
            Err(err) => {
                let _ = engine
                    .db
                    .requeue_or_fail_wakes(&claimed_ids, &err, MAX_WAKE_ATTEMPTS);
                let _ = engine.db.set_chat_status(&chat.id, "open", None);
                summary.stopped_reason = err;
                break;
            }
        }
    }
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
        let _ = fs::remove_dir_all(&eng.paths.root);
    }
}
