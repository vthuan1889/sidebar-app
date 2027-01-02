use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tern_bot_proto::{
    AgentModelProfile, AutomationExecConfig, AutomationSummary, BotAgent,
    BotChatSummary, BotRef, BotRole, BotSummary, CreateBotInput, DispatchSummary,
    MailUrgency, ResolvedAutomationExecConfig, RpcRequest, RpcResponse, RunSummary,
    UiCommandOp, WorkItemLink, WorkItemStatus, is_valid_slug, resolve_automation_exec_config,
    slugify,
};

use crate::adapters::{LaunchOverrides, build_launch_spec_with_overrides, build_worker_launch_spec};
use crate::db::Db;
use crate::db::automations::{NewAutomationInput, UpdateAutomationInput};
use crate::db::bots::{BotRecord, pick_avatar_color};
use crate::db::items::{NewItemInput, ReassignTarget, UpdateItemInput};
use crate::db::mail::NewMailInput;
use crate::db::orch::{NewDispatchInput, NewTaskInput};
use crate::home::{
    allocate_bot_home, assert_bot_home_present, find_template, first_soul_purpose, list_skills,
    memory_add, memory_forget, memory_undo, read_home_files, sync_skill_links, write_home_file,
};
use crate::paths::{Paths, atomic_write_text, local_host_name, now_unix_ms};
use crate::preamble::{SHELL_QUOTING, materialize_preamble};
use crate::scheduler::compute_initial_next_run;
use crate::{cron, worktree};

pub struct LocalEngine {
    pub paths: Paths,
    pub db: Db,
    host_name: RwLock<String>,
    headless_spawner: Mutex<Option<crate::headless::HeadlessSpawnerFn>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BotHomeFilesPayload {
    pub bot_ref: String,
    pub home_dir: String,
    pub soul: String,
    pub memory: String,
    pub skills: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OpenChatPrepared {
    pub chat: BotChatSummary,
    pub op: UiCommandOp,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkerStartPrepared {
    pub dispatch: DispatchSummary,
    pub op: UiCommandOp,
    pub prompt_file: String,
    pub initial_prompt: String,
    pub reuse_pane_id: Option<u64>,
}

impl LocalEngine {
    pub fn open(paths: Paths) -> Result<Self, String> {
        paths
            .ensure_base_dirs()
            .map_err(|e| format!("ensure dirs failed: {e}"))?;
        let db = Db::open(&paths.db_path())?;
        Ok(Self {
            paths,
            db,
            host_name: RwLock::new(local_host_name()),
            headless_spawner: Mutex::new(None),
        })
    }

    pub fn open_in_memory(paths: Paths) -> Result<Self, String> {
        paths
            .ensure_base_dirs()
            .map_err(|e| format!("ensure dirs failed: {e}"))?;
        let db = Db::open_in_memory()?;
        Ok(Self {
            paths,
            db,
            host_name: RwLock::new(local_host_name()),
            headless_spawner: Mutex::new(None),
        })
    }

    pub fn set_headless_spawner(&self, spawner: Option<crate::headless::HeadlessSpawnerFn>) {
        *self.headless_spawner.lock().unwrap() = spawner;
    }

    pub fn spawn_headless_turn(
        &self,
        slug: &str,
        chat_id: &str,
        thread_key: &str,
    ) -> Result<u32, String> {
        let custom = self.headless_spawner.lock().unwrap().clone();
        if let Some(f) = custom {
            return f(slug, chat_id, thread_key);
        }
        if let Some(lock) = crate::headless::read_lock_info(&self.paths.bot_home(slug), chat_id)
            && crate::headless::is_pid_alive(lock.pid)
        {
            return Ok(lock.pid);
        }
        crate::headless::spawn_detached_headless_turn(&self.paths, slug, chat_id, thread_key)
    }

    pub fn local_host_name(&self) -> String {
        self.host_name.read().unwrap().clone()
    }

    pub fn normalize_local_bot_addr(&self, addr: &str) -> String {
        let trimmed = addr.trim();
        if let Some(slug) = trimmed.strip_prefix("bot:local/") {
            return format!("bot:{}/{}", self.local_host_name(), slug);
        }
        trimmed.to_string()
    }

    pub fn resolve_and_validate_mail_target(&self, raw_to: &str) -> Result<String, String> {
        let trimmed = raw_to.trim();
        if trimmed.is_empty() {
            return Err("invalid_recipient: empty recipient address".into());
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("auto:") || lower.starts_with("group:") || lower.starts_with("item:") {
            return Err(format!(
                "invalid_recipient: cannot send mail to '{trimmed}' (system sender is not a mailbox)"
            ));
        }
        if matches!(lower.as_str(), "owner" | "coordinator" | "worker")
            || lower.starts_with("owner:")
        {
            return Ok(trimmed.to_string());
        }
        if lower.starts_with("dispatch:") {
            let rest = trimmed[9..].trim();
            if rest.is_empty() {
                return Err("invalid_recipient: empty dispatch id".into());
            }
            return Ok(format!("dispatch:{rest}"));
        }

        let local_host = self.local_host_name();
        let (host_raw, slug_raw) = if lower.starts_with("bot:") {
            let rest = trimmed[4..].trim();
            if let Some((h, s)) = rest.split_once('/') {
                (h.trim(), s.trim())
            } else {
                (local_host.as_str(), rest)
            }
        } else if let Some((h, s)) = trimmed.split_once('/') {
            (h.trim(), s.trim())
        } else {
            if is_valid_slug(trimmed) && self.db.get_bot_by_slug(trimmed)?.is_some() {
                return Ok(format!("bot:{local_host}/{trimmed}"));
            }
            return Err(format!(
                "invalid_recipient: unknown target '{trimmed}' (use 'bot:<host>/<slug>' or 'dispatch:<id>')"
            ));
        };

        if host_raw.is_empty() {
            return Err(format!(
                "invalid_recipient: missing host in target '{trimmed}'"
            ));
        }
        if !is_valid_slug(slug_raw) {
            return Err(format!(
                "invalid_recipient: invalid bot slug '{slug_raw}'"
            ));
        }
        let resolved_host = if host_raw.eq_ignore_ascii_case("local") {
            local_host.as_str()
        } else {
            host_raw
        };
        if resolved_host.eq_ignore_ascii_case(&local_host)
            && self.db.get_bot_by_slug(slug_raw)?.is_none()
        {
            return Err(format!(
                "bot_not_found: target bot '{resolved_host}/{slug_raw}' does not exist"
            ));
        }
        Ok(format!("bot:{resolved_host}/{slug_raw}"))
    }

    pub fn validate_replyable_sender(from_addr: &str) -> Result<(), String> {
        let lower = from_addr.trim().to_ascii_lowercase();
        if lower.starts_with("auto:") {
            return Err(format!(
                "invalid_reply_target: cannot reply to automation '{from_addr}'; report with 'tern-bot auto report --run <run-id> --status succeeded --summary ...'"
            ));
        }
        if lower.starts_with("group:") {
            return Err(format!(
                "invalid_reply_target: cannot mail-reply to group '{from_addr}'; post with 'tern-bot group post <group-id> --from <bot> --text-file -'"
            ));
        }
        if lower.starts_with("item:") {
            return Err(format!(
                "invalid_reply_target: cannot mail-reply to item '{from_addr}'; comment with 'tern-bot item comment <id> --text ...'"
            ));
        }
        Ok(())
    }

    pub fn normalize_from_addr(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.contains(':')
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "owner" | "coordinator" | "worker"
            )
        {
            return self.normalize_local_bot_addr(trimmed);
        }
        if self.db.get_bot_by_slug(trimmed).ok().flatten().is_some() {
            return format!("bot:{}/{trimmed}", self.local_host_name());
        }
        trimmed.to_string()
    }

    pub const MAX_IMMEDIATE_BOT_HOPS_WINDOW: usize = 3;
    pub const IMMEDIATE_LOOP_WINDOW_MS: i64 = 120_000;

    pub fn resolve_mail_urgency(
        params: &Value,
        default_when_unspecified: bool,
        default_active_urgency: MailUrgency,
    ) -> Result<MailUrgency, String> {
        let raw_wake_mode = params
            .get("wake_mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_urgency = params
            .get("urgency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let parsed_urgency = match raw_urgency {
            Some(s) => Some(MailUrgency::from_str_strict(s)?),
            None => None,
        };
        let flag_interrupt = params.get("interrupt").and_then(Value::as_bool) == Some(true);
        let flag_urgent = params.get("urgent").and_then(Value::as_bool) == Some(true)
            || params.get("wake_now").and_then(Value::as_bool) == Some(true);
        let explicit_passive = params.get("no_wake").and_then(Value::as_bool) == Some(true)
            || raw_wake_mode.is_some_and(|m| m.eq_ignore_ascii_case("passive"))
            || parsed_urgency.is_some_and(MailUrgency::is_passive);
        let explicit_high = flag_interrupt
            || flag_urgent
            || parsed_urgency.is_some_and(MailUrgency::wakes_when_working);
        if explicit_passive && explicit_high {
            return Err(
                "invalid_params: cannot combine passive/--no-wake with --urgent/--interrupt".into(),
            );
        }
        if let Some(u) = parsed_urgency {
            return Ok(u);
        }
        if flag_interrupt {
            return Ok(MailUrgency::Interrupt);
        }
        if flag_urgent {
            return Ok(MailUrgency::Immediate);
        }
        if Self::resolve_mail_wake_requested(params, default_when_unspecified) {
            Ok(default_active_urgency)
        } else {
            Ok(MailUrgency::Passive)
        }
    }

    pub fn apply_immediate_loop_guard(
        &self,
        from: &str,
        to: &str,
        thread_key: &str,
        urgency: MailUrgency,
    ) -> (MailUrgency, bool) {
        if !urgency.wakes_when_working() {
            return (urgency, false);
        }
        let from_low = from.trim().to_ascii_lowercase();
        let to_low = to.trim().to_ascii_lowercase();
        if !from_low.starts_with("bot:") || !to_low.starts_with("bot:") {
            return (urgency, false);
        }
        let since_ms = now_unix_ms().saturating_sub(Self::IMMEDIATE_LOOP_WINDOW_MS);
        let count = self
            .db
            .count_recent_immediate_mails_in_thread(thread_key, since_ms)
            .unwrap_or(0);
        if count >= Self::MAX_IMMEDIATE_BOT_HOPS_WINDOW {
            (MailUrgency::Normal, true)
        } else {
            (urgency, false)
        }
    }

    pub fn resolve_mail_wake_requested(params: &Value, default_when_unspecified: bool) -> bool {
        if params.get("no_wake").and_then(Value::as_bool) == Some(true) {
            return false;
        }
        let raw_mode = params
            .get("wake_mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if raw_mode.is_some_and(|m| m.eq_ignore_ascii_case("passive")) {
            return false;
        }
        match params.get("nudge").and_then(Value::as_bool) {
            Some(true) => true,
            Some(false) => {
                // Legacy CLIs (pre-wake-by-default) send `{"nudge": false, "wake_mode": "auto"}`
                // without `no_wake` or `wake_mode="passive"`. Treat explicit active wake_mode
                // without `no_wake: true` as wake-requested; raw RPC `{"nudge": false}` (no
                // wake_mode) or `wake_mode="relay_only"` stays passive.
                raw_mode.is_some_and(|m| {
                    !m.eq_ignore_ascii_case("passive") && !m.eq_ignore_ascii_case("relay_only")
                })
            }
            None => default_when_unspecified,
        }
    }

    pub fn probe_binary_build_id_with_timeout(bin: &Path, timeout: Duration) -> Option<String> {
        let mut cmd = Command::new(bin);
        cmd.arg("build-id")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().ok()?;
        let stdout_pipe = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = stdout_pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt;
                            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                            let _ = Command::new("taskkill")
                                .args(["/T", "/F", "/PID", &child.id().to_string()])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .creation_flags(CREATE_NO_WINDOW)
                                .status();
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        drop(reader);
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    drop(reader);
                    return None;
                }
            }
        };
        let buf = reader.join().ok()?;
        if !status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&buf);
        let trimmed = s.trim();
        crate::version::parse_build_id(trimmed)
            .or_else(|| (!trimmed.is_empty()).then(|| trimmed.to_string()))
    }

    pub fn detect_disk_binary_build_id(paths: &Paths) -> Option<String> {
        type DiskCacheEntry = (u64, Option<SystemTime>, Option<String>);
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, DiskCacheEntry>>> = OnceLock::new();
        let bin_name = if cfg!(windows) {
            "tern-bot.exe"
        } else {
            "tern-bot"
        };
        let preferred = paths.root.join("bin").join(bin_name);
        let bin = if preferred.is_file() {
            preferred
        } else {
            let exe = std::env::current_exe().ok()?;
            if !exe.is_file() {
                return None;
            }
            exe
        };
        let meta = fs::metadata(&bin).ok()?;
        let len = meta.len();
        let mtime = meta.modified().ok();
        let mutex = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(guard) = mutex.lock()
            && let Some((clen, cmtime, cval)) = guard.get(&bin)
            && *clen == len
            && *cmtime == mtime
        {
            return cval.clone();
        }
        let parsed = Self::probe_binary_build_id_with_timeout(&bin, Duration::from_secs(3));
        if let Ok(mut guard) = mutex.lock() {
            guard.insert(bin, (len, mtime, parsed.clone()));
        }
        parsed
    }

    fn build_ping_payload(&self) -> Value {
        let pstat = crate::remote_install::detect_local_installed_plugin_status();
        let pending_wakes_count = self
            .db
            .count_all_pending_wakes(crate::headless::MAX_WAKE_ATTEMPTS)
            .unwrap_or(0);
        let disk_build_id = Self::detect_disk_binary_build_id(&self.paths);
        json!({
            "ok": true,
            "host": self.local_host_name(),
            "version": crate::version::PKG_VERSION,
            "build_id": crate::version::BUILD_ID,
            "disk_build_id": disk_build_id,
            "os": crate::version::TARGET_OS,
            "arch": crate::version::TARGET_ARCH,
            "plugin_version": pstat.installed_stamp,
            "has_tern": pstat.has_tern,
            "plugin_linked": pstat.plugin_linked,
            "pending_wakes_count": pending_wakes_count,
        })
    }

    pub fn set_local_host_name(&self, name: &str) {
        let trimmed = name.trim();
        if !trimmed.is_empty() && trimmed != "local" {
            *self.host_name.write().unwrap() = trimmed.to_string();
        }
    }

    pub fn list_bots(&self) -> Result<Vec<BotSummary>, String> {
        let mut bots = self.db.list_bots_summary()?;
        let cur_host = self.local_host_name();
        let mail_badges = self.db.count_mail_badges_by_bot().unwrap_or_default();
        for b in &mut bots {
            if b.host_name == "local" && cur_host != "local" {
                b.host_name = cur_host.clone();
            }
            let primary_key = format!("bot:{}/{}", b.host_name, b.slug).to_ascii_lowercase();
            let (mut unread, mut failed) = mail_badges.get(&primary_key).copied().unwrap_or((0, 0));
            if !b.host_name.eq_ignore_ascii_case("local") {
                let alias_key = format!("bot:local/{}", b.slug).to_ascii_lowercase();
                if let Some((au, af)) = mail_badges.get(&alias_key).copied() {
                    unread = unread.saturating_add(au);
                    failed = failed.saturating_add(af);
                }
            }
            b.unread_mail_count = unread;
            b.failed_mail_count = failed;
            let bot_home = self.paths.bot_home(&b.slug);
            b.home_dir = Some(bot_home.to_string_lossy().to_string());
            let mut next_dirs = b.working_dirs.clone();
            if let Some(added) = crate::home::diff_new_working_dirs_from_soul(&bot_home) {
                next_dirs.extend(added);
            }
            let normalized = crate::paths::normalize_working_dirs(&next_dirs, &bot_home);
            if normalized != b.working_dirs {
                let _ = self.db.set_bot_working_dirs(&b.slug, normalized.clone());
                b.working_dirs = normalized;
            }
            for c in &mut b.chats {
                if c.tern_pane_id.is_none() {
                    crate::headless::inspect_and_heal_headless_chat(&self.db, &bot_home, c);
                }
            }
        }
        Ok(bots)
    }

    pub fn create_bot(&self, input: CreateBotInput) -> Result<BotSummary, String> {
        let display_name = input.name.trim();
        if display_name.is_empty() {
            return Err("missing_name: bot name cannot be empty".into());
        }
        let base_slug = match &input.slug {
            Some(s) if !s.trim().is_empty() => {
                let s = s.trim().to_string();
                if !is_valid_slug(&s) {
                    return Err(format!("invalid_slug: '{s}'"));
                }
                s
            }
            _ => slugify(display_name),
        };
        let slug = self.pick_free_slug(&base_slug)?;
        let tpl = find_template(input.template.as_deref());
        let role = input.role.unwrap_or(tpl.role);
        let agent = input
            .agent
            .as_deref()
            .map(BotAgent::from_str_lossy)
            .unwrap_or_default()
            .as_str()
            .to_string();
        let purpose = if input.purpose.trim().is_empty() {
            tpl.default_purpose.to_string()
        } else {
            input.purpose.trim().to_string()
        };
        let host_name = if input.host.trim().is_empty() || input.host.trim() == "local" {
            self.local_host_name()
        } else {
            input.host.trim().to_string()
        };
        let now = now_unix_ms();
        let raw_dirs: Vec<String> = if !input.working_dirs.is_empty() {
            input.working_dirs.clone()
        } else {
            input
                .default_cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_string()])
                .unwrap_or_default()
        };
        let norm_dirs = crate::paths::normalize_working_dirs(&raw_dirs, &self.paths.bot_home(&slug));
        let rec = BotRecord {
            id: format!("bot_{}", uuid::Uuid::new_v4().simple()),
            slug: slug.clone(),
            name: display_name.to_string(),
            host_name,
            agent,
            model: input.model.clone().filter(|s| !s.trim().is_empty()),
            effort: input.effort.clone().filter(|s| !s.trim().is_empty()),
            automation_config: AutomationExecConfig::default(),
            role,
            purpose,
            paused: false,
            default_cwd: norm_dirs.first().cloned(),
            working_dirs: norm_dirs,
            avatar_color: pick_avatar_color(&slug).to_string(),
            home_chat_id: None,
            created_at: now,
            updated_at: now,
        };

        let home_dir = allocate_bot_home(
            &self.paths.bots_root(),
            &rec,
            input.template.as_deref(),
        )?;
        if let Err(err) = self.db.insert_bot(&rec) {
            let _ = std::fs::remove_dir_all(&home_dir);
            return Err(err);
        }
        let _ = self.db.ensure_home_chat(&rec)?;
        let _ = materialize_preamble(&home_dir, &rec);
        crate::home::seed_soul_working_dirs_state(&home_dir);

        self.show_bot(&slug)?
            .ok_or_else(|| "bot_missing_after_create".into())
    }

    fn pick_free_slug(&self, base: &str) -> Result<String, String> {
        let bots_root = self.paths.bots_root();
        let mut candidate = base.to_string();
        let mut n = 2usize;
        while self.db.get_bot_by_slug(&candidate)?.is_some() || bots_root.join(&candidate).exists() {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        Ok(candidate)
    }

    pub fn show_bot(&self, slug: &str) -> Result<Option<BotSummary>, String> {
        let all = self.list_bots()?;
        Ok(all.into_iter().find(|b| b.slug == slug))
    }

    pub fn read_home(&self, slug: &str) -> Result<BotHomeFilesPayload, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let home_dir = self.paths.bot_home(&rec.slug);
        let (soul, memory) = read_home_files(&home_dir);
        let skills = list_skills(&home_dir);
        Ok(BotHomeFilesPayload {
            bot_ref: format!("{}/{}", self.resolved_host(&rec), rec.slug),
            home_dir: home_dir.to_string_lossy().to_string(),
            soul,
            memory,
            skills,
        })
    }

    pub fn write_home(&self, slug: &str, file: &str, content: &str) -> Result<BotHomeFilesPayload, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let home_dir = self.paths.bot_home(&rec.slug);
        let is_memory = matches!(
            file.trim().to_ascii_uppercase().as_str(),
            "MEMORY" | "MEMORY.MD"
        );
        let before_memory = if is_memory {
            fs::read_to_string(home_dir.join("MEMORY.md")).ok()
        } else {
            None
        };
        let is_soul = file.to_ascii_uppercase().contains("SOUL");
        if is_soul && home_dir.join("SOUL.md").is_file() {
            crate::home::seed_soul_working_dirs_state(&home_dir);
        }
        write_home_file(&home_dir, file, content)?;
        if let Some(before) = before_memory
            && before != content
        {
            self.db.record_memory_change(
                &rec.id,
                "edit",
                &before,
                content,
                "Edited by owner",
            )?;
        }
        if is_soul {
            let p = first_soul_purpose(content);
            if !p.is_empty() {
                let _ = self
                    .db
                    .update_bot_fields(&rec.slug, None, None, None, Some(&p), None);
            }
            if let Some(added) = crate::home::diff_new_working_dirs_from_soul(&home_dir) {
                let mut merged = rec.working_dirs.clone();
                merged.extend(added);
                let normalized = crate::paths::normalize_working_dirs(&merged, &home_dir);
                if normalized != rec.working_dirs {
                    let _ = self.db.set_bot_working_dirs(&rec.slug, normalized);
                }
            }
        }
        let updated = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let _ = materialize_preamble(&home_dir, &updated);
        self.read_home(slug)
    }

    fn is_generic_chat_tab_title(title: &str) -> bool {
        let lower = title.trim().to_ascii_lowercase();
        matches!(lower.as_str(), "" | "new task chat" | "chat" | "home")
    }

    fn non_generic_tab_title(title: Option<&str>) -> Option<String> {
        title
            .map(str::trim)
            .filter(|s| !Self::is_generic_chat_tab_title(s))
            .map(ToString::to_string)
    }

    pub fn prepare_open_chat(
        &self,
        slug: &str,
        chat_id: Option<&str>,
        new_chat: bool,
        title: Option<&str>,
        initial_prompt: Option<String>,
        focus: bool,
    ) -> Result<OpenChatPrepared, String> {
        self.prepare_open_chat_with_options(
            slug,
            chat_id,
            new_chat,
            "task",
            title,
            initial_prompt,
            focus,
            LaunchOverrides::default(),
            title.map(ToString::to_string),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_open_chat_with_options(
        &self,
        slug: &str,
        chat_id: Option<&str>,
        new_chat: bool,
        chat_kind: &str,
        title: Option<&str>,
        initial_prompt: Option<String>,
        focus: bool,
        mut overrides: LaunchOverrides,
        tab_title: Option<String>,
    ) -> Result<OpenChatPrepared, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let override_agent = overrides
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut chat = if new_chat {
            let eff_new_agent = override_agent.unwrap_or(&rec.agent);
            let t = title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("New Task Chat");
            let kind = if chat_kind.trim().is_empty() {
                "task"
            } else {
                chat_kind.trim()
            };
            self.db.create_chat(
                &rec.id,
                kind,
                t,
                eff_new_agent,
                Some(format!("bot:{}", rec.slug)),
            )?
        } else if let Some(cid) = chat_id {
            self.db
                .get_chat(cid)?
                .ok_or_else(|| format!("chat_not_found: '{cid}'"))?
        } else {
            self.db.ensure_home_chat(&rec)?
        };
        let eff_agent = override_agent
            .or_else(|| {
                let ca = chat.agent.trim();
                (!ca.is_empty()).then_some(ca)
            })
            .unwrap_or(&rec.agent)
            .to_string();
        let eff_agent = eff_agent.as_str();

        if chat.provider_session_id.is_none()
            && matches!(BotAgent::from_str_lossy(eff_agent), BotAgent::Omp | BotAgent::Claude)
        {
            let sid = uuid::Uuid::new_v4().to_string();
            let _ = self.db.set_chat_provider_session_id(&chat.id, Some(&sid));
            chat.provider_session_id = Some(sid);
            overrides.is_new_session = true;
        }

        let home_dir = self.paths.bot_home(&rec.slug);
        let preamble_path = materialize_preamble(&home_dir, &rec)?;
        if chat.tern_pane_id.is_none() {
            // A new pane reads SOUL.md and MEMORY.md from the preamble just written.
            crate::home::record_home_given(&home_dir, &chat.id);
        }
        // [omp-persistent:start]
        let wants_omp_persistent = chat_kind != "automation"
            && BotAgent::from_str_lossy(eff_agent) == BotAgent::Omp
            && overrides.omp_extension_file.is_none();
        if wants_omp_persistent {
            let defaults = self.db.get_automation_defaults().unwrap_or_default();
            let resolved_p = resolve_automation_exec_config(
                &defaults,
                &rec.base_profile(),
                &rec.automation_config,
                &AutomationExecConfig::default(),
            );
            if resolved_p.omp_persistent.enabled == Some(true) {
                let host_name = self.resolved_host(&rec);
                if let Ok(Some(stub)) = crate::omp_persistent::prepare_launch_extension(
                    &self.paths,
                    &format!("chat_{}", chat.id),
                    &resolved_p.omp_persistent,
                    crate::omp_persistent::OmpLaunchContext {
                        host: Some(host_name),
                        bot_slug: Some(rec.slug.clone()),
                        chat_id: Some(chat.id.clone()),
                        auto_start: false,
                        verify_cwd: rec.default_cwd.clone(),
                        ..Default::default()
                    },
                ) {
                    overrides.omp_extension_file = Some(stub);
                }
            }
        }
        // [omp-persistent:end]
        if BotAgent::from_str_lossy(eff_agent) == BotAgent::Omp
            && overrides.omp_mail_extension_file.is_none()
            && let Ok(Some(mail_ext)) = crate::omp_mail_bridge::ensure_extension_path(&self.paths)
        {
            overrides.omp_mail_extension_file = Some(mail_ext);
        }
        let launch = build_launch_spec_with_overrides(
            &rec,
            &chat,
            &home_dir,
            &preamble_path,
            &self.paths.root,
            initial_prompt,
            &overrides,
        );
        let session_name = chat
            .tern_session_name
            .clone()
            .unwrap_or_else(|| format!("bot:{}", rec.slug));
        let host = self.resolved_host(&rec);
        let resolved_tab_title = Self::non_generic_tab_title(tab_title.as_deref()).or_else(|| {
            (chat.kind != "home")
                .then(|| Self::non_generic_tab_title(Some(&chat.title)))
                .flatten()
        });

        Ok(OpenChatPrepared {
            op: UiCommandOp::OpenBotChat {
                host,
                bot_slug: rec.slug.clone(),
                chat_id: chat.id.clone(),
                session_name,
                cwd: launch.cwd,
                program: launch.program,
                args: launch.args,
                env: launch.env,
                use_tern_native_agent: launch.use_tern_native_agent,
                initial_prompt: launch.initial_prompt,
                existing_pane_id: chat.tern_pane_id,
                focus,
                tab_title: resolved_tab_title,
            },
            chat,
        })
    }

    pub fn prepare_promote_headless(
        &self,
        slug: &str,
        chat_id: &str,
        focus: bool,
    ) -> Result<OpenChatPrepared, String> {
        let rec = self
            .db
            .get_bot_by_slug(slug)?
            .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
        let chat = self
            .db
            .get_chat(chat_id)?
            .ok_or_else(|| format!("chat_not_found: '{chat_id}'"))?;
        if chat.bot_id != rec.id {
            return Err(format!(
                "chat_not_found: '{chat_id}' does not belong to '{slug}'"
            ));
        }
        let promoted_tab_title = (chat.kind != "home")
            .then(|| Self::non_generic_tab_title(Some(&chat.title)))
            .flatten();
        if chat.tern_pane_id.is_some() {
            return self.prepare_open_chat_with_options(
                slug,
                Some(chat_id),
                false,
                &chat.kind,
                Some(&chat.title),
                None,
                focus,
                LaunchOverrides::default(),
                promoted_tab_title,
            );
        }
        let home_dir = self.paths.bot_home(&rec.slug);
        if let Some(lock) = crate::headless::read_lock_info(&home_dir, chat_id)
            && crate::headless::is_pid_alive(lock.pid)
        {
            let _ = crate::headless::write_handoff_marker(&home_dir, chat_id);
            let target_session_name = chat
                .tern_session_name
                .clone()
                .unwrap_or_else(|| format!("bot:{}", rec.slug));
            let host = self.resolved_host(&rec);
            if let Some(source_pane_id) = lock.tern_pane_id {
                let source_session_name = lock
                    .tern_session_name
                    .unwrap_or_else(|| format!("hl:{}", rec.slug));
                return Ok(OpenChatPrepared {
                    op: UiCommandOp::PromoteHeadlessPane {
                        host,
                        bot_slug: rec.slug.clone(),
                        chat_id: chat.id.clone(),
                        source_pane_id,
                        source_session_name,
                        target_session_name,
                        focus,
                        tab_title: promoted_tab_title,
                    },
                    chat,
                });
            }
            let exe = crate::headless::resolve_tern_bot_exe()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| "tern-bot".to_string());
            let mut env = std::collections::HashMap::new();
            env.insert("TERN_BOT_ID".into(), rec.id.clone());
            env.insert("TERN_BOT_SLUG".into(), rec.slug.clone());
            env.insert("TERN_BOT_HOST".into(), host.clone());
            env.insert(
                "TERN_BOT_HOME".into(),
                home_dir.to_string_lossy().to_string(),
            );
            env.insert("TERN_BOT_CHAT_ID".into(), chat.id.clone());
            env.insert(
                "TERN_BOT_DATA_DIR".into(),
                self.paths.root.to_string_lossy().to_string(),
            );
            return Ok(OpenChatPrepared {
                op: UiCommandOp::OpenBotChat {
                    host,
                    bot_slug: rec.slug.clone(),
                    chat_id: chat.id.clone(),
                    session_name: target_session_name,
                    cwd: home_dir.to_string_lossy().to_string(),
                    program: exe,
                    args: vec![
                        "--data-dir".into(),
                        self.paths.root.to_string_lossy().to_string(),
                        "headless-attach".into(),
                        "--slug".into(),
                        rec.slug.clone(),
                        "--chat".into(),
                        chat.id.clone(),
                    ],
                    env,
                    use_tern_native_agent: false,
                    initial_prompt: None,
                    existing_pane_id: None,
                    focus,
                    tab_title: promoted_tab_title,
                },
                chat,
            });
        }
        self.prepare_open_chat_with_options(
            slug,
            Some(chat_id),
            false,
            &chat.kind,
            Some(&chat.title),
            None,
            focus,
            LaunchOverrides::default(),
            promoted_tab_title,
        )
    }

    pub fn write_omp_swarm_config_overlay(
        &self,
        bot_slug: &str,
        arun_id: &str,
        worker_model: Option<&str>,
        worker_effort: Option<&str>,
    ) -> Result<Option<PathBuf>, String> {
        let model = worker_model.map(str::trim).filter(|s| !s.is_empty());
        let effort = worker_effort.map(str::trim).filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("auto")
                && !s.eq_ignore_ascii_case("default")
                && !s.eq_ignore_ascii_case("inherit")
        });
        if model.is_none() && effort.is_none() {
            return Ok(None);
        }
        let runtime_dir = self.paths.bot_home(bot_slug).join("runtime");
        fs::create_dir_all(&runtime_dir)
            .map_err(|e| format!("create runtime dir failed: {e}"))?;
        let cfg_path = runtime_dir.join(format!("omp-auto-{arun_id}.yml"));

        let mut lines = Vec::new();
        if let Some(m) = model {
            let selector = if let Some(e) = effort {
                format!("{m}:{e}")
            } else {
                m.to_string()
            };
            let quoted = serde_json::to_string(&selector).unwrap_or_else(|_| format!("\"{selector}\""));
            lines.push("modelRoles:".to_string());
            lines.push(format!("  task: {quoted}"));
            lines.push(format!("  fast_worker: {quoted}"));
            lines.push(format!("  good_worker: {quoted}"));
            lines.push("task:".to_string());
            lines.push("  batch: true".to_string());
            if let Some(e) = effort
                && matches!(
                    e.to_ascii_lowercase().as_str(),
                    "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
            {
                let eq = serde_json::to_string(&e.to_ascii_lowercase()).unwrap();
                lines.push(format!("  maxEffort: {eq}"));
            }
            lines.push("  agentModelOverrides:".to_string());
            for role in ["task", "scout", "sonic", "reviewer", "security-reviewer"] {
                lines.push(format!("    {role}: {quoted}"));
            }
        } else if let Some(e) = effort
            && matches!(
                e.to_ascii_lowercase().as_str(),
                "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        {
            let eq = serde_json::to_string(&e.to_ascii_lowercase()).unwrap();
            lines.push("task:".to_string());
            lines.push("  batch: true".to_string());
            lines.push(format!("  maxEffort: {eq}"));
        }

        if lines.is_empty() {
            return Ok(None);
        }
        let content = format!("{}\n", lines.join("\n"));
        atomic_write_text(&cfg_path, &content, false)
            .map_err(|e| format!("write omp swarm overlay failed: {e}"))?;
        Ok(Some(cfg_path))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn write_automation_prompt_file(
        &self,
        bot: &BotRecord,
        auto: &AutomationSummary,
        arun_id: &str,
        chat_id: &str,
        orch_run_id: Option<&str>,
        resolved: &ResolvedAutomationExecConfig,
        body: &str,
    ) -> Result<(PathBuf, String), String> {
        let prompts_dir = self.paths.bot_home(&bot.slug).join("runtime").join("prompts");
        fs::create_dir_all(&prompts_dir)
            .map_err(|e| format!("create prompts dir failed: {e}"))?;
        let prompt_path = prompts_dir.join(format!("auto-{arun_id}.md"));
        let bot_ref = format!("{}/{}", self.resolved_host(bot), bot.slug);
        let coord_desc = format!(
            "{} / model: {} / effort: {}",
            resolved.coordinator.agent,
            resolved.coordinator.model.as_deref().unwrap_or("default"),
            resolved.coordinator.effort.as_deref().unwrap_or("default")
        );
        let worker_desc = format!(
            "{} / model: {} / effort: {}",
            resolved.worker.agent,
            resolved.worker.model.as_deref().unwrap_or("default"),
            resolved.worker.effort.as_deref().unwrap_or("default")
        );

        let swarm_section = if resolved.swarm_enabled
            && let Some(rid) = orch_run_id
        {
            format!(
                "## Swarm Orchestration Rules (Keep Main Chat Clean)\n\n\
                 - This dedicated session is the **Coordinator Main Chat**. Keep your context focused on planning, delegation, supervision, and final synthesis.\n\
                 - **Do NOT execute heavy file edits, long test runs, or deep repo scans directly in this main chat** whenever subtasks can be delegated.\n\
                 - Break the automation objective into independent subtasks and **swarm parallel subagent workers** under Orchestration Run `{rid}`:\n\
                   1. Create tasks: `tern-bot task create --run {rid} --title '<short title>' --spec '<detailed subtask spec>' --repo '<repo_path>' --json`\n\
                   2. Start each worker (workers automatically inherit Subagent profile `{worker_desc}`): `tern-bot worker start --run {rid} --task <task_id> --json` (or `--spec '...'` directly).\n\
                   3. Wait for worker completions/questions without spamming polls: `tern-bot mail check --to bot:{bot_ref} --types question,worker_done --wait --timeout-ms 60000 --json`.\n\
                   4. Answer blocking questions: `tern-bot mail reply --id <msg_id> --body '<decision>' --json`.\n\
                   5. Release settled workers: `tern-bot worker release --dispatch <dispatch_id> --json`.\n\
                   6. Close the run when all tasks are done: `tern-bot run complete {rid} --status completed --json`.\n\
                 - Record the final concise outcome with: `tern-bot auto report --run-id {arun_id} --status succeeded --summary '<concise summary>' --json`.\n\
                 - Put text you pass as a flag value in single quotes: in double quotes the shell first runs any $(command) or `command` in it. In single quotes, {SHELL_QUOTING}.\n\n"
            )
        } else {
            format!(
                "## Execution Notes\n\n\
                 - Swarm delegation is disabled for this automation; execute directly in this isolated chat session.\n\
                 - When finished, record your final concise outcome with: `tern-bot auto report --run-id {arun_id} --status succeeded --summary '<concise summary>' --json`.\n\n"
            )
        };

        // [omp-persistent:start]
        let persistent_section = if resolved.coordinator.agent.eq_ignore_ascii_case("omp") {
            crate::omp_persistent::render_prompt_section(&resolved.omp_persistent, false)
        } else {
            String::new()
        };
        // [omp-persistent:end]

        let file_content = format!(
            "# Automation Run: {}\n\n\
             - Automation ID: `{}`\n\
             - Automation Run ID: `{arun_id}`\n\
             - Bot: `{bot_ref}`\n\
             - Dedicated Chat ID: `{chat_id}`\n\
             - Orchestration Run ID: `{}`\n\
             - Coordinator Profile: `{coord_desc}`\n\
             - Subagent Swarm Profile: `{worker_desc}`\n\n\
             {persistent_section}\
             {swarm_section}\
             ## Automation Objective & Prompt\n\n\
             {body}\n",
            auto.name,
            auto.id,
            orch_run_id.unwrap_or("none"),
        );

        atomic_write_text(&prompt_path, &file_content, false)
            .map_err(|e| format!("write automation prompt file failed: {e}"))?;

        let safe_name: String = auto
            .name
            .chars()
            .map(|c| match c {
                '\r' | '\n' | '\t' | '`' | '$' | '\'' | '"' => ' ',
                _ => c,
            })
            .collect();
        let path_clean = prompt_path.to_string_lossy().replace('\'', "");
        let initial_prompt = if let Some(rid) = orch_run_id.filter(|_| resolved.swarm_enabled) {
            format!(
                "Read {path_clean} and coordinate automation {safe_name} (arun {arun_id}, orch run {rid}) by swarming subagents via tern-bot."
            )
        } else {
            format!(
                "Read {path_clean} and execute automation {safe_name} (arun {arun_id})."
            )
        };
        Ok((prompt_path, initial_prompt))
    }

    pub fn resolve_worker_exec_profile(
        &self,
        run: &RunSummary,
        bot: &BotRecord,
        task_agent: Option<&str>,
        explicit_agent: Option<&str>,
        explicit_model: Option<&str>,
        explicit_effort: Option<&str>,
    ) -> Result<(String, Option<String>, Option<String>), String> {
        let global = self.db.get_automation_defaults()?;
        let clean = |v: Option<&str>| {
            v.map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && !s.eq_ignore_ascii_case("inherit")
                        && !s.eq_ignore_ascii_case("default")
                })
                .map(ToString::to_string)
        };
        let clean_eff = |v: Option<&str>| {
            clean(v).and_then(|e| {
                if e.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(e.to_ascii_lowercase())
                }
            })
        };

        let run_prof = AgentModelProfile {
            agent: clean(run.worker_agent.as_deref()),
            model: clean(run.worker_model.as_deref()),
            effort: clean_eff(run.worker_effort.as_deref()),
        };
        let bot_resolved = resolve_automation_exec_config(
            &global,
            &bot.base_profile(),
            &bot.automation_config,
            &AutomationExecConfig::default(),
        );
        let exp_prof = AgentModelProfile {
            agent: clean(explicit_agent).or_else(|| clean(task_agent)),
            model: clean(explicit_model),
            effort: clean_eff(explicit_effort),
        };
        let bot_worker_prof = AgentModelProfile {
            agent: Some(bot_resolved.worker.agent.clone()),
            model: bot_resolved.worker.model.clone(),
            effort: bot_resolved.worker.effort.clone(),
        };

        // Priority: explicit param/task -> run worker profile -> bot/global worker profile -> bot base agent.
        let winning_agent = exp_prof
            .agent
            .clone()
            .or_else(|| run_prof.agent.clone())
            .or_else(|| bot_worker_prof.agent.clone())
            .unwrap_or_else(|| bot.agent.clone())
            .to_ascii_lowercase();

        let layers = [exp_prof, run_prof, bot_worker_prof];
        let mut model = None;
        let mut effort = None;
        for layer in &layers {
            if let Some(la) = &layer.agent
                && !la.eq_ignore_ascii_case(&winning_agent)
            {
                break;
            }
            if model.is_none() {
                model = layer.model.clone();
            }
            if effort.is_none() {
                effort = layer.effort.clone();
            }
        }
        Ok((winning_agent, model, effort))
    }

    pub fn delete_bot(&self, slug: &str, delete_folder: bool) -> Result<bool, String> {
        let deleted = self.db.delete_bot(slug)?;
        if deleted.is_some() && delete_folder {
            let home_dir = self.paths.bot_home(slug);
            if home_dir.exists() {
                let _ = std::fs::remove_dir_all(&home_dir);
            }
        }
        Ok(deleted.is_some())
    }

    fn resolved_host(&self, rec: &BotRecord) -> String {
        if rec.host_name == "local" {
            self.local_host_name()
        } else {
            rec.host_name.clone()
        }
    }

    pub(crate) fn resolve_sender_chat_id(
        &self,
        from_addr: &str,
        explicit_chat_id: Option<&str>,
        pane_id: Option<u64>,
    ) -> Option<String> {
        let clean_explicit = explicit_chat_id.map(str::trim).filter(|s| !s.is_empty());
        let rest = from_addr.strip_prefix("bot:")?;
        let (f_host, f_slug) = rest.split_once('/').unwrap_or(("local", rest));
        if f_host.eq_ignore_ascii_case("local")
            || f_host.eq_ignore_ascii_case(&self.local_host_name())
        {
            let bot = self.db.get_bot_by_slug(f_slug).ok().flatten()?;
            if let Some(cid) = clean_explicit
                && let Ok(Some(chat)) = self.db.get_chat(cid)
                && chat.bot_id == bot.id
            {
                return Some(chat.id);
            }
            if let Some(pid) = pane_id
                && let Ok(Some(chat)) = self.db.get_chat_by_pane_for_bot(&bot.id, pid)
            {
                return Some(chat.id);
            }
            return None;
        }
        clean_explicit.map(ToString::to_string)
    }

    pub(crate) fn resolve_local_bot_chat_for_reply_addr(
        &self,
        expected_to_addr: &str,
        pane_id: u64,
    ) -> Option<(String, String)> {
        let rest = expected_to_addr.strip_prefix("bot:")?;
        let (t_host, t_slug) = rest.split_once('/').unwrap_or(("local", rest));
        if !t_host.eq_ignore_ascii_case("local")
            && !t_host.eq_ignore_ascii_case(&self.local_host_name())
        {
            return None;
        }
        let bot = self.db.get_bot_by_slug(t_slug).ok().flatten()?;
        let chat = self.db.get_chat_by_pane_for_bot(&bot.id, pane_id).ok().flatten()?;
        Some((format!("bot:{}/{}", self.local_host_name(), bot.slug), chat.id))
    }

    fn resolve_origin_chat_id(
        &self,
        bot_id: &str,
        explicit_chat_id: Option<&str>,
        pane_id: Option<u64>,
        fallback: Option<String>,
    ) -> Option<String> {
        if let Some(cid) = explicit_chat_id.map(str::trim).filter(|s| !s.is_empty())
            && let Ok(Some(chat)) = self.db.get_chat(cid)
            && chat.bot_id == bot_id
        {
            return Some(chat.id);
        }
        if let Some(pid) = pane_id
            && let Ok(Some(chat)) = self.db.get_chat_by_pane(pid)
            && chat.bot_id == bot_id
        {
            return Some(chat.id);
        }
        fallback
    }

    pub fn write_worker_prompt_file(
        &self,
        bot_slug: &str,
        dispatch_id: &str,
        run_id: &str,
        task_id: &str,
        spec: &str,
        cwd: &str,
        reply_to_addr: &str,
    ) -> Result<(PathBuf, String), String> {
        let prompts_dir = self.paths.bot_home(bot_slug).join("runtime").join("prompts");
        fs::create_dir_all(&prompts_dir)
            .map_err(|e| format!("create prompts dir failed: {e}"))?;
        let prompt_path = prompts_dir.join(format!("{dispatch_id}.md"));
        let body = format!(
            "# Worker Dispatch `{dispatch_id}`\n\n\
             - Run ID: `{run_id}`\n\
             - Task ID: `{task_id}`\n\
             - Dispatch ID: `{dispatch_id}`\n\
             - Working Directory: `{cwd}`\n\
             - Report To: `{reply_to_addr}`\n\n\
             ## Task Specification\n\n{spec}\n\n\
             ## Required Lifecycle Commands\n\n\
             - Ask a blocking question when unclear (event-driven long-poll — do not poll in a `sleep` loop):\n\
               `tern-bot mail ask --dispatch-id {dispatch_id} --question '...' --options 'a,b' --timeout-ms 600000 --json`\n\
             - Send heartbeat/progress:\n\
               `tern-bot mail send --from dispatch:{dispatch_id} --to {reply_to_addr} --msg-type heartbeat --body 'Progress...' --json`\n\
             - Check your mailbox (use `--wait --timeout-ms 30000` for event-driven long-poll instead of `sleep` loops):\n\
               `tern-bot mail check --to dispatch:{dispatch_id} --json`\n\
             - Report completion ONCE before ending (automatically settles the dispatch and wakes an open orchestrator pane):\n\
               `tern-bot mail done --dispatch-id {dispatch_id} --outcome succeeded --subject 'Done' --body 'Summary of changes and tests' --json`\n\
             - If your work is waiting on CI or a review, report completion now and say what is still pending; never end your turn silently waiting.\n\
             - Put text you pass as a flag value in single quotes: in double quotes the shell first runs any $(command) or `command` in it. In single quotes, {SHELL_QUOTING}.\n"
        );
        atomic_write_text(&prompt_path, &body, false)
            .map_err(|e| format!("write worker prompt failed: {e}"))?;
        let initial_prompt = format!(
            "Read `{}` and execute the task `{task_id}` for run `{run_id}`. Report completion once with `tern-bot mail done --dispatch-id {dispatch_id} --outcome succeeded|failed --body '...'`.",
            prompt_path.display()
        );
        Ok((prompt_path, initial_prompt))
    }

    pub fn prepare_worker_start_local(
        &self,
        params: &Value,
    ) -> Result<WorkerStartPrepared, String> {
        let run_id = req_str(params, "run_id")?;
        let run = self
            .db
            .get_run_detail(run_id)?
            .ok_or_else(|| format!("run_not_found: '{run_id}'"))?;
        let bot = self
            .db
            .list_bot_records()?
            .into_iter()
            .find(|b| b.id == run.bot_id)
            .ok_or_else(|| format!("bot_not_found: '{}'", run.bot_id))?;

        let creator_dispatch_id = params
            .get("creator_dispatch_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string);
        let depth = if let Some(cid) = &creator_dispatch_id
            && let Some(parent) = self.db.get_dispatch(cid)?
            && let Some(pt) = self.db.get_task(&parent.task_id)?
        {
            pt.depth + 1
        } else {
            params.get("depth").and_then(Value::as_i64).unwrap_or(0)
        };

        let reuse_dispatch_id = params
            .get("reuse_dispatch")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let reuse_prev = if let Some(rd) = reuse_dispatch_id {
            Some(
                self.db
                    .get_dispatch(rd)?
                    .ok_or_else(|| format!("dispatch_not_found: '{rd}'"))?,
            )
        } else {
            None
        };

        let explicit_task_id = params
            .get("task_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let task = if let Some(tid) = explicit_task_id {
            self.db
                .get_task(tid)?
                .ok_or_else(|| format!("task_not_found: '{tid}'"))?
        } else {
            let spec = params
                .get("spec")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "invalid_params: missing 'task_id' or 'spec'".to_string())?;
            let title = params
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let target_host = params
                .get("host")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&bot.host_name)
                .to_string();
            let worktree_mode = params
                .get("worktree")
                .and_then(Value::as_str)
                .unwrap_or("keep")
                .to_string();
            self.db.create_task(NewTaskInput {
                run_id: run.id.clone(),
                title,
                spec: spec.to_string(),
                target_host,
                repo_path: params
                    .get("repo_path")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .or_else(|| Some(run.cwd.clone())),
                agent: params
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                worktree_mode,
                deps: params
                    .get("deps")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                depth,
                auto_dispatch: false,
                item_id: params.get("item_id").and_then(Value::as_i64),
            })?
        };

        let dispatch_id = format!(
            "dsp_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let execution_mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("tern_pane")
            .to_string();
        let explicit_agent = params.get("agent").and_then(Value::as_str);
        let explicit_model = params
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let explicit_effort = params
            .get("effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut created_worktree: Option<(String, PathBuf, String)> = None;
        let (work_dir, worktree_path, git_branch) = if let Some(prev) = &reuse_prev {
            if explicit_model.is_some() || explicit_effort.is_some() {
                return Err("cannot_override_model_on_reused_terminal: omit --model/--effort when reusing dispatch".into());
            }
            let dir = prev
                .worktree_path
                .clone()
                .unwrap_or_else(|| run.cwd.clone());
            (
                PathBuf::from(&dir),
                prev.worktree_path.clone(),
                prev.git_branch.clone(),
            )
        } else {
            let wt_mode = params
                .get("worktree")
                .and_then(Value::as_str)
                .unwrap_or(&task.worktree_mode);
            let base_repo = task
                .repo_path
                .as_deref()
                .unwrap_or(&run.cwd);
            if wt_mode == "new" {
                let (wt_path, branch) =
                    worktree::create_worktree(&PathBuf::from(base_repo), &dispatch_id)?;
                let wt_str = wt_path.to_string_lossy().to_string();
                created_worktree = Some((base_repo.to_string(), wt_path.clone(), branch.clone()));
                (wt_path, Some(wt_str), Some(branch))
            } else {
                (PathBuf::from(base_repo), None, None)
            }
        };

        let (agent, model, effort) = if let Some(prev) = &reuse_prev {
            (prev.agent.clone(), prev.model.clone(), prev.effort.clone())
        } else {
            self.resolve_worker_exec_profile(
                &run,
                &bot,
                task.agent.as_deref(),
                explicit_agent,
                explicit_model,
                explicit_effort,
            )?
        };

        let reply_to = if let Some(cid) = &creator_dispatch_id {
            format!("dispatch:{cid}")
        } else {
            format!("bot:{}/{}", self.resolved_host(&bot), bot.slug)
        };
        let work_dir_str = work_dir.to_string_lossy().to_string();
        let (prompt_path, initial_prompt) = match self.write_worker_prompt_file(
            &bot.slug,
            &dispatch_id,
            &run.id,
            &task.id,
            &task.spec,
            &work_dir_str,
            &reply_to,
        ) {
            Ok(value) => value,
            Err(err) => {
                if let Some((repo, wt, branch)) = &created_worktree {
                    let _ = worktree::remove_worktree(
                        &PathBuf::from(repo.as_str()),
                        wt,
                        Some(branch.as_str()),
                        true,
                        true,
                    );
                }
                return Err(err);
            }
        };
        // [omp-persistent:start]
        let omp_p_cfg = if agent.eq_ignore_ascii_case("omp") {
            crate::omp_persistent::parse_persistent_params(params)
        } else {
            tern_bot_proto::OmpPersistentConfig::default()
        };
        let omp_extension_file = if agent.eq_ignore_ascii_case("omp") {
            let p_section = crate::omp_persistent::render_prompt_section(&omp_p_cfg, true);
            if !p_section.is_empty()
                && let Ok(existing) = fs::read_to_string(&prompt_path)
            {
                let _ = atomic_write_text(&prompt_path, &format!("{existing}\n{p_section}"), false);
            }
            crate::omp_persistent::prepare_launch_extension(
                &self.paths,
                &format!("worker_{dispatch_id}"),
                &omp_p_cfg,
                crate::omp_persistent::OmpLaunchContext {
                    host: Some(self.resolved_host(&bot)),
                    bot_slug: Some(bot.slug.clone()),
                    run_id: Some(run.id.clone()),
                    dispatch_id: Some(dispatch_id.clone()),
                    linked_item_id: task.item_id,
                    auto_start: omp_p_cfg.is_auto_armed(),
                    objective: Some(task.spec.clone()),
                    verify_cwd: Some(work_dir_str.clone()),
                    ..Default::default()
                },
            )
            .ok()
            .flatten()
        } else {
            None
        };
        // [omp-persistent:end]
        let launch = build_worker_launch_spec(
            &agent,
            model.as_deref(),
            effort.as_deref(),
            None,
            // [omp-persistent]
            omp_extension_file.as_deref(),
            &work_dir,
            &prompt_path,
            &self.paths.root,
            &run.id,
            &task.id,
            &dispatch_id,
            &execution_mode,
            Some(initial_prompt.clone()),
        );
        let sess_name = format!("orch:{}", run.id);
        let reuse_pane_id = reuse_prev
            .as_ref()
            .and_then(|p| p.tern_pane_id)
            .or_else(|| params.get("terminal").and_then(Value::as_u64));
        let dispatch = match self.db.create_dispatch(NewDispatchInput {
            id: dispatch_id.clone(),
            run_id: run.id.clone(),
            task_id: task.id.clone(),
            creator_dispatch_id,
            target_host: self.resolved_host(&bot),
            ownership: "local".into(),
            remote_dispatch_id: None,
            agent: agent.clone(),
            model: model.clone(),
            effort: effort.clone(),
            execution_mode: execution_mode.clone(),
            tern_session_name: Some(sess_name.clone()),
            tern_pane_id: reuse_pane_id,
            worktree_path,
            git_branch,
            prompt_file: Some(prompt_path.to_string_lossy().to_string()),
        }) {
            Ok(dispatch) => dispatch,
            Err(err) => {
                if let Some((repo, wt, branch)) = &created_worktree {
                    let _ = worktree::remove_worktree(
                        &PathBuf::from(repo.as_str()),
                        wt,
                        Some(branch.as_str()),
                        true,
                        true,
                    );
                }
                return Err(err);
            }
        };
        let focus = params.get("focus").and_then(Value::as_bool).unwrap_or(false);
        let worker_tab_title = if task.title.trim().is_empty() {
            format!("Worker: {}", dispatch_id)
        } else {
            format!("Worker: {}", task.title.trim())
        };
        let op = UiCommandOp::SpawnWorkerPane {
            host: self.resolved_host(&bot),
            session_name: sess_name,
            cwd: launch.cwd,
            program: launch.program,
            args: launch.args,
            env: launch.env,
            use_tern_native_agent: launch.use_tern_native_agent,
            initial_prompt: launch.initial_prompt,
            focus,
            tab_title: Some(worker_tab_title),
        };
        Ok(WorkerStartPrepared {
            dispatch,
            op,
            prompt_file: prompt_path.to_string_lossy().to_string(),
            initial_prompt,
            reuse_pane_id,
        })
    }

    pub fn handle_rpc(&self, req: RpcRequest) -> RpcResponse {
        let id = req.id.clone();
        match self.dispatch_rpc(&req.method, req.params) {
            Ok(v) => RpcResponse::ok(id, v),
            Err(err) => {
                let (code, msg) = split_err(&err);
                RpcResponse::err(id, code, msg)
            }
        }
    }

    fn dispatch_rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "ping" => Ok(self.build_ping_payload()),
            "host.sync_bundle" => {
                let reconcile_live_panes: Option<Vec<u64>> = params
                    .get("reconcile_live_panes")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(Value::as_u64).collect());
                let grace_ms = params
                    .get("grace_ms")
                    .and_then(Value::as_i64)
                    .unwrap_or(10_000)
                    .max(0);
                let max_attempts = params
                    .get("max_wake_attempts")
                    .and_then(Value::as_u64)
                    .unwrap_or(crate::headless::MAX_WAKE_ATTEMPTS as u64)
                    as u32;
                let wake_limit = params
                    .get("wake_limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(50) as usize;
                let cleared_stale_panes = if let Some(ref live_ids) = reconcile_live_panes {
                    self.db
                        .reconcile_live_panes(live_ids, now_unix_ms() - grace_ms)?
                } else {
                    0
                };
                let cur = self.local_host_name();
                let bots = self.list_bots()?;
                let mut items = self.db.list_items(None, false)?;
                for it in &mut items {
                    if it.host_name == "local" && cur != "local" {
                        it.host_name = cur.clone();
                        if let Some((_, s)) = it.bot_ref.split_once('/') {
                            it.bot_ref = format!("{cur}/{s}");
                        }
                    }
                }
                let mut automations = self.db.list_automations(None)?;
                for a in &mut automations {
                    normalize_automation_bot_ref(a, &cur);
                }
                automations.retain(|a| !a.is_finished_once());
                let pending_wakes =
                    self.db
                        .list_pending_wakes(None, None, max_attempts, wake_limit)?;
                let mut hasher = DefaultHasher::new();
                serde_json::to_vec(&(&bots, &items, &automations))
                    .unwrap_or_default()
                    .hash(&mut hasher);
                let rev = format!("{:016x}", hasher.finish());
                let ping = self.build_ping_payload();
                if params.get("known_rev").and_then(Value::as_str) == Some(rev.as_str()) {
                    return Ok(json!({
                        "ping": ping,
                        "pending_wakes": pending_wakes,
                        "cleared_stale_panes": cleared_stale_panes,
                        "rev": rev,
                        "unchanged": true,
                    }));
                }
                Ok(json!({
                    "ping": ping,
                    "bots": bots,
                    "items": items,
                    "automations": automations,
                    "pending_wakes": pending_wakes,
                    "cleared_stale_panes": cleared_stale_panes,
                    "rev": rev,
                }))
            }
            "bots.list" => Ok(json!({ "bots": self.list_bots()? })),
            "bots.create" => {
                let input: CreateBotInput = serde_json::from_value(params)
                    .map_err(|e| format!("invalid_params: {e}"))?;
                let bot = self.create_bot(input)?;
                Ok(json!({ "bot": bot }))
            }
            "bots.show" => {
                let slug = req_str(&params, "slug")?;
                let bot = self
                    .show_bot(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                Ok(json!({ "bot": bot }))
            }
            "bots.update" => {
                let slug = req_str(&params, "slug")?;
                let agent = params.get("agent").and_then(Value::as_str);
                let model = params.get("model").map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
                let effort = params.get("effort").map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
                let purpose = params.get("purpose").and_then(Value::as_str);
                let role = params
                    .get("role")
                    .and_then(Value::as_str)
                    .map(BotRole::from_str_lossy);
                let auto_cfg: Option<AutomationExecConfig> = match params.get("automation_config") {
                    Some(v) if v.is_null() => Some(AutomationExecConfig::default()),
                    Some(v) => Some(
                        serde_json::from_value::<AutomationExecConfig>(v.clone())
                            .map_err(|e| format!("invalid_params: automation_config: {e}"))?,
                    ),
                    None => None,
                };
                let rec = self.db.update_bot_fields_with_auto_cfg(
                    slug,
                    agent,
                    model,
                    effort,
                    purpose,
                    role,
                    auto_cfg.as_ref(),
                )?;
                let bot_home = self.paths.bot_home(&rec.slug);
                let has_wd_op = params.get("working_dirs").is_some()
                    || params.get("clear_working_dirs").and_then(Value::as_bool) == Some(true)
                    || params.get("add_working_dirs").is_some()
                    || params.get("remove_working_dirs").is_some()
                    || params.get("discover_working_dirs").and_then(Value::as_bool) == Some(true);
                if has_wd_op {
                    let mut next_dirs = if params.get("clear_working_dirs").and_then(Value::as_bool) == Some(true) {
                        Vec::new()
                    } else if let Some(v) = params.get("working_dirs") {
                        let arr: Vec<String> = if v.is_null() {
                            Vec::new()
                        } else {
                            serde_json::from_value(v.clone())
                                .map_err(|e| format!("invalid_params: working_dirs: {e}"))?
                        };
                        arr
                    } else {
                        rec.working_dirs.clone()
                    };
                    if let Some(v) = params.get("add_working_dirs") {
                        let adds: Vec<String> = serde_json::from_value(v.clone())
                            .map_err(|e| format!("invalid_params: add_working_dirs: {e}"))?;
                        next_dirs.extend(adds);
                    }
                    if params.get("discover_working_dirs").and_then(Value::as_bool) == Some(true) {
                        let found = crate::home::discover_working_dirs_from_soul(&bot_home);
                        next_dirs.extend(found);
                    }
                    if let Some(v) = params.get("remove_working_dirs") {
                        let rms: Vec<String> = serde_json::from_value(v.clone())
                            .map_err(|e| format!("invalid_params: remove_working_dirs: {e}"))?;
                        let rm_keys: std::collections::HashSet<String> = rms
                            .iter()
                            .filter_map(|s| crate::paths::expand_tilde_and_clean_dir(s))
                            .map(|s| crate::paths::dir_compare_key(&s))
                            .collect();
                        next_dirs.retain(|d| {
                            let key = crate::paths::expand_tilde_and_clean_dir(d)
                                .map(|s| crate::paths::dir_compare_key(&s))
                                .unwrap_or_else(|| crate::paths::dir_compare_key(d));
                            !rm_keys.contains(&key)
                        });
                    }
                    let normalized = crate::paths::normalize_working_dirs(&next_dirs, &bot_home);
                    self.db.set_bot_working_dirs(slug, normalized)?;
                }
                let _ = materialize_preamble(&bot_home, &rec);
                Ok(json!({ "bot": self.show_bot(slug)? }))
            }
            "bots.discover_working_dirs" => {
                let slug = req_str(&params, "slug")?;
                let apply = params.get("apply").and_then(Value::as_bool).unwrap_or(true);
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let bot_home = self.paths.bot_home(&rec.slug);
                let discovered = crate::home::discover_working_dirs_from_soul(&bot_home);
                let prev_norm = crate::paths::normalize_working_dirs(&rec.working_dirs, &bot_home);
                let prev_keys: std::collections::HashSet<String> = prev_norm
                    .iter()
                    .map(|d| crate::paths::dir_compare_key(d))
                    .collect();
                let mut merged = prev_norm;
                for d in &discovered {
                    merged.push(d.clone());
                }
                let normalized = crate::paths::normalize_working_dirs(&merged, &bot_home);
                let added_count = normalized
                    .iter()
                    .filter(|d| !prev_keys.contains(&crate::paths::dir_compare_key(d)))
                    .count();
                if apply && (normalized != rec.working_dirs || added_count > 0) {
                    self.db.set_bot_working_dirs(slug, normalized)?;
                }
                Ok(json!({
                    "discovered": discovered,
                    "added_count": added_count,
                    "bot": self.show_bot(slug)?,
                }))
            }
            "bots.set_paused" => {
                let slug = req_str(&params, "slug")?;
                let paused = params
                    .get("paused")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let rec = self.db.set_bot_paused(slug, paused)?;
                let mut warnings = Vec::new();
                if paused {
                    let bot_home = self.paths.bot_home(&rec.slug);
                    match self.db.list_chats(&rec.id, true) {
                        Ok(chats) => {
                            for chat in chats {
                                let running = matches!(
                                    chat.headless_state.as_deref(),
                                    Some("running" | "handoff")
                                ) || chat.status == "working"
                                    || crate::headless::read_lock_info(&bot_home, &chat.id)
                                        .is_some();
                                if running
                                    && let Err(err) = crate::headless::stop_headless_chat(
                                        self, &rec.slug, &chat.id,
                                    )
                                {
                                    warnings.push(format!(
                                        "failed to stop chat {}: {err}",
                                        chat.id
                                    ));
                                }
                            }
                        }
                        Err(err) => warnings.push(format!("failed to list chats: {err}")),
                    }
                } else {
                    let local_host = self.local_host_name();
                    let mut addrs = vec![
                        format!("bot:{}/{}", local_host, rec.slug),
                        format!("bot:{}/{}", rec.host_name, rec.slug),
                        format!("bot:local/{}", rec.slug),
                    ];
                    addrs.sort();
                    addrs.dedup();
                    if let Err(err) = self
                        .db
                        .redrive_skipped_paused_for_addrs(&addrs, 50)
                    {
                        warnings.push(format!("failed to redrive paused mail: {err}"));
                    }
                }
                Ok(json!({ "bot": self.show_bot(slug)?, "warnings": warnings }))
            }
            "bots.delete" => {
                let slug = req_str(&params, "slug")?;
                let delete_folder = params
                    .get("delete_folder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let deleted = self.delete_bot(slug, delete_folder)?;
                Ok(json!({ "deleted": deleted }))
            }
            "bots.read_home" => {
                let slug = req_str(&params, "slug")?;
                let payload = self.read_home(slug)?;
                Ok(serde_json::to_value(payload).unwrap_or_default())
            }
            "bots.write_home" => {
                let slug = req_str(&params, "slug")?;
                let file = req_str(&params, "file")?;
                let content = req_str(&params, "content")?;
                let payload = self.write_home(slug, file, content)?;
                Ok(serde_json::to_value(payload).unwrap_or_default())
            }
            "bots.list_chats" => {
                let slug = req_str(&params, "slug")?;
                let include_closed = params
                    .get("all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let chats = self.db.list_chats(&rec.id, include_closed)?;
                Ok(json!({ "chats": chats }))
            }
            "bots.prepare_open_chat" => {
                let slug = req_str(&params, "slug")?;
                let chat_id = params.get("chat_id").and_then(Value::as_str);
                let new_chat = params
                    .get("new_chat")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let title = params.get("title").and_then(Value::as_str);
                let initial_prompt = params
                    .get("initial_prompt")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let focus = params.get("focus").and_then(Value::as_bool).unwrap_or(true);
                let agent = params
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let prepared = if agent.is_some() {
                    self.prepare_open_chat_with_options(
                        slug,
                        chat_id,
                        new_chat,
                        "task",
                        title,
                        initial_prompt,
                        focus,
                        LaunchOverrides {
                            agent,
                            ..LaunchOverrides::default()
                        },
                        title.map(ToString::to_string),
                    )?
                } else {
                    self.prepare_open_chat(slug, chat_id, new_chat, title, initial_prompt, focus)?
                };
                Ok(serde_json::to_value(prepared).unwrap_or_default())
            }
            "bots.bind_chat_pane" => {
                let chat_id = req_str(&params, "chat_id")?;
                let pane_id = params.get("pane_id").and_then(Value::as_u64);
                let session_name = params.get("session_name").and_then(Value::as_str);
                self.db
                    .update_chat_pane(chat_id, session_name, pane_id, Some("open"))?;
                Ok(json!({ "ok": true }))
            }
            "bots.clear_closed_pane" => {
                let pane_id = params
                    .get("pane_id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "invalid_params: missing numeric pane_id".to_string())?;
                self.db.clear_closed_pane_id(pane_id)?;
                Ok(json!({ "ok": true }))
            }
            "bots.resolve_thread_chat" => {
                let slug = req_str(&params, "slug")?;
                let raw_thread = req_str(&params, "thread_key")?;
                let thread_key = crate::headless::sanitize_thread_key(raw_thread)
                    .unwrap_or_else(|| "home".to_string());
                let create_if_missing = params
                    .get("create_if_missing")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let title = params.get("title").and_then(Value::as_str);
                let agent_override = params
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                if thread_key == "home" {
                    let chat = self.db.ensure_home_chat(&rec)?;
                    return Ok(json!({ "chat": chat, "created": false }));
                }
                if let Some(existing) = self.db.find_chat_by_thread(&rec.id, &thread_key)? {
                    return Ok(json!({ "chat": existing, "created": false }));
                }
                if !create_if_missing {
                    return Ok(json!({ "chat": Value::Null, "created": false }));
                }
                let eff_agent = agent_override.unwrap_or(&rec.agent);
                let init_sid = eff_agent
                    .eq_ignore_ascii_case("omp")
                    .then(|| uuid::Uuid::new_v4().to_string());
                let chat_title = title
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| crate::headless::thread_chat_title(&thread_key, None));
                let created = self.db.create_thread_chat(
                    &rec.id,
                    "thread",
                    &chat_title,
                    eff_agent,
                    Some(format!("bot:{}", rec.slug)),
                    Some(&thread_key),
                    init_sid.as_deref(),
                )?;
                Ok(json!({ "chat": created, "created": true }))
            }
            "bots.set_chat_session" => {
                let chat_id = req_str(&params, "chat_id")?;
                let sid = params
                    .get("provider_session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                self.db.set_chat_provider_session_id(chat_id, sid)?;
                Ok(json!({ "ok": true }))
            }
            "bots.run_headless_turn" => {
                let slug = req_str(&params, "slug")?;
                let chat_id = req_str(&params, "chat_id")?;
                let thread_key = params
                    .get("thread_key")
                    .and_then(Value::as_str)
                    .unwrap_or("home");
                let pid = self.spawn_headless_turn(slug, chat_id, thread_key)?;
                Ok(json!({ "ok": true, "started": true, "pid": pid }))
            }
            "bots.prepare_promote_headless" => {
                let slug = req_str(&params, "slug")?;
                let chat_id = req_str(&params, "chat_id")?;
                let focus = params.get("focus").and_then(Value::as_bool).unwrap_or(true);
                let prepared = self.prepare_promote_headless(slug, chat_id, focus)?;
                Ok(serde_json::to_value(prepared).unwrap_or_default())
            }
            "bots.stop_headless" => {
                let slug = req_str(&params, "slug")?;
                let chat_id = req_str(&params, "chat_id")?;
                let stopped = crate::headless::stop_headless_chat(self, slug, chat_id)?;
                Ok(json!({ "ok": true, "stopped": stopped }))
            }
            "memory.list" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let (_, memory) = read_home_files(&self.paths.bot_home(&rec.slug));
                Ok(json!({ "memory": memory }))
            }
            "memory.add" => {
                let slug = req_str(&params, "slug")?;
                let fact = req_str(&params, "fact")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let line = memory_add(&self.db, &self.paths.bot_home(&rec.slug), &rec, fact)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "added": line }))
            }
            "memory.forget" => {
                let slug = req_str(&params, "slug")?;
                let fact = req_str(&params, "fact")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let removed =
                    memory_forget(&self.db, &self.paths.bot_home(&rec.slug), &rec, fact)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "removed": removed }))
            }
            "memory.history" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let rows = self.db.list_memory_history(&rec.id, 20)?;
                let out: Vec<Value> = rows
                    .into_iter()
                    .map(|r| {
                        json!({
                            "id": r.id,
                            "kind": r.kind,
                            "summary": r.summary,
                            "created_at": r.created_at,
                        })
                    })
                    .collect();
                Ok(json!({ "history": out }))
            }
            "memory.undo" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let restored = memory_undo(&self.db, &self.paths.bot_home(&rec.slug), &rec)?;
                let _ = materialize_preamble(&self.paths.bot_home(&rec.slug), &rec);
                Ok(json!({ "restored": restored }))
            }
            "skills.list" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let skills = list_skills(&self.paths.bot_home(&rec.slug));
                Ok(json!({ "skills": skills }))
            }
            "skills.sync" => {
                let slug = req_str(&params, "slug")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let home_dir = self.paths.bot_home(&rec.slug);
                assert_bot_home_present(&home_dir)?;
                let warnings = sync_skill_links(&home_dir);
                Ok(json!({ "ok": true, "warnings": warnings }))
            }
            "items.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let all = params.get("all").and_then(Value::as_bool).unwrap_or(false);
                let mut items = self.db.list_items(slug, all)?;
                let cur = self.local_host_name();
                for it in &mut items {
                    if it.host_name == "local" && cur != "local" {
                        it.host_name = cur.clone();
                        if let Some((_, s)) = it.bot_ref.split_once('/') {
                            it.bot_ref = format!("{cur}/{s}");
                        }
                    }
                }
                Ok(json!({ "items": items }))
            }
            "items.add" => {
                let slug = req_str(&params, "slug")?;
                let title = req_str(&params, "title")?;
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .and_then(WorkItemStatus::from_str_lossy)
                    .unwrap_or(WorkItemStatus::Planned);
                let links: Vec<WorkItemLink> = params
                    .get("links")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let explicit_chat = params.get("origin_chat_id").and_then(Value::as_str);
                let pane_id = params.get("pane_id").and_then(Value::as_u64);
                let origin_chat_id = self.resolve_origin_chat_id(
                    &rec.id,
                    explicit_chat,
                    pane_id,
                    rec.home_chat_id,
                );
                let item = self.db.add_item(NewItemInput {
                    bot_id: rec.id,
                    origin_chat_id,
                    title: title.to_string(),
                    description: params
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    done_means: params
                        .get("done_means")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    status,
                    links,
                })?;
                Ok(json!({ "item": item }))
            }
            "items.show" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let detail = self
                    .db
                    .get_item_detail(item_id)?
                    .ok_or_else(|| format!("item_not_found: {item_id}"))?;
                Ok(json!({ "item": detail.item, "comments": detail.comments }))
            }
            "items.set" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let expected_version = params.get("expected_version").and_then(Value::as_i64);
                let status = match params.get("status").and_then(Value::as_str) {
                    Some(s) => {
                        let norm = s.trim().to_ascii_lowercase().replace('-', "_");
                        if norm == "needs_you" || norm == "needsyou" {
                            return Err("invalid_status: 'needs_you' has been removed; ask the owner directly in chat".into());
                        }
                        Some(
                            WorkItemStatus::from_str_lossy(s)
                                .ok_or_else(|| format!("invalid_status: '{s}'"))?,
                        )
                    }
                    None => None,
                };
                let item = self.db.update_item(UpdateItemInput {
                    item_id,
                    expected_version,
                    origin_chat_id: None,
                    title: params
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    description: params
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    done_means: params
                        .get("done_means")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    status,
                    wait_note: params
                        .get("note")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    comment_body: params
                        .get("comment")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    force: params.get("force").and_then(Value::as_bool).unwrap_or(false),
                    reason: params
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                })?;
                Ok(json!({ "item": item }))
            }
            "items.comment" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let text = req_str(&params, "text")?;
                let item = self.db.update_item(UpdateItemInput {
                    item_id,
                    expected_version: None,
                    origin_chat_id: None,
                    title: None,
                    description: None,
                    done_means: None,
                    status: None,
                    wait_note: None,
                    comment_body: Some(text.to_string()),
                    force: false,
                    reason: None,
                })?;
                Ok(json!({ "item": item }))
            }
            "items.reassign" => {
                let item_id = params
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| "invalid_params: missing numeric id".to_string())?;
                let to = req_str(&params, "to")?.trim();
                let lower = to.to_ascii_lowercase();
                if ["dispatch:", "term_", "ctx_"].iter().any(|p| lower.starts_with(p)) {
                    return Err("invalid_argument: Items can only be reassigned to a bot (bot:<host>/<slug>) or to owner, never an ephemeral worker. Keep workers as dispatch: links.".into());
                }
                let cur = self
                    .db
                    .get_item_detail(item_id)?
                    .ok_or_else(|| format!("item_not_found: {item_id}"))?
                    .item;
                let target_rec = if lower == "owner" {
                    None
                } else {
                    let br = BotRef::parse(to.strip_prefix("bot:").unwrap_or(to))?;
                    let here = self.local_host_name();
                    if br.host != "local" && br.host != here {
                        return Err(format!(
                            "invalid_argument: items can only be reassigned to a bot on this host ({here}), not '{}'",
                            br.host
                        ));
                    }
                    let rec = self
                        .db
                        .get_bot_by_slug(&br.slug)?
                        .ok_or_else(|| format!("bot_not_found: '{}'", br.slug))?;
                    let owns_it = cur.bot_ref.rsplit('/').next() == Some(rec.slug.as_str());
                    if rec.paused && !owns_it {
                        return Err(format!(
                            "invalid_argument: {} is paused, so reassigning to it cannot wake it until its owner unpauses it.",
                            rec.name
                        ));
                    }
                    Some(rec)
                };
                let target = match &target_rec {
                    None => ReassignTarget::Owner,
                    Some(rec) => ReassignTarget::Bot {
                        id: &rec.id,
                        name: &rec.name,
                    },
                };
                let note = params.get("note").and_then(Value::as_str);
                let actor = match params.get("actor").and_then(Value::as_str) {
                    Some("owner") => "owner",
                    _ => "bot",
                };
                let out = self.db.reassign_item(
                    item_id,
                    target,
                    note,
                    params.get("expected_version").and_then(Value::as_i64),
                    actor,
                )?;
                let (reassign_target_slug, reassign_mail_id, reassign_mail_body) = if out.changed
                    && let Some(rec) = &target_rec
                {
                    let said = note
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        .map(|n| format!(": \"{n}\""))
                        .unwrap_or_default();
                    let body = format!(
                        "{} reassigned item #{item_id} \"{}\" to you{said}. This item is now assigned to you (status: {}). Read its full context, links and activity with `{} item show {item_id}`, then pick it up from there.",
                        out.from_bot_name,
                        out.item.title,
                        out.item.status.label(),
                        crate::preamble::CLI_BIN
                    );
                    let mail = self.db.send_mail(NewMailInput {
                        from_addr: format!("item:{item_id}"),
                        from_chat_id: None,
                        to_addr: format!("bot:{}/{}", rec.host_name, rec.slug),
                        to_chat_id: rec.home_chat_id.clone(),
                        run_id: None,
                        dispatch_id: None,
                        item_id: Some(item_id),
                        msg_type: "item".into(),
                        subject: format!("Item #{item_id} reassigned to you"),
                        body: body.clone(),
                        payload_json: None,
                        reply_to_id: None,
                        thread_key: Some(format!("item:{item_id}")),
                        wake_state: None,
                        wake_mode: None,
                        urgency: MailUrgency::Normal,
                    })?;
                    (Some(rec.slug.clone()), Some(mail.id), Some(body))
                } else {
                    (None, None, None)
                };
                Ok(json!({
                    "item": out.item,
                    "unchanged": !out.changed,
                    "target_slug": reassign_target_slug,
                    "mail_id": reassign_mail_id,
                    "mail_body": reassign_mail_body,
                }))
            }
            "runs.create" => {
                let slug = req_str(&params, "slug")?;
                let objective = req_str(&params, "objective")?;
                let cwd = params
                    .get("cwd")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(".");
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let origin_chat_id = params
                    .get("origin_chat_id")
                    .and_then(Value::as_str)
                    .or(rec.home_chat_id.as_deref());
                let worker_agent = params.get("worker_agent").and_then(Value::as_str);
                let worker_model = params.get("worker_model").and_then(Value::as_str);
                let worker_effort = params.get("worker_effort").and_then(Value::as_str);
                let run = self.db.create_run_with_worker_profile(
                    &rec.id,
                    origin_chat_id,
                    objective,
                    cwd,
                    worker_agent,
                    worker_model,
                    worker_effort,
                )?;
                Ok(json!({ "run": run }))
            }
            "runs.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let status = params.get("status").and_then(Value::as_str);
                let runs = self.db.list_runs(slug, status)?;
                Ok(json!({ "runs": runs }))
            }
            "runs.show" => {
                let id = req_str(&params, "id")?;
                let run = self
                    .db
                    .get_run_detail(id)?
                    .ok_or_else(|| format!("run_not_found: '{id}'"))?;
                Ok(json!({ "run": run }))
            }
            "runs.complete" => {
                let id = req_str(&params, "id")?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
                let run = self.db.complete_run(id, status, force)?;
                Ok(json!({ "run": run }))
            }
            "tasks.create" => {
                let run_id = req_str(&params, "run_id")?;
                let spec = req_str(&params, "spec")?;
                let title = params
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let run = self
                    .db
                    .get_run_detail(run_id)?
                    .ok_or_else(|| format!("run_not_found: '{run_id}'"))?;
                let target_host = params
                    .get("target_host")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&self.local_host_name())
                    .to_string();
                let deps: Vec<String> = params
                    .get("deps")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let depth = if let Some(cid) = params.get("creator_dispatch_id").and_then(Value::as_str)
                    && let Some(parent) = self.db.get_dispatch(cid)?
                    && let Some(pt) = self.db.get_task(&parent.task_id)?
                {
                    pt.depth + 1
                } else {
                    params.get("depth").and_then(Value::as_i64).unwrap_or(0)
                };
                let task = self.db.create_task(NewTaskInput {
                    run_id: run.id,
                    title,
                    spec: spec.to_string(),
                    target_host,
                    repo_path: params
                        .get("repo_path")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .or(Some(run.cwd)),
                    agent: params
                        .get("agent")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    worktree_mode: params
                        .get("worktree_mode")
                        .and_then(Value::as_str)
                        .unwrap_or("keep")
                        .to_string(),
                    deps,
                    depth,
                    auto_dispatch: params
                        .get("auto_dispatch")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    item_id: params.get("item_id").and_then(Value::as_i64),
                })?;
                Ok(json!({ "task": task }))
            }
            "tasks.add_dep" => {
                let task_id = req_str(&params, "task_id")?;
                let dep_task_id = req_str(&params, "dep_task_id")?;
                let task = self.db.add_task_dependency(task_id, dep_task_id)?;
                Ok(json!({ "task": task }))
            }
            "tasks.list" => {
                let run_id = req_str(&params, "run_id")?;
                let ready_only = params
                    .get("ready_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let tasks = self.db.list_tasks(run_id, ready_only)?;
                Ok(json!({ "tasks": tasks }))
            }
            "worktree.create" => {
                let repo_path = req_str(&params, "repo_path")?;
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let (wt_path, branch) =
                    worktree::create_worktree(&PathBuf::from(repo_path), dispatch_id)?;
                Ok(json!({
                    "worktree_path": wt_path.to_string_lossy(),
                    "branch": branch,
                }))
            }
            "worktree.release" => {
                let repo_path = req_str(&params, "repo_path")?;
                let worktree_path = req_str(&params, "worktree_path")?;
                let branch = params.get("branch").and_then(Value::as_str);
                let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
                let delete_branch = params
                    .get("delete_branch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let out = worktree::remove_worktree(
                    &PathBuf::from(repo_path),
                    &PathBuf::from(worktree_path),
                    branch,
                    force,
                    delete_branch,
                )?;
                Ok(json!({
                    "removed": out.removed,
                    "preserved_dirty": out.preserved_dirty,
                    "branch_deleted": out.branch_deleted,
                }))
            }
            "workers.write_prompt" => {
                let slug = params
                    .get("bot_slug")
                    .and_then(Value::as_str)
                    .unwrap_or("worker");
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let run_id = req_str(&params, "run_id")?;
                let task_id = req_str(&params, "task_id")?;
                let spec = req_str(&params, "spec")?;
                let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or(".");
                let reply_to = params
                    .get("reply_to")
                    .and_then(Value::as_str)
                    .unwrap_or("bot:local/orch");
                let (p, init) = self.write_worker_prompt_file(
                    slug,
                    dispatch_id,
                    run_id,
                    task_id,
                    spec,
                    cwd,
                    reply_to,
                )?;
                // [omp-persistent:start]
                let mut omp_ext_out: Option<String> = None;
                let w_agent = params.get("agent").and_then(Value::as_str).unwrap_or("omp");
                if w_agent.eq_ignore_ascii_case("omp") {
                    let omp_p_cfg = crate::omp_persistent::parse_persistent_params(&params);
                    let p_section = crate::omp_persistent::render_prompt_section(&omp_p_cfg, true);
                    if !p_section.is_empty()
                        && let Ok(existing) = fs::read_to_string(&p)
                    {
                        let _ = atomic_write_text(&p, &format!("{existing}\n{p_section}"), false);
                    }
                    if let Ok(Some(stub)) = crate::omp_persistent::prepare_launch_extension(
                        &self.paths,
                        &format!("worker_{dispatch_id}"),
                        &omp_p_cfg,
                        crate::omp_persistent::OmpLaunchContext {
                            host: Some(self.local_host_name()),
                            bot_slug: Some(slug.to_string()),
                            run_id: Some(run_id.to_string()),
                            dispatch_id: Some(dispatch_id.to_string()),
                            linked_item_id: params.get("linked_item_id").and_then(Value::as_i64),
                            auto_start: omp_p_cfg.is_auto_armed(),
                            objective: Some(spec.to_string()),
                            verify_cwd: Some(cwd.to_string()),
                            ..Default::default()
                        },
                    ) {
                        omp_ext_out = Some(stub.to_string_lossy().to_string());
                    }
                }
                // [omp-persistent:end]
                Ok(json!({
                    "prompt_file": p.to_string_lossy(),
                    "initial_prompt": init,
                    // [omp-persistent]
                    "omp_extension_file": omp_ext_out,
                }))
            }
            // [omp-persistent:start]
            "omp_persistent.event" => crate::omp_persistent::handle_event(self, &params),
            // [omp-persistent:end]
            "workers.prepare_start" => {
                let prepared = self.prepare_worker_start_local(&params)?;
                Ok(serde_json::to_value(prepared).unwrap_or_default())
            }
            "workers.bind_pane" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let session_name = params.get("session_name").and_then(Value::as_str);
                let pane_id = params.get("pane_id").and_then(Value::as_u64);
                let remote_dispatch_id = params.get("remote_dispatch_id").and_then(Value::as_str);
                let dispatch = self.db.bind_dispatch_pane(
                    dispatch_id,
                    session_name,
                    pane_id,
                    remote_dispatch_id,
                )?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "workers.list" => {
                let run_id = params
                    .get("run_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                if let Some(rid) = run_id
                    && self.db.get_run_detail(rid)?.is_none()
                {
                    return Err(format!("run_not_found: '{rid}'"));
                }
                let active_only = params
                    .get("active_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let dispatches = self.db.list_dispatches(run_id, active_only)?;
                Ok(json!({ "workers": dispatches }))
            }
            "workers.heartbeat" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let note = params.get("note").and_then(Value::as_str);
                let status = params.get("status").and_then(Value::as_str);
                let dispatch = self.db.update_dispatch_progress(dispatch_id, status, note)?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "workers.settle" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let outcome = req_str(&params, "outcome")?;
                let body = params
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if outcome == "failed" && body.trim().is_empty() {
                    return Err("missing_body: failed outcome requires --body".into());
                }
                let subject = params
                    .get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or("Worker done")
                    .to_string();
                let res = self.db.settle_dispatch(dispatch_id, outcome, body)?;
                let run = self.db.get_run_detail(&res.dispatch.run_id)?;
                let to_addr = if let Some(cid) = &res.dispatch.creator_dispatch_id {
                    format!("dispatch:{cid}")
                } else if let Some(r) = &run {
                    format!("bot:{}", r.bot_ref)
                } else {
                    "bot:local/orch".to_string()
                };
                let mail = self.db.send_mail(NewMailInput {
                    from_addr: format!("dispatch:{dispatch_id}"),
                    from_chat_id: None,
                    to_addr,
                    to_chat_id: None,
                    run_id: Some(res.dispatch.run_id.clone()),
                    dispatch_id: Some(dispatch_id.to_string()),
                    item_id: res.task.item_id,
                    msg_type: "worker_done".into(),
                    subject,
                    body: body.to_string(),
                    payload_json: params.get("files").map(|f| f.to_string()),
                    reply_to_id: None,
                    thread_key: res.task.item_id.map(|id| format!("item:{id}")),
                    wake_state: None,
                    wake_mode: None,
                    urgency: MailUrgency::Immediate,
                })?;
                Ok(json!({
                    "dispatch": res.dispatch,
                    "task": res.task,
                    "newly_ready_tasks": res.newly_ready_tasks,
                    "auto_dispatch_tasks": res.auto_dispatch_tasks,
                    "mail": mail,
                }))
            }
            "workers.mark_released" => {
                let dispatch_id = req_str(&params, "dispatch_id")?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("released");
                let dispatch = self.db.mark_dispatch_released(dispatch_id, status)?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "workers.resolve_pane" => {
                let pane_id = params
                    .get("pane_id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "invalid_params: missing numeric pane_id".to_string())?;
                let dispatch = self.db.get_active_dispatch_by_pane(pane_id)?;
                Ok(json!({ "dispatch": dispatch }))
            }
            "mail.send" | "mail.deliver" => {
                let from = self.normalize_from_addr(req_str(&params, "from")?);
                let to = self.resolve_and_validate_mail_target(req_str(&params, "to")?)?;
                let body = req_str(&params, "body")?;
                let msg_type = params
                    .get("msg_type")
                    .and_then(Value::as_str)
                    .unwrap_or("note")
                    .to_string();
                let subject = params
                    .get("subject")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let dispatch_id = params
                    .get("dispatch_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let run_id = params
                    .get("run_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let item_id = params.get("item_id").and_then(Value::as_i64);

                let reply_to_id = params
                    .get("reply_to_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let parent_thread = reply_to_id
                    .as_deref()
                    .and_then(|rid| self.db.get_mail(rid).ok().flatten())
                    .and_then(|pm| pm.thread_key);
                let thread_key = crate::headless::derive_thread_key(
                    params.get("thread_key").and_then(Value::as_str),
                    item_id,
                    &msg_type,
                    &from,
                    parent_thread.as_deref(),
                    reply_to_id.as_deref(),
                );
                let from_chat_param = params.get("from_chat_id").and_then(Value::as_str);
                let from_pane_id = params.get("from_pane_id").and_then(Value::as_u64);
                let from_chat_id =
                    self.resolve_sender_chat_id(&from, from_chat_param, from_pane_id);
                let mut to_chat_id = params
                    .get("to_chat_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                if to_chat_id.is_none()
                    && from.starts_with("bot:")
                    && to.starts_with("bot:")
                    && reply_to_id.is_none()
                {
                    let explicit_tk = params
                        .get("thread_key")
                        .and_then(Value::as_str)
                        .and_then(crate::headless::sanitize_thread_key)
                        .or_else(|| item_id.map(|id| format!("item:{id}")));
                    let sender_chat = from_chat_id
                        .as_deref()
                        .and_then(|cid| self.db.get_chat(cid).ok().flatten());
                    let sender_is_home = sender_chat
                        .as_ref()
                        .is_some_and(|c| c.kind == "home" || c.thread_key.as_deref() == Some("home"));
                    let sender_tk = sender_chat.as_ref().and_then(|c| c.thread_key.as_deref());
                    to_chat_id = self
                        .db
                        .infer_reply_target_chat(
                            &from,
                            &to,
                            from_chat_id.as_deref(),
                            sender_is_home,
                            sender_tk,
                            explicit_tk.as_deref(),
                        )
                        .ok()
                        .flatten();
                }
                let mut wake_state = params
                    .get("wake_state")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let mut wake_mode = params
                    .get("wake_mode")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let raw_urgency =
                    Self::resolve_mail_urgency(&params, false, MailUrgency::Normal)?;
                let (urgency, _downgraded) =
                    self.apply_immediate_loop_guard(&from, &to, &thread_key, raw_urgency);
                let nudge_flag = !urgency.is_passive();
                let is_remote_bot_target = to
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/').map(|(h, _)| h))
                    .is_some_and(|t_host| {
                        !t_host.eq_ignore_ascii_case("local")
                            && !t_host.eq_ignore_ascii_case(&self.local_host_name())
                    });
                if wake_state.is_none() && (nudge_flag || is_remote_bot_target) && to.starts_with("bot:")
                {
                    wake_state = Some("pending".into());
                    if wake_mode.is_none() {
                        wake_mode = Some(
                            if nudge_flag { "auto" } else { "relay_only" }.to_string(),
                        );
                    }
                }
                let mail = self.db.send_mail(NewMailInput {
                    from_addr: from.clone(),
                    from_chat_id,
                    to_addr: to.clone(),
                    to_chat_id,
                    run_id,
                    dispatch_id,
                    item_id,
                    msg_type,
                    subject,
                    body: body.to_string(),
                    payload_json: params.get("payload").map(|v| v.to_string()),
                    reply_to_id,
                    thread_key: Some(thread_key),
                    wake_state,
                    wake_mode,
                    urgency,
                })?;
                if let Some(rest) = to.strip_prefix("bot:") {
                    let (t_host, t_slug) = rest.split_once('/').unwrap_or(("local", rest));
                    if (t_host.eq_ignore_ascii_case("local")
                        || t_host.eq_ignore_ascii_case(&self.local_host_name()))
                        && self.db.get_bot_by_slug(t_slug).ok().flatten().is_some()
                    {
                        let _ = crate::headless::write_mail_file(&self.paths.bot_home(t_slug), &mail);
                    }
                }
                Ok(json!({ "mail": mail }))
            }
            "mail.get" => {
                let id = req_str(&params, "id")?;
                let mail = self.db.get_mail(id)?;
                Ok(json!({ "mail": mail }))
            }
            "mail.pending_wakes" => {
                let to_addr = params
                    .get("to_addr")
                    .and_then(Value::as_str)
                    .map(|s| self.normalize_local_bot_addr(s))
                    .or_else(|| {
                        params
                            .get("bot_slug")
                            .and_then(Value::as_str)
                            .map(|slug| format!("bot:{}/{slug}", self.local_host_name()))
                    });
                let thread_key = params.get("thread_key").and_then(Value::as_str);
                let chat_id = params
                    .get("chat_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let max_attempts = params
                    .get("max_attempts")
                    .and_then(Value::as_u64)
                    .unwrap_or(crate::headless::MAX_WAKE_ATTEMPTS as u64) as u32;
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let urgency_filter = params
                    .get("urgency_filter")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut messages = if let (Some(to), Some(cid)) = (to_addr.as_deref(), chat_id) {
                    self.db
                        .list_pending_wakes_for_chat(to, cid, thread_key, max_attempts, limit)?
                } else {
                    self.db
                        .list_pending_wakes(to_addr.as_deref(), thread_key, max_attempts, limit)?
                };
                if let Some(uf) = urgency_filter
                    && uf.eq_ignore_ascii_case("immediate")
                {
                    messages.retain(|m| m.parsed_urgency().wakes_when_working());
                }
                Ok(json!({ "messages": messages }))
            }
            "mail.claim_wakes" => {
                let ids: Vec<String> = params
                    .get("mail_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let messages = self.db.claim_pending_wakes(&ids)?;
                Ok(json!({ "messages": messages }))
            }
            "mail.mark_wakes_delivered" => {
                let ids: Vec<String> = params
                    .get("mail_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let delivery_tag = req_str(&params, "delivery_tag")?;
                let ack = params.get("ack").and_then(Value::as_bool).unwrap_or(true);
                let updated = self.db.mark_wakes_delivered(&ids, delivery_tag, ack)?;
                if let Some(cid) = params
                    .get("chat_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = self.db.set_mails_to_chat_id_if_null(&ids, cid);
                }
                Ok(json!({ "ok": true, "updated": updated }))
            }
            "mail.requeue_wakes" => {
                let ids: Vec<String> = params
                    .get("mail_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let error = params.get("error").and_then(Value::as_str).unwrap_or("delivery_failed");
                let max_attempts = params
                    .get("max_attempts")
                    .and_then(Value::as_u64)
                    .unwrap_or(crate::headless::MAX_WAKE_ATTEMPTS as u64) as u32;
                let updated = self.db.requeue_or_fail_wakes(&ids, error, max_attempts)?;
                Ok(json!({ "ok": true, "updated": updated }))
            }
            "mail.set_wake_state" => {
                let mail_id = req_str(&params, "mail_id")?;
                let state = req_str(&params, "state")?;
                let mode = params.get("mode").and_then(Value::as_str);
                let error = params.get("error").and_then(Value::as_str);
                let only_if_unclaimed = params
                    .get("only_if_unclaimed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if only_if_unclaimed && state == "pending" {
                    let updated = self
                        .db
                        .ensure_mail_pending_if_unclaimed_with_note(mail_id, mode, error)?;
                    Ok(json!({ "ok": true, "updated": updated }))
                } else {
                    self.db.set_mail_wake_state(mail_id, state, mode, error)?;
                    Ok(json!({ "ok": true }))
                }
            }
            "mail.check" => {
                let to = self.normalize_local_bot_addr(req_str(&params, "to")?);
                let types: Vec<String> = params
                    .get("types")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let ack = params.get("ack").and_then(Value::as_str);
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let messages = self.db.check_inbox(&to, &types, ack, limit)?;
                Ok(json!({ "messages": messages }))
            }
            "mail.reply" => {
                let id = req_str(&params, "id")?;
                let body = req_str(&params, "body")?;
                let raw_from = params
                    .get("from")
                    .and_then(Value::as_str)
                    .unwrap_or("coordinator");
                let from_was_default = params
                    .get("from_was_default")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let from_chat_param = params.get("from_chat_id").and_then(Value::as_str);
                let from_pane_id = params.get("from_pane_id").and_then(Value::as_u64);
                let wake_mode = params
                    .get("wake_mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("auto");
                let orig = self
                    .db
                    .get_mail(id)?
                    .ok_or_else(|| format!("message_not_found: '{id}'"))?;
                Self::validate_replyable_sender(&orig.from_addr)?;
                let default_active_urgency = if orig.msg_type == "question" {
                    MailUrgency::Immediate
                } else {
                    MailUrgency::Normal
                };
                let raw_urgency =
                    Self::resolve_mail_urgency(&params, false, default_active_urgency)?;
                let (effective_from, resolved_from_chat_id) = if from_was_default
                    && raw_from == "coordinator"
                    && let Some(pid) = from_pane_id
                    && let Some((bot_addr, cid)) =
                        self.resolve_local_bot_chat_for_reply_addr(&orig.to_addr, pid)
                {
                    (bot_addr, Some(cid))
                } else {
                    let norm = self.normalize_from_addr(raw_from);
                    let cid = self.resolve_sender_chat_id(&norm, from_chat_param, from_pane_id);
                    (norm, cid)
                };
                let mut reply = self.db.reply_to_mail_with_chat(
                    id,
                    &effective_from,
                    resolved_from_chat_id.as_deref(),
                    body,
                )?;
                let reply_tk = reply.thread_key.as_deref().unwrap_or("home").to_string();
                let (urgency, _downgraded) = self.apply_immediate_loop_guard(
                    &effective_from,
                    &reply.to_addr,
                    &reply_tk,
                    raw_urgency,
                );
                let _ = self.db.set_mail_urgency(&reply.id, urgency);
                reply.urgency = urgency.as_str().to_string();
                let nudge = !urgency.is_passive();
                let is_remote_reply_target = reply
                    .to_addr
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/').map(|(h, _)| h))
                    .is_some_and(|t_host| {
                        !t_host.eq_ignore_ascii_case("local")
                            && !t_host.eq_ignore_ascii_case(&self.local_host_name())
                    });
                if (nudge || is_remote_reply_target)
                    && reply.wake_state.is_none()
                    && reply.to_addr.starts_with("bot:")
                {
                    let eff_mode = if nudge { wake_mode } else { "relay_only" };
                    let _ = self
                        .db
                        .set_mail_wake_state(&reply.id, "pending", Some(eff_mode), None);
                    reply.wake_state = Some("pending".into());
                    reply.wake_mode = Some(eff_mode.to_string());
                }
                if let Some(rest) = reply.to_addr.strip_prefix("bot:") {
                    let (t_host, t_slug) = rest.split_once('/').unwrap_or(("local", rest));
                    if (t_host.eq_ignore_ascii_case("local")
                        || t_host.eq_ignore_ascii_case(&self.local_host_name()))
                        && self.db.get_bot_by_slug(t_slug).ok().flatten().is_some()
                    {
                        let _ = crate::headless::write_mail_file(&self.paths.bot_home(t_slug), &reply);
                    }
                }
                Ok(json!({ "mail": reply }))
            }
            "mail.find_reply" => {
                let id = req_str(&params, "id")?;
                let reply = self.db.find_reply_for(id)?;
                Ok(json!({ "reply": reply }))
            }
            "mail.mark_delivered" => {
                let mail_id = req_str(&params, "mail_id")?;
                let delivery_tag = req_str(&params, "delivery_tag")?;
                let ack = params.get("ack").and_then(Value::as_bool).unwrap_or(true);
                let updated = self.db.mark_mail_delivered(mail_id, delivery_tag, ack)?;
                if let Some(cid) = params
                    .get("chat_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = self
                        .db
                        .set_mails_to_chat_id_if_null(&[mail_id.to_string()], cid);
                }
                Ok(json!({ "ok": true, "updated": updated }))
            }
            "mail.set_to_chat_id" => {
                let ids: Vec<String> = params
                    .get("mail_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let chat_id = req_str(&params, "chat_id")?;
                let updated = self.db.set_mails_to_chat_id_if_null(&ids, chat_id)?;
                Ok(json!({ "ok": true, "updated": updated }))
            }
            "mail.list_for_bot" => {
                let slug = req_str(&params, "slug")?;
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let bot_addr = format!("bot:{}/{slug}", self.local_host_name());
                let alias_addr = format!("bot:local/{slug}");
                let messages = self.db.list_bot_mails(&bot_addr, &alias_addr, limit)?;
                Ok(json!({ "messages": messages }))
            }
            "mail.arm_wake" => {
                let mail_id = req_str(&params, "mail_id")?;
                let wake_mode = params
                    .get("wake_mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("auto");
                let mail = self
                    .db
                    .reset_and_arm_mail_for_wake(mail_id, wake_mode)?
                    .ok_or_else(|| format!("message_not_found: '{mail_id}'"))?;
                if let Some(rest) = mail.to_addr.strip_prefix("bot:") {
                    let (t_host, t_slug) = rest.split_once('/').unwrap_or(("local", rest));
                    if (t_host.eq_ignore_ascii_case("local")
                        || t_host.eq_ignore_ascii_case(&self.local_host_name()))
                        && self.db.get_bot_by_slug(t_slug).ok().flatten().is_some()
                    {
                        let _ = crate::headless::write_mail_file(&self.paths.bot_home(t_slug), &mail);
                    }
                }
                Ok(json!({ "mail": mail }))
            }
            "mail.ack" => {
                let mail_id = req_str(&params, "mail_id")?;
                let acked = self.db.ack_mail_by_id(mail_id)?;
                Ok(json!({ "ok": true, "acked": acked }))
            }
            "mail.passive_notes" => {
                let to = self.normalize_local_bot_addr(req_str(&params, "to_addr")?);
                let slug = to
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/').map(|(_, s)| s))
                    .unwrap_or("");
                let alias_addr = if slug.is_empty() {
                    to.clone()
                } else {
                    format!("bot:local/{slug}")
                };
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(5) as usize;
                let messages = self.db.list_unacked_passive_notes(&to, &alias_addr, limit)?;
                if !slug.is_empty() && self.db.get_bot_by_slug(slug).ok().flatten().is_some() {
                    let home = self.paths.bot_home(slug);
                    for m in &messages {
                        let _ = crate::headless::write_mail_file(&home, m);
                    }
                }
                Ok(json!({ "messages": messages }))
            }
            "mail.mark_passive_acked" => {
                let ids: Vec<String> = params
                    .get("mail_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let delivery_tag = params
                    .get("delivery_tag")
                    .and_then(Value::as_str)
                    .unwrap_or("passive_digest");
                let updated = self.db.mark_passive_mails_acked(&ids, delivery_tag)?;
                Ok(json!({ "ok": true, "updated": updated }))
            }
            "auto.create" => {
                let slug = req_str(&params, "slug")?;
                let name = req_str(&params, "name")?;
                let description = params
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let trigger_kind = req_str(&params, "trigger_kind")?;
                let prompt = params
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let trigger_spec = params
                    .get("trigger_spec")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let target_chat_mode = params
                    .get("target_chat_mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("new")
                    .to_string();
                if target_chat_mode != "home" && target_chat_mode != "new" {
                    return Err("invalid_params: target_chat_mode must be 'home' or 'new'".into());
                }
                let exec_config: AutomationExecConfig = params
                    .get("exec_config")
                    .filter(|v| !v.is_null())
                    .map(|v| {
                        serde_json::from_value::<AutomationExecConfig>(v.clone())
                            .map_err(|e| format!("invalid_params: exec_config: {e}"))
                    })
                    .transpose()?
                    .unwrap_or_default()
                    .normalized();
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let now = now_unix_ms();
                let next_run_at = compute_initial_next_run(trigger_kind, &trigger_spec, now)?;
                let expires_at = params
                    .get("expires_in")
                    .and_then(Value::as_str)
                    .and_then(|d| cron::parse_duration_ms(d).ok())
                    .map(|ms| now + ms);
                let mut automation = self.db.create_automation(NewAutomationInput {
                    bot_id: rec.id,
                    name: name.to_string(),
                    description,
                    trigger_kind: trigger_kind.to_string(),
                    trigger_spec,
                    target_chat_mode,
                    prompt,
                    exec_config,
                    linked_item_id: params.get("linked_item_id").and_then(Value::as_i64),
                    next_run_at,
                    expires_at,
                })?;
                let cur_host = self.local_host_name();
                normalize_automation_bot_ref(&mut automation, &cur_host);
                Ok(json!({ "automation": automation }))
            }
            "auto.update" => {
                let id = req_str(&params, "id")?;
                let existing = self
                    .db
                    .get_automation(id)?
                    .ok_or_else(|| format!("automation_not_found: '{id}'"))?;
                let name = match params.get("name") {
                    Some(v) => v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "invalid_params: 'name' cannot be empty".to_string())?
                        .to_string(),
                    None => existing.name.clone(),
                };
                let description = match params.get("description") {
                    Some(v) => v.as_str().unwrap_or("").trim().to_string(),
                    None => existing.description.clone(),
                };
                let trigger_kind = match params.get("trigger_kind") {
                    Some(v) => v
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            "invalid_params: 'trigger_kind' cannot be empty".to_string()
                        })?
                        .to_string(),
                    None => existing.trigger_kind.clone(),
                };
                let trigger_spec = match params.get("trigger_spec") {
                    Some(v) => v.clone(),
                    None => existing.trigger_spec.clone(),
                };
                let target_chat_mode = match params.get("target_chat_mode") {
                    Some(v) if !v.is_null() => {
                        let m = v.as_str().map(str::trim).unwrap_or("");
                        if m != "home" && m != "new" {
                            return Err(
                                "invalid_params: target_chat_mode must be 'home' or 'new'".into(),
                            );
                        }
                        m.to_string()
                    }
                    _ => existing.target_chat_mode.clone(),
                };
                let prompt = params
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| existing.prompt.clone());
                let exec_config = match params.get("exec_config") {
                    Some(v) if v.is_null() => AutomationExecConfig::default(),
                    Some(v) => serde_json::from_value::<AutomationExecConfig>(v.clone())
                        .map_err(|e| format!("invalid_params: exec_config: {e}"))?
                        .normalized(),
                    None => existing.exec_config.clone(),
                };
                let linked_item_id = if params
                    .as_object()
                    .is_some_and(|m| m.contains_key("linked_item_id"))
                {
                    params.get("linked_item_id").and_then(Value::as_i64)
                } else {
                    existing.linked_item_id
                };
                let now = now_unix_ms();
                let expires_at = if params
                    .get("clear_expires")
                    .and_then(Value::as_bool)
                    == Some(true)
                    || params.get("expires_in").is_some_and(Value::is_null)
                {
                    None
                } else if let Some(d) = params.get("expires_in").and_then(Value::as_str) {
                    Some(now + cron::parse_duration_ms(d)?)
                } else {
                    existing.expires_at
                };
                let enabled = params.get("enabled").and_then(Value::as_bool);
                let computed_next = compute_initial_next_run(&trigger_kind, &trigger_spec, now)?;
                let schedule_changed =
                    trigger_kind != existing.trigger_kind || trigger_spec != existing.trigger_spec;
                let effective_enabled = enabled.unwrap_or(existing.enabled);
                let next_run_at = if schedule_changed {
                    computed_next
                } else if existing.next_run_at.is_none()
                    && effective_enabled
                    && trigger_kind != "tern_event"
                {
                    computed_next
                } else {
                    existing.next_run_at
                };
                let mut automation = self.db.update_automation(UpdateAutomationInput {
                    id: id.to_string(),
                    name,
                    description,
                    trigger_kind,
                    trigger_spec,
                    target_chat_mode,
                    prompt,
                    exec_config,
                    linked_item_id,
                    next_run_at,
                    expires_at,
                    enabled,
                })?;
                let cur_host = self.local_host_name();
                normalize_automation_bot_ref(&mut automation, &cur_host);
                Ok(json!({ "automation": automation }))
            }
            "auto.defaults_get" => {
                let defaults = self.db.get_automation_defaults()?;
                Ok(json!({ "defaults": defaults }))
            }
            "auto.defaults_set" => {
                let cfg_val = params
                    .get("config")
                    .cloned()
                    .unwrap_or_else(|| params.clone());
                let cfg: AutomationExecConfig = serde_json::from_value(cfg_val)
                    .map_err(|e| format!("invalid_params: config: {e}"))?;
                let saved = self.db.set_automation_defaults(&cfg)?;
                Ok(json!({ "defaults": saved }))
            }
            "auto.report" => {
                let run_id = req_str(&params, "run_id")?;
                let status = params
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("succeeded");
                let summary = req_str(&params, "summary")?;
                let run = self.db.report_automation_run(run_id, status, summary)?;
                Ok(json!({ "run": run }))
            }
            "auto.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let mut autos = self.db.list_automations(slug)?;
                let cur_host = self.local_host_name();
                for a in &mut autos {
                    normalize_automation_bot_ref(a, &cur_host);
                }
                Ok(json!({ "automations": autos }))
            }
            "auto.toggle" => {
                let id = req_str(&params, "id")?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let mut automation = self.db.set_automation_enabled(id, enabled)?;
                let cur_host = self.local_host_name();
                normalize_automation_bot_ref(&mut automation, &cur_host);
                Ok(json!({ "automation": automation }))
            }
            "auto.delete" => {
                let id = req_str(&params, "id")?;
                let deleted = self.db.delete_automation(id)?;
                Ok(json!({ "deleted": deleted }))
            }
            "auto.history" => {
                let id = req_str(&params, "id")?;
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let runs = self.db.list_automation_runs(id, limit)?;
                Ok(json!({ "runs": runs }))
            }
            "auto.run_now" => {
                let id = req_str(&params, "id")?;
                if crate::daemon::read_daemon_endpoint(&self.paths).is_some() {
                    return crate::daemon::call_daemon_rpc(
                        &self.paths,
                        "hub.auto_run_now",
                        json!({ "id": id }),
                    );
                }
                let eng = std::sync::Arc::new(LocalEngine::open(self.paths.clone())?);
                let hub = std::sync::Arc::new(crate::hub::Hub::new(eng));
                let auto = hub
                    .engine
                    .db
                    .get_automation(id)?
                    .ok_or_else(|| format!("automation_not_found: '{id}'"))?;
                let summary = crate::scheduler::execute_automation_now(
                    &hub,
                    &hub.scheduler_state,
                    &auto,
                )?;
                Ok(json!({ "ok": true, "summary": summary }))
            }
            "groups.create" => {
                let name = req_str(&params, "name")?;
                let member_specs: Vec<String> = params
                    .get("members")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let local_name = self.local_host_name();
                let mut resolved = Vec::new();
                for spec in member_specs {
                    if let Ok(br) = tern_bot_proto::BotRef::parse(&spec) {
                        let host = if br.host == "local" {
                            local_name.clone()
                        } else {
                            br.host
                        };
                        let is_remote = !host.eq_ignore_ascii_case(&local_name);
                        let bot_name = if !is_remote {
                            self.db
                                .get_bot_by_slug(&br.slug)?
                                .map(|b| b.name)
                                .unwrap_or_else(|| br.slug.clone())
                        } else {
                            br.slug.clone()
                        };
                        resolved.push((host, br.slug, bot_name, is_remote));
                    }
                }
                let group = self.db.create_group(name, &local_name, &resolved)?;
                Ok(json!({ "group": group }))
            }
            "groups.list" => {
                let groups = self.db.list_groups()?;
                Ok(json!({ "groups": groups }))
            }
            "groups.show" => {
                let id = req_str(&params, "id")?;
                let group = self
                    .db
                    .find_group_by_id_or_name(id)?
                    .ok_or_else(|| format!("group_not_found: '{id}'"))?;
                Ok(json!({ "group": group }))
            }
            "groups.add_member" => {
                let group_id = req_str(&params, "group_id")?;
                let bot_ref_raw = req_str(&params, "bot")?;
                let br = tern_bot_proto::BotRef::parse(bot_ref_raw)?;
                let local_name = self.local_host_name();
                let host = if br.host == "local" {
                    local_name.clone()
                } else {
                    br.host
                };
                let is_remote = !host.eq_ignore_ascii_case(&local_name);
                let bot_name = params
                    .get("bot_name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        if !is_remote {
                            self.db
                                .get_bot_by_slug(&br.slug)
                                .ok()
                                .flatten()
                                .map(|b| b.name)
                                .unwrap_or_else(|| br.slug.clone())
                        } else {
                            br.slug.clone()
                        }
                    });
                let group =
                    self.db
                        .add_group_member(group_id, &host, &br.slug, &bot_name, is_remote)?;
                Ok(json!({ "group": group }))
            }
            "groups.remove_member" => {
                let group_id = req_str(&params, "group_id")?;
                let bot_ref_raw = req_str(&params, "bot")?;
                let br = tern_bot_proto::BotRef::parse(bot_ref_raw)?;
                let host = if br.host == "local" {
                    self.local_host_name()
                } else {
                    br.host
                };
                let removed = self.db.remove_group_member(group_id, &host, &br.slug)?;
                Ok(json!({ "removed": removed }))
            }
            "groups.delete" => {
                let id = req_str(&params, "id")?;
                let group = self
                    .db
                    .find_group_by_id_or_name(id)?
                    .ok_or_else(|| format!("group_not_found: '{id}'"))?;
                let deleted = self.db.delete_group(&group.id)?;
                Ok(json!({ "deleted": deleted }))
            }
            "groups.messages" => {
                let group_id = req_str(&params, "group_id")?;
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let messages = self.db.list_group_messages(group_id, limit)?;
                Ok(json!({ "messages": messages }))
            }
            "groups.deliver_mention" => {
                let group_id = req_str(&params, "group_id")?;
                let group_name = params
                    .get("group_name")
                    .and_then(Value::as_str)
                    .unwrap_or(group_id);
                let bot_slug = req_str(&params, "bot_slug")?;
                let author_ref = params
                    .get("author_ref")
                    .and_then(Value::as_str)
                    .unwrap_or("owner");
                let text = params.get("text").and_then(Value::as_str).unwrap_or("");
                let next_depth = params
                    .get("handoff_depth")
                    .and_then(Value::as_u64)
                    .unwrap_or(1);
                let rec = self
                    .db
                    .get_bot_by_slug(bot_slug)?
                    .ok_or_else(|| format!("bot_not_found: '{bot_slug}'"))?;
                let body = crate::groups::group_mention_body(
                    group_name,
                    group_id,
                    author_ref,
                    next_depth,
                    text,
                    &format!("{}/{}", rec.host_name, rec.slug),
                );
                let wake_mode = params
                    .get("wake_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_string();
                let mail = self.db.send_mail(NewMailInput {
                    from_addr: format!("group:{group_id}"),
                    from_chat_id: None,
                    to_addr: format!("bot:{}/{}", self.local_host_name(), rec.slug),
                    to_chat_id: None,
                    run_id: None,
                    dispatch_id: None,
                    item_id: None,
                    msg_type: "group_mention".into(),
                    subject: format!("Group {group_name} mention"),
                    body,
                    payload_json: Some(params.to_string()),
                    reply_to_id: None,
                    thread_key: Some(format!("group:{group_id}")),
                    wake_state: Some("pending".into()),
                    wake_mode: Some(wake_mode),
                    urgency: MailUrgency::Normal,
                })?;
                let _ = crate::headless::write_mail_file(&self.paths.bot_home(&rec.slug), &mail);
                Ok(json!({ "ok": true, "mail_id": mail.id, "mail": mail }))
            }
            "connectors.create" => {
                let slug = req_str(&params, "slug")?;
                let kind = req_str(&params, "kind")?;
                if !matches!(
                    kind,
                    "telegram" | "slack" | "discord" | "github" | "webhook"
                ) {
                    return Err(format!("invalid_connector_kind: '{kind}'"));
                }
                let config = params
                    .get("config")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let rec = self
                    .db
                    .get_bot_by_slug(slug)?
                    .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
                let created = self.db.create_connector(&rec.id, kind, config)?;
                Ok(json!({ "connector": created.to_summary() }))
            }
            "connectors.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let list: Vec<_> = self
                    .db
                    .list_connectors(slug)?
                    .into_iter()
                    .map(|c| c.to_summary())
                    .collect();
                Ok(json!({ "connectors": list }))
            }
            "connectors.toggle" => {
                let id = req_str(&params, "id")?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let rec = self.db.set_connector_enabled(id, enabled)?;
                Ok(json!({ "connector": rec.to_summary() }))
            }
            "connectors.delete" => {
                let id = req_str(&params, "id")?;
                let deleted = self.db.delete_connector(id)?;
                Ok(json!({ "deleted": deleted }))
            }
            "members.list" => {
                let slug = params.get("slug").and_then(Value::as_str);
                let members = self.db.list_bot_members(slug)?;
                Ok(json!({ "members": members }))
            }
            "members.set_allowed" => {
                let id = req_str(&params, "id")?;
                let allowed = params
                    .get("allowed")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let member = self.db.set_member_allowed(id, allowed)?;
                Ok(json!({ "member": member }))
            }
            _ => Err(format!("unknown_method: '{method}'")),
        }
    }
}

fn normalize_automation_bot_ref(a: &mut tern_bot_proto::AutomationSummary, local_name: &str) {
    if local_name != "local"
        && let Some((host, slug)) = a.bot_ref.split_once('/')
        && host == "local"
    {
        a.bot_ref = format!("{local_name}/{slug}");
    }
}

fn req_str<'a>(params: &'a Value, field: &str) -> Result<&'a str, String> {
    params
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("invalid_params: missing '{field}'"))
}

fn split_err(err: &str) -> (&str, &str) {
    if let Some((code, msg)) = err.split_once(':') {
        (code.trim(), msg.trim())
    } else {
        ("error", err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headless::{HeadlessLockInfo, headless_lock_path, write_lock_info};

    fn temp_engine(tag: &str) -> LocalEngine {
        let dir = std::env::temp_dir().join(format!(
            "tern_bot_eng_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&dir);
        let eng = LocalEngine::open(Paths { root: dir }).unwrap();
        eng.set_local_host_name("TT-PC-2");
        eng
    }

    fn create_test_bot(eng: &LocalEngine, slug: &str) -> BotSummary {
        eng.create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: slug.into(),
            slug: Some(slug.into()),
            purpose: "test".into(),
            template: None,
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: Some(BotRole::WorkerBot),
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap()
    }

    #[test]
    fn prepare_open_chat_omits_generic_tab_titles() {
        let eng = temp_engine("open_chat_titles");
        let bot = create_test_bot(&eng, "titlebot");

        let unnamed = eng
            .prepare_open_chat(&bot.slug, None, true, None, None, true)
            .unwrap();
        assert_eq!(unnamed.chat.title, "New Task Chat");
        match unnamed.op {
            UiCommandOp::OpenBotChat { tab_title, .. } => assert_eq!(tab_title, None),
            other => panic!("expected OpenBotChat, got {other:?}"),
        }

        let explicit_placeholder = eng
            .prepare_open_chat(&bot.slug, None, true, Some("New Task Chat"), None, true)
            .unwrap();
        match explicit_placeholder.op {
            UiCommandOp::OpenBotChat { tab_title, .. } => assert_eq!(tab_title, None),
            other => panic!("expected OpenBotChat, got {other:?}"),
        }

        let custom = eng
            .prepare_open_chat(&bot.slug, None, true, Some("Refactor Auth API"), None, true)
            .unwrap();
        match custom.op {
            UiCommandOp::OpenBotChat { tab_title, .. } => {
                assert_eq!(tab_title.as_deref(), Some("Refactor Auth API"));
            }
            other => panic!("expected OpenBotChat, got {other:?}"),
        }

        let thread_chat = eng
            .db
            .create_thread_chat(
                &bot.id,
                "thread",
                "Item #8",
                "omp",
                Some(format!("bot:{}", bot.slug)),
                Some("item:8"),
                None,
            )
            .unwrap();
        let reopened_thread = eng
            .prepare_open_chat(&bot.slug, Some(&thread_chat.id), false, None, None, true)
            .unwrap();
        match reopened_thread.op {
            UiCommandOp::OpenBotChat { tab_title, .. } => {
                assert_eq!(tab_title.as_deref(), Some("Item #8"));
            }
            other => panic!("expected OpenBotChat, got {other:?}"),
        }

        let reopened_generic = eng
            .prepare_open_chat(&bot.slug, Some(&unnamed.chat.id), false, None, None, true)
            .unwrap();
        match reopened_generic.op {
            UiCommandOp::OpenBotChat { tab_title, .. } => assert_eq!(tab_title, None),
            other => panic!("expected OpenBotChat, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&eng.paths.root);
    }

    #[test]
    fn prepare_promote_headless_omits_generic_tab_titles() {
        let eng = temp_engine("promote_titles");
        let bot = create_test_bot(&eng, "promotebot");
        let bot_home = eng.paths.bot_home(&bot.slug);

        let generic_chat = eng
            .db
            .create_thread_chat(
                &bot.id,
                "task",
                "New Task Chat",
                "omp",
                Some(format!("bot:{}", bot.slug)),
                None,
                None,
            )
            .unwrap();
        let item_chat = eng
            .db
            .create_thread_chat(
                &bot.id,
                "thread",
                "Item #42",
                "omp",
                Some(format!("bot:{}", bot.slug)),
                Some("item:42"),
                None,
            )
            .unwrap();

        let lp_generic = headless_lock_path(&bot_home, &generic_chat.id);
        fs::create_dir_all(lp_generic.parent().unwrap()).unwrap();
        write_lock_info(
            &lp_generic,
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: Some(101),
                tern_session_name: Some("hl:promotebot".into()),
                started_at: now_unix_ms(),
                agent: "omp".into(),
                thread_key: "task".into(),
            },
        )
        .unwrap();
        let prep_generic = eng
            .prepare_promote_headless(&bot.slug, &generic_chat.id, true)
            .unwrap();
        match prep_generic.op {
            UiCommandOp::PromoteHeadlessPane { tab_title, .. } => assert_eq!(tab_title, None),
            other => panic!("expected PromoteHeadlessPane, got {other:?}"),
        }

        let lp_item = headless_lock_path(&bot_home, &item_chat.id);
        write_lock_info(
            &lp_item,
            &HeadlessLockInfo {
                pid: std::process::id(),
                child_pid: None,
                tern_pane_id: Some(102),
                tern_session_name: Some("hl:promotebot".into()),
                started_at: now_unix_ms(),
                agent: "omp".into(),
                thread_key: "item:42".into(),
            },
        )
        .unwrap();
        let prep_item = eng
            .prepare_promote_headless(&bot.slug, &item_chat.id, true)
            .unwrap();
        match prep_item.op {
            UiCommandOp::PromoteHeadlessPane { tab_title, .. } => {
                assert_eq!(tab_title.as_deref(), Some("Item #42"));
            }
            other => panic!("expected PromoteHeadlessPane, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&eng.paths.root);
    }
}
