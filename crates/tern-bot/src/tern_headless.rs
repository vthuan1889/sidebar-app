use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tern_bot_proto::BotAgent;
#[cfg(test)]
use tern_bot_proto::BotChatSummary;

use crate::adapters::{AgentLaunchSpec, LaunchOverrides, build_tern_headless_launch_spec};
use crate::engine::LocalEngine;
use crate::headless::{
    HeadlessLockInfo, HeadlessLoopSummary, LEASE_HEARTBEAT_INTERVAL,
    MAX_HEADLESS_CONCURRENT_PER_BOT, MAX_WAKE_ATTEMPTS, acquire_chat_lock, chat_match_thread_key,
    clear_handoff_marker, complete_headless_turn_delivery, has_handoff_marker,
    notify_local_daemon, prepare_headless_turn_payload, truncate_chars, write_lock_info,
};
use crate::paths::{atomic_write_text, now_unix_ms};

pub const DEFAULT_TERN_HEADLESS_MAX_TURN_SECS: u64 = 1800;
pub const DEFAULT_TERN_HEADLESS_HARD_MAX_SECS: u64 = 7200;
pub const DEFAULT_TERN_HEADLESS_IDLE_TTL_SECS: u64 = 90;
const _: () = assert!(
    DEFAULT_TERN_HEADLESS_HARD_MAX_SECS >= DEFAULT_TERN_HEADLESS_MAX_TURN_SECS,
    "hard max turn timeout must be >= inactivity timeout"
);
const _: () = assert!(
    LEASE_HEARTBEAT_INTERVAL.as_secs() * 3 <= DEFAULT_TERN_HEADLESS_MAX_TURN_SECS,
    "lease heartbeat must fire at least 3x before inactivity timeout"
);
const TERN_CLI_TIMEOUT: Duration = Duration::from_secs(10);
const TERN_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn apply_hidden_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

pub fn tern_headless_max_turn_timeout() -> Duration {
    let secs = std::env::var("TERN_BOT_HEADLESS_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_TERN_HEADLESS_MAX_TURN_SECS);
    Duration::from_secs(secs)
}

pub fn tern_headless_hard_max_turn_timeout(inactivity_timeout: Duration) -> Duration {
    let secs = std::env::var("TERN_BOT_HEADLESS_HARD_MAX_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_TERN_HEADLESS_HARD_MAX_SECS);
    Duration::from_secs(secs).max(inactivity_timeout)
}

pub fn evaluate_turn_timeout(
    turn_elapsed: Duration,
    idle_elapsed: Duration,
    inactivity_timeout: Duration,
    hard_max_timeout: Duration,
    agent: &str,
) -> Option<String> {
    if turn_elapsed >= hard_max_timeout {
        Some(format!(
            "headless_timeout: agent '{agent}' exceeded hard cap {}s",
            hard_max_timeout.as_secs()
        ))
    } else if idle_elapsed >= inactivity_timeout {
        Some(format!(
            "headless_timeout: agent '{agent}' exceeded {}s without activity",
            inactivity_timeout.as_secs()
        ))
    } else {
        None
    }
}

pub fn tern_headless_idle_ttl() -> Duration {
    let secs = std::env::var("TERN_BOT_HEADLESS_IDLE_TTL_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_TERN_HEADLESS_IDLE_TTL_SECS);
    Duration::from_secs(secs)
}

const AGY_LOGIN_SCREEN_MARKERS: &[&str] = &[
    "You are currently not signed in",
    "Select login method:",
    "Waiting for you to sign in",
    "Completing authentication",
    "Authentication expired",
    "Open the following URL in your local browser to authenticate",
    "Click here to authenticate",
    "Sign in required",
    "Signing in...",
    "Continue with Google",
    "Use enterprise SSO",
];

const AGY_LOGIN_SCREEN_STRONG_LINES: &[&str] = &[
    "You are currently not signed in.",
    "Welcome to the Antigravity CLI. You are currently not signed in.",
    "Welcome back! You are currently not signed in.",
    "Select login method:",
    "Waiting for you to sign in...",
    "Completing authentication...",
    "Authentication expired. Please log back in.",
    "Open the following URL in your local browser to authenticate:",
    "Click here to authenticate",
    "Sign in required",
];

fn is_agy_login_or_refresh_screen(raw_text: &str) -> bool {
    let marker_count = AGY_LOGIN_SCREEN_MARKERS
        .iter()
        .filter(|marker| raw_text.contains(**marker))
        .count();
    if marker_count >= 2 {
        return true;
    }
    raw_text
        .lines()
        .map(str::trim)
        .any(|line| AGY_LOGIN_SCREEN_STRONG_LINES.contains(&line))
}

fn status_idle_turn_outcome(
    agent: &BotAgent,
    saw_working: bool,
    outcome: Option<&str>,
    elapsed: Duration,
    on_login_screen: bool,
) -> Option<(&'static str, Option<String>)> {
    let explicit = matches!(outcome, Some("done" | "error"));
    let done_fast = explicit && elapsed >= Duration::from_millis(1500);
    // agy's login/token-refresh screen can surface as a bare idle after working,
    // or leave a stale done outcome; only a real done/error ends the turn.
    let finished = if *agent == BotAgent::Agy {
        explicit && !(outcome == Some("done") && on_login_screen)
    } else {
        saw_working || done_fast
    };
    if !finished {
        return None;
    }
    if outcome == Some("error") {
        Some(("failed", Some("headless_turn_error".into())))
    } else {
        Some(("completed", None))
    }
}

pub fn backend_disabled_by_env() -> bool {
    std::env::var("TERN_BOT_HEADLESS_BACKEND")
        .ok()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("print"))
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn resolve_tern_exe() -> Option<PathBuf> {
    if backend_disabled_by_env() {
        return None;
    }
    for env_key in ["TERN_BOT_TERN_BIN", "TERN_EXE"] {
        if let Ok(raw) = std::env::var(env_key) {
            let p = PathBuf::from(raw.trim());
            if p.is_file() {
                return Some(p);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(p) = find_in_path(&["tern.com", "tern.exe"]) {
            return Some(p);
        }
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data).join("Programs").join("Tern");
            for name in ["tern.com", "tern.exe"] {
                let cand = base.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = find_in_path(&["tern"]) {
            return Some(p);
        }
        if let Ok(home) = std::env::var("HOME") {
            let h = PathBuf::from(home);
            for rel in [".local/bin/tern", ".local/share/tern/build/tern"] {
                let cand = h.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn run_tern_cmd(tern_exe: &Path, args: &[String], timeout: Duration) -> Result<String, String> {
    let mut cmd = Command::new(tern_exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_hidden_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn tern {:?} failed: {e}", args.first().map(String::as_str).unwrap_or("")))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = stdout_pipe {
            let _ = std::io::Read::read_to_string(&mut BufReader::new(p), &mut s);
        }
        s
    });
    let err_t = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(p) = stderr_pipe {
            let _ = std::io::Read::read_to_string(&mut BufReader::new(p), &mut s);
        }
        s
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_t.join();
                    let _ = err_t.join();
                    return Err(format!(
                        "tern {:?} timed out after {}ms",
                        args.first().map(String::as_str).unwrap_or(""),
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = out_t.join();
                let _ = err_t.join();
                return Err(format!("wait tern failed: {e}"));
            }
        }
    };
    let stdout = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    if !status.success() {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        return Err(format!(
            "tern {} failed ({status}): {detail}",
            args.first().map(String::as_str).unwrap_or("")
        ));
    }
    Ok(stdout)
}

pub fn is_tern_daemon_available() -> Option<PathBuf> {
    if backend_disabled_by_env() {
        return None;
    }
    let exe = resolve_tern_exe()?;
    let args = vec!["ls".to_string(), "--json".to_string()];
    run_tern_cmd(&exe, &args, TERN_PROBE_TIMEOUT)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.get("sessions").is_some())
        .map(|_| exe)
}

pub fn tern_plugin_data_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("TERN_AGY_DATA_DIR") {
        let p = PathBuf::from(explicit.trim());
        if !explicit.trim().is_empty() {
            return Some(p);
        }
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")?;
        Some(
            PathBuf::from(base)
                .join("Tern")
                .join("plugin-data")
                .join("sidebar-app"),
        )
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Tern")
                .join("plugin-data")
                .join("sidebar-app"),
        )
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state"))
            })?;
        Some(base.join("tern").join("plugin-data").join("sidebar-app"))
    }
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn write_pending_bot_env_at(
    data_dir: &Path,
    cwd: &str,
    env: &HashMap<String, String>,
    now_sec: i64,
) -> Result<(), String> {
    let mut filtered = serde_json::Map::new();
    for (k, v) in env {
        if k.starts_with("TERN_BOT_")
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            filtered.insert(k.clone(), Value::String(v.clone()));
        }
    }
    if filtered.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(data_dir).map_err(|e| format!("create plugin data dir failed: {e}"))?;
    let path = data_dir.join("pending-bot-env.json");
    let mut entries: Vec<Value> = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|item| {
            item.get("expires_at")
                .and_then(Value::as_i64)
                .is_some_and(|exp| exp >= now_sec)
        })
        .collect();
    entries.push(json!({
        "cwd": cwd,
        "env": Value::Object(filtered),
        "expires_at": now_sec + 20,
    }));
    let encoded =
        serde_json::to_string(&entries).map_err(|e| format!("encode pending-bot-env: {e}"))?;
    atomic_write_text(&path, &encoded, false)
        .map_err(|e| format!("write pending-bot-env failed: {e}"))
}

pub fn write_pending_bot_env(cwd: &str, env: &HashMap<String, String>) -> Result<(), String> {
    let Some(dir) = tern_plugin_data_dir() else {
        return Ok(());
    };
    write_pending_bot_env_at(&dir, cwd, env, unix_now_secs())
}

pub fn build_tern_new_argv_for_os(spec: &AgentLaunchSpec, is_windows: bool) -> Vec<String> {
    let mut argv = Vec::new();
    if !is_windows {
        let mut keys: Vec<&String> = spec
            .env
            .keys()
            .filter(|k| {
                k.starts_with("TERN_BOT_")
                    && k.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
            .collect();
        keys.sort();
        if !keys.is_empty() {
            argv.push("env".to_string());
            for k in keys {
                let v = spec.env[k].replace(['\r', '\n'], " ");
                argv.push(format!("{k}={v}"));
            }
        }
    }
    argv.push(spec.program.clone());
    argv.extend(spec.args.iter().cloned());
    argv
}

pub fn build_tern_new_argv(spec: &AgentLaunchSpec) -> Vec<String> {
    build_tern_new_argv_for_os(spec, cfg!(windows))
}

#[derive(Clone, Debug)]
struct TernSessionInfo {
    name: String,
    block_ids: Vec<u64>,
}

fn list_sessions_json(tern_exe: &Path) -> Result<Vec<TernSessionInfo>, String> {
    let out = run_tern_cmd(
        tern_exe,
        &["ls".to_string(), "--json".to_string()],
        TERN_CLI_TIMEOUT,
    )?;
    let val: Value =
        serde_json::from_str(&out).map_err(|e| format!("parse tern ls json failed: {e}"))?;
    let mut sessions = Vec::new();
    if let Some(arr) = val.get("sessions").and_then(Value::as_array) {
        for s in arr {
            let name = s
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut block_ids = Vec::new();
            if let Some(tabs) = s.get("tabs").and_then(Value::as_array) {
                for t in tabs {
                    if let Some(blocks) = t.get("blocks").and_then(Value::as_array) {
                        for b in blocks {
                            if let Some(bid) = b.get("id").and_then(Value::as_u64) {
                                block_ids.push(bid);
                            }
                        }
                    }
                }
            }
            sessions.push(TernSessionInfo { name, block_ids });
        }
    }
    Ok(sessions)
}

pub fn is_block_alive(tern_exe: &Path, block_id: u64) -> bool {
    list_sessions_json(tern_exe)
        .map(|list| list.iter().any(|s| s.block_ids.contains(&block_id)))
        .unwrap_or(false)
}

fn extract_block_id(raw_json: &str) -> Option<u64> {
    let val: Value = serde_json::from_str(raw_json).ok()?;
    for key in ["block", "block_id", "pane_id", "id"] {
        if let Some(v) = val.get(key).and_then(Value::as_u64)
            && v > 0
        {
            return Some(v);
        }
    }
    None
}

pub fn spawn_bg_pane(
    tern_exe: &Path,
    session_name: &str,
    _chat_id: &str,
    spec: &AgentLaunchSpec,
) -> Result<u64, String> {
    let _ = write_pending_bot_env(&spec.cwd, &spec.env);
    let before = list_sessions_json(tern_exe).unwrap_or_default();
    let session_exists = before.iter().any(|s| s.name == session_name);
    let mut before_ids = std::collections::HashSet::new();
    for s in &before {
        for bid in &s.block_ids {
            before_ids.insert(*bid);
        }
    }

    let launch_argv = build_tern_new_argv(spec);
    let build_args = |as_tab: bool| -> Vec<String> {
        let mut a = vec![
            "new".to_string(),
            if as_tab { "tab" } else { "session" }.to_string(),
            session_name.to_string(),
        ];
        if !spec.cwd.trim().is_empty() && Path::new(&spec.cwd).is_dir() {
            a.push("--cwd".to_string());
            a.push(spec.cwd.clone());
        }
        a.push("--json".to_string());
        a.push("--".to_string());
        a.extend(launch_argv.iter().cloned());
        a
    };

    let out = match run_tern_cmd(tern_exe, &build_args(session_exists), Duration::from_secs(15)) {
        Ok(s) => s,
        Err(_e) if session_exists => {
            run_tern_cmd(tern_exe, &build_args(false), Duration::from_secs(15))?
        }
        Err(e) => return Err(e),
    };

    let mut block_id = extract_block_id(&out);
    if block_id.is_none()
        && let Ok(after) = list_sessions_json(tern_exe)
        && let Some(sess) = after.iter().find(|s| s.name == session_name)
    {
        block_id = sess
            .block_ids
            .iter()
            .copied()
            .find(|id| !before_ids.contains(id));
    }
    let block_id = block_id.ok_or_else(|| "tern new did not return a block id".to_string())?;
    // NOTE: Do NOT call `tern rename <block> "chat:<id>"` here — in tern 1.0.6,
    // `tern rename <block_id> <name>` renames the entire parent session (`hl:<slug>` -> `chat:<id>`).
    // `plugin/lib/bot_bridge.luau` resolves the pane via `source_pane_id` / low-20-bit match / cmd needle.
    Ok(block_id)
}

pub fn send_prompt_to_block(tern_exe: &Path, block_id: u64, prompt: &str) -> Result<(), String> {
    let flat = prompt
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.is_empty() {
        return Ok(());
    }
    run_tern_cmd(
        tern_exe,
        &[
            "send".to_string(),
            block_id.to_string(),
            "paste".to_string(),
            flat,
            "--json".to_string(),
        ],
        TERN_CLI_TIMEOUT,
    )?;
    std::thread::sleep(Duration::from_millis(80));
    run_tern_cmd(
        tern_exe,
        &[
            "send".to_string(),
            block_id.to_string(),
            "keys".to_string(),
            "Enter".to_string(),
            "--json".to_string(),
        ],
        TERN_CLI_TIMEOUT,
    )?;
    Ok(())
}

fn is_noise_surface_line(line: &str) -> bool {
    line.is_empty()
        || line == "·"
        || line == "Done"
        || line == "Running"
        || line.starts_with("Update available")
        || line.contains("this turn")
}

pub fn clean_capture_preview(raw_text: &str) -> Option<String> {
    let lines: Vec<&str> = raw_text
        .lines()
        .map(str::trim)
        .filter(|l| !is_noise_surface_line(l))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let start = lines.len().saturating_sub(4);
    let joined = lines[start..].join(" ");
    (!joined.trim().is_empty()).then(|| truncate_chars(joined.trim(), 240))
}

pub fn surface_activity_hash(raw_text: &str) -> Option<u64> {
    let mut hasher = DefaultHasher::new();
    let mut count = 0usize;
    for line in raw_text.lines().map(str::trim) {
        if !is_noise_surface_line(line) {
            line.hash(&mut hasher);
            count += 1;
        }
    }
    (count > 0).then(|| hasher.finish())
}

fn capture_block_text(tern_exe: &Path, block_id: u64) -> Option<String> {
    let out = run_tern_cmd(
        tern_exe,
        &[
            "capture".to_string(),
            block_id.to_string(),
            "--surfaces".to_string(),
            "--json".to_string(),
        ],
        Duration::from_secs(5),
    )
    .ok()?;
    let val: Value = serde_json::from_str(&out).ok()?;
    val.get("text").and_then(Value::as_str).map(ToString::to_string)
}

pub fn capture_block_preview(tern_exe: &Path, block_id: u64) -> Option<String> {
    let text = capture_block_text(tern_exe, block_id)?;
    clean_capture_preview(&text)
}

fn capture_block_activity_hash(tern_exe: &Path, block_id: u64) -> Option<u64> {
    let text = capture_block_text(tern_exe, block_id)?;
    surface_activity_hash(&text)
}

pub fn close_bg_pane(tern_exe: &Path, block_id: u64, session_name: &str) {
    let _ = run_tern_cmd(
        tern_exe,
        &["close".to_string(), block_id.to_string(), "--json".to_string()],
        TERN_CLI_TIMEOUT,
    );
    if session_name.starts_with("hl:")
        && let Ok(sessions) = list_sessions_json(tern_exe)
    {
        if let Some(s) = sessions.iter().find(|s| s.name == session_name)
            && s.block_ids.is_empty()
        {
            let _ = run_tern_cmd(
                tern_exe,
                &[
                    "kill".to_string(),
                    "session".to_string(),
                    session_name.to_string(),
                    "--json".to_string(),
                ],
                TERN_CLI_TIMEOUT,
            );
        }
    }
}

pub fn read_agy_hook_state_at(
    plugin_data_dir: &Path,
    block_id: u64,
) -> Option<(Option<String>, Option<String>)> {
    let mut status: Option<String> = None;
    let mut conv_id: Option<String> = None;
    let pane_path = plugin_data_dir
        .join("agy-panes")
        .join(format!("{block_id}.json"));
    if let Ok(raw) = fs::read_to_string(pane_path)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        status = val
            .get("status")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase());
        conv_id = val
            .get("conversation_id")
            .and_then(Value::as_str)
            .filter(|s| s.len() >= 8)
            .map(ToString::to_string);
    }
    if conv_id.is_none() {
        let sess_path = plugin_data_dir
            .join("agy-sessions")
            .join(format!("{block_id}.json"));
        if let Ok(raw) = fs::read_to_string(sess_path)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
        {
            conv_id = val
                .get("conversation_id")
                .and_then(Value::as_str)
                .filter(|s| s.len() >= 8)
                .map(ToString::to_string);
        }
    }
    (status.is_some() || conv_id.is_some()).then_some((status, conv_id))
}

pub fn read_agy_hook_state(block_id: u64) -> Option<(Option<String>, Option<String>)> {
    let dir = tern_plugin_data_dir()?;
    read_agy_hook_state_at(&dir, block_id)
}

#[derive(Clone, Debug)]
struct PaneEvent {
    pane_id: u64,
    event: String,
    state: Option<String>,
    outcome: Option<String>,
}

struct TernEventStream {
    child: Option<Child>,
    events: Arc<Mutex<Vec<PaneEvent>>>,
}

impl TernEventStream {
    fn start(tern_exe: &Path) -> Option<Self> {
        let mut cmd = Command::new(tern_exe);
        cmd.args([
            "events",
            "--filter",
            "status_changed,pane_exited,pane_closed,pane_hibernated",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        apply_hidden_window(&mut cmd);
        let mut child = cmd.spawn().ok()?;
        let stdout = child.stdout.take()?;
        let events = Arc::new(Mutex::new(Vec::new()));
        let events_bg = Arc::clone(&events);
        std::thread::Builder::new()
            .name("tern-hl-events".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line_res in reader.lines() {
                    let Ok(line) = line_res else { break };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    let Some(event) = val.get("event").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(pane_id) = val.get("pane").and_then(Value::as_u64) else {
                        continue;
                    };
                    let ev = PaneEvent {
                        pane_id,
                        event: event.to_string(),
                        state: val.get("state").and_then(Value::as_str).map(ToString::to_string),
                        outcome: val
                            .get("outcome")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                    };
                    if let Ok(mut q) = events_bg.lock() {
                        q.push(ev);
                    }
                }
            })
            .ok();
        Some(Self {
            child: Some(child),
            events,
        })
    }

    fn drain_for(&self, pane_id: u64) -> Vec<PaneEvent> {
        let Ok(mut q) = self.events.lock() else {
            return Vec::new();
        };
        let mut matched = Vec::new();
        let mut keep = Vec::new();
        for ev in q.drain(..) {
            if ev.pane_id == pane_id {
                matched.push(ev);
            } else {
                keep.push(ev);
            }
        }
        *q = keep;
        matched
    }
}

impl Drop for TernEventStream {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

struct BgPaneGuard {
    tern_exe: PathBuf,
    session_name: String,
    block_id: Option<u64>,
    active: bool,
}

impl BgPaneGuard {
    fn defuse(&mut self) {
        self.active = false;
    }
}

impl Drop for BgPaneGuard {
    fn drop(&mut self) {
        if self.active
            && let Some(bid) = self.block_id.take()
        {
            close_bg_pane(&self.tern_exe, bid, &self.session_name);
        }
    }
}

fn check_promoted(engine: &LocalEngine, bot_home: &Path, chat_id: &str) -> bool {
    if has_handoff_marker(bot_home, chat_id) {
        return true;
    }
    engine
        .db
        .get_chat(chat_id)
        .ok()
        .flatten()
        .is_some_and(|c| c.tern_pane_id.is_some())
}

pub fn run_tern_headless_turn_loop(
    engine: &LocalEngine,
    slug: &str,
    chat_id: &str,
    thread_key: &str,
    tern_exe: &Path,
) -> Result<HeadlessLoopSummary, String> {
    let bot = engine
        .db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    let bot_home = engine.paths.bot_home(&bot.slug);
    let max_turn_timeout = tern_headless_max_turn_timeout();
    let hard_max_timeout = tern_headless_hard_max_turn_timeout(max_turn_timeout);
    let idle_ttl = tern_headless_idle_ttl();
    let hl_session = format!("hl:{}", bot.slug);

    let lock_started = now_unix_ms();
    let lock_info = HeadlessLockInfo {
        pid: std::process::id(),
        child_pid: None,
        tern_pane_id: None,
        tern_session_name: Some(hl_session.clone()),
        started_at: lock_started,
        agent: bot.agent.clone(),
        thread_key: thread_key.to_string(),
    };
    let Some((lock_guard, lock_path)) = acquire_chat_lock(
        &bot_home,
        chat_id,
        &lock_info,
        hard_max_timeout + idle_ttl + Duration::from_secs(60),
    )?
    else {
        return Ok(HeadlessLoopSummary {
            stopped_reason: "already_locked".into(),
            ..Default::default()
        });
    };

    // Start the event stream BEFORE spawning any pane so initial `working` events are never missed.
    let event_stream = TernEventStream::start(tern_exe);
    let mut pane_guard = BgPaneGuard {
        tern_exe: tern_exe.to_path_buf(),
        session_name: hl_session.clone(),
        block_id: None,
        active: true,
    };

    let mut summary = HeadlessLoopSummary::default();
    let host_name = engine.local_host_name();
    let to_addr = format!("bot:{host_name}/{}", bot.slug);
    let bot_ref = format!("{host_name}/{}", bot.slug);
    let mut promoted_to_gui = false;
    let mut active_block_id: Option<u64> = None;
    let mut current_lock = lock_info;

    loop {
        if check_promoted(engine, &bot_home, chat_id) {
            promoted_to_gui = true;
            summary.stopped_reason = "gui_promoted".into();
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
            promoted_to_gui = true;
            summary.stopped_reason = "gui_promoted".into();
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
        let turn_started = now_unix_ms();

        let block_id = if let Some(bid) = active_block_id {
            if let Err(err) = send_prompt_to_block(tern_exe, bid, &turn.prompt) {
                let _ = engine
                    .db
                    .requeue_or_fail_wakes(&turn.claimed_ids, &err, MAX_WAKE_ATTEMPTS);
                let _ = engine
                    .db
                    .mark_headless_finished(&chat.id, "failed", Some(&err), None);
                summary.stopped_reason = err;
                break;
            }
            bid
        } else {
            let spec = match build_tern_headless_launch_spec(
                &bot,
                &chat,
                &bot_home,
                &turn.preamble_path,
                &engine.paths.root,
                &turn.prompt,
                turn.is_new_session,
                &LaunchOverrides::default(),
            ) {
                Ok(s) => s,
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
            };
            let bid = match spawn_bg_pane(tern_exe, &hl_session, &chat.id, &spec) {
                Ok(id) => id,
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
            };
            active_block_id = Some(bid);
            pane_guard.block_id = Some(bid);
            current_lock.agent = turn.eff_agent.as_str().to_string();
            current_lock.tern_pane_id = Some(bid);
            current_lock.tern_session_name = Some(hl_session.clone());
            let _ = write_lock_info(&lock_path, &current_lock);
            bid
        };

        let _ = engine.db.mark_headless_started(&chat.id, turn_started);
        notify_local_daemon(&engine.paths);

        let turn_start_inst = Instant::now();
        let mut last_activity = turn_start_inst;
        let mut last_heartbeat = turn_start_inst;
        let mut last_surface_hash: Option<u64> = None;
        let mut last_alive_check = Instant::now();
        let mut saw_working = false;
        let mut agy_saw_working = false;
        let mut pane_gone = false;
        let mut turn_outcome: Option<(&'static str, Option<String>)> = None;

        loop {
            if check_promoted(engine, &bot_home, chat_id) {
                promoted_to_gui = true;
                let tag = format!("gui_promoted:{block_id}");
                complete_headless_turn_delivery(engine, &chat.id, &turn, &tag);
                let _ = engine
                    .db
                    .mark_headless_finished(&chat.id, "completed", None, None);
                summary.turns += 1;
                summary.delivered_mail_ids.extend(turn.claimed_ids.clone());
                summary.provider_session_id = chat.provider_session_id.clone();
                summary.stopped_reason = "gui_promoted".into();
                break;
            }

            if let Some(ref es) = event_stream {
                for ev in es.drain_for(block_id) {
                    match ev.event.as_str() {
                        "status_changed" => match ev.state.as_deref() {
                            Some("working") => {
                                saw_working = true;
                                last_activity = Instant::now();
                            }
                            Some("waiting_input") => {
                                last_activity = Instant::now();
                                let _ = engine.db.set_chat_status(&chat.id, "waiting", None);
                                notify_local_daemon(&engine.paths);
                            }
                            Some("idle") => {
                                let on_login_screen = turn.eff_agent == BotAgent::Agy
                                    && ev.outcome.as_deref() == Some("done")
                                    && capture_block_text(tern_exe, block_id)
                                        .is_some_and(|text| is_agy_login_or_refresh_screen(&text));
                                if let Some(result) = status_idle_turn_outcome(
                                    &turn.eff_agent,
                                    saw_working,
                                    ev.outcome.as_deref(),
                                    turn_start_inst.elapsed(),
                                    on_login_screen,
                                ) {
                                    turn_outcome = Some(result);
                                    break;
                                }
                            }
                            _ => {}
                        },
                        "pane_exited" | "pane_closed" | "pane_hibernated" => {
                            pane_gone = true;
                            turn_outcome = Some((
                                if saw_working { "completed" } else { "stopped" },
                                None,
                            ));
                            break;
                        }
                        _ => {}
                    }
                }
            }

            if turn.eff_agent == BotAgent::Agy
                && let Some((st_opt, cid_opt)) = read_agy_hook_state(block_id)
            {
                if let Some(cid) = cid_opt
                    && chat.provider_session_id.as_deref() != Some(cid.as_str())
                {
                    let _ = engine.db.set_chat_provider_session_id(&chat.id, Some(&cid));
                    chat.provider_session_id = Some(cid);
                }
                if let Some(st) = st_opt {
                    if st == "working" {
                        agy_saw_working = true;
                        saw_working = true;
                        last_activity = Instant::now();
                    } else if st == "idle"
                        && agy_saw_working
                        && turn_start_inst.elapsed() >= Duration::from_secs(2)
                        && turn_outcome.is_none()
                    {
                        turn_outcome = Some(("completed", None));
                    }
                }
            }

            if turn_outcome.is_some() {
                break;
            }

            if last_alive_check.elapsed() >= Duration::from_secs(5) {
                last_alive_check = Instant::now();
                if !is_block_alive(tern_exe, block_id) {
                    pane_gone = true;
                    turn_outcome = Some((
                        if saw_working { "completed" } else { "failed" },
                        if saw_working {
                            None
                        } else {
                            Some("background pane closed before completing turn".into())
                        },
                    ));
                    break;
                }
            }

            if last_heartbeat.elapsed() >= LEASE_HEARTBEAT_INTERVAL {
                last_heartbeat = Instant::now();
                let _ = engine.db.touch_in_flight_wakes(&turn.claimed_ids);
                let _ = write_lock_info(&lock_path, &current_lock);
                if let Some(h) = capture_block_activity_hash(tern_exe, block_id) {
                    if last_surface_hash.is_some_and(|prev| prev != h) {
                        last_activity = Instant::now();
                    }
                    last_surface_hash = Some(h);
                }
            }

            if let Some(err) = evaluate_turn_timeout(
                turn_start_inst.elapsed(),
                last_activity.elapsed(),
                max_turn_timeout,
                hard_max_timeout,
                turn.eff_agent.as_str(),
            ) {
                let _ = engine
                    .db
                    .requeue_or_fail_wakes(&turn.claimed_ids, &err, MAX_WAKE_ATTEMPTS);
                let _ = engine
                    .db
                    .mark_headless_finished(&chat.id, "failed", Some(&err), None);
                summary.stopped_reason = err;
                break;
            }

            std::thread::sleep(Duration::from_millis(200));
        }

        if promoted_to_gui {
            break;
        }
        let Some((status_str, err_opt)) = turn_outcome else {
            // Hit max_turn_timeout branch above.
            break;
        };

        if turn.eff_agent == BotAgent::Agy
            && let Some((_, Some(cid))) = read_agy_hook_state(block_id)
            && chat.provider_session_id.as_deref() != Some(cid.as_str())
        {
            let _ = engine.db.set_chat_provider_session_id(&chat.id, Some(&cid));
            chat.provider_session_id = Some(cid);
        }
        summary.provider_session_id = chat.provider_session_id.clone();

        let preview = if !pane_gone {
            capture_block_preview(tern_exe, block_id)
        } else {
            None
        };
        let tag = format!("tern_hl:{block_id}");
        if status_str == "completed" {
            complete_headless_turn_delivery(engine, &chat.id, &turn, &tag);
            summary.turns += 1;
            summary.delivered_mail_ids.extend(turn.claimed_ids);
        } else if let Some(ref err) = err_opt {
            let _ = engine
                .db
                .requeue_or_fail_wakes(&turn.claimed_ids, err, MAX_WAKE_ATTEMPTS);
        }
        let _ = engine.db.mark_headless_finished(
            &chat.id,
            status_str,
            err_opt.as_deref(),
            preview.as_deref(),
        );
        notify_local_daemon(&engine.paths);

        if pane_gone {
            active_block_id = None;
            pane_guard.block_id = None;
            current_lock.tern_pane_id = None;
            let _ = write_lock_info(&lock_path, &current_lock);
            if status_str == "failed" {
                summary.stopped_reason = err_opt.unwrap_or_else(|| "pane_gone".into());
                break;
            }
            continue;
        }

        // Check immediately if more wakes arrived during this turn.
        let more_now = engine
            .db
            .list_pending_wakes_for_chat(
                &to_addr,
                &chat.id,
                chat_match_thread_key(&chat),
                MAX_WAKE_ATTEMPTS,
                1,
            )
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        if more_now {
            continue;
        }

        // Idle Grace Window: keep the pane warm briefly so follow-ups or "Mở lên UI" are instant,
        // then auto-close it so steady-state RAM returns to 0 MB.
        let idle_deadline = Instant::now() + idle_ttl;
        let mut wake_arrived = false;
        while Instant::now() < idle_deadline {
            if check_promoted(engine, &bot_home, chat_id) {
                promoted_to_gui = true;
                summary.stopped_reason = "gui_promoted".into();
                break;
            }
            if let Some(ref es) = event_stream {
                let evs = es.drain_for(block_id);
                if evs
                    .iter()
                    .any(|e| matches!(e.event.as_str(), "pane_exited" | "pane_closed" | "pane_hibernated"))
                {
                    pane_gone = true;
                    break;
                }
            }
            let has_pending = engine
                .db
                .list_pending_wakes_for_chat(
                    &to_addr,
                    &chat.id,
                    chat_match_thread_key(&chat),
                    MAX_WAKE_ATTEMPTS,
                    1,
                )
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            if has_pending {
                wake_arrived = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }

        if promoted_to_gui {
            break;
        }
        if pane_gone {
            active_block_id = None;
            pane_guard.block_id = None;
            summary.stopped_reason = "pane_closed".into();
            break;
        }
        if wake_arrived {
            continue;
        }
        summary.stopped_reason = "drained".into();
        break;
    }

    if promoted_to_gui {
        pane_guard.defuse();
    } else if let Some(bid) = active_block_id.take() {
        pane_guard.block_id = None;
        close_bg_pane(tern_exe, bid, &hl_session);
    }

    drop(event_stream);
    drop(lock_guard);
    clear_handoff_marker(&bot_home, chat_id);
    notify_local_daemon(&engine.paths);
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::bots::BotRecord;
    use tern_bot_proto::{AutomationExecConfig, BotRole};

    fn sample_bot(agent: &str, model: Option<&str>, effort: Option<&str>) -> BotRecord {
        BotRecord {
            id: "bot_1".into(),
            slug: "orch".into(),
            name: "Orch".into(),
            host_name: "local".into(),
            agent: agent.into(),
            model: model.map(ToString::to_string),
            effort: effort.map(ToString::to_string),
            automation_config: AutomationExecConfig::default(),
            role: BotRole::Orchestrator,
            purpose: "Orchestrate".into(),
            paused: false,
            default_cwd: None,
            working_dirs: Vec::new(),
            avatar_color: "#58a6ff".into(),
            home_chat_id: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn sample_chat(agent: &str, sid: Option<&str>) -> BotChatSummary {
        BotChatSummary {
            id: "chat_1".into(),
            bot_id: "bot_1".into(),
            kind: "thread".into(),
            title: "Daily Check".into(),
            tern_session_name: Some("bot:orch".into()),
            provider_session_id: sid.map(ToString::to_string),
            thread_key: Some("daily-check".into()),
            agent: agent.into(),
            status: "open".into(),
            ..Default::default()
        }
    }

    #[test]
    fn tern_headless_launch_spec_covers_all_four_agents_and_rejects_unsupported() {
        let home = Path::new("/tmp/bot");
        let pre = Path::new("/tmp/bot/runtime/preamble.md");
        let data = Path::new("/tmp/data");
        let sid = "11111111-2222-3333-4444-555555555555";

        let omp = build_tern_headless_launch_spec(
            &sample_bot("omp", Some("m1"), Some("low")),
            &sample_chat("omp", Some(sid)),
            home,
            pre,
            data,
            "Line 1\nLine 2",
            true,
            &LaunchOverrides::default(),
        )
        .unwrap();
        assert_eq!(omp.program, "omp");
        assert!(omp.use_tern_native_agent);
        assert_eq!(
            omp.args,
            vec![
                format!("--session-id={sid}"),
                "--model".into(),
                "m1".into(),
                "--thinking=low".into(),
                "Line 1 Line 2".into(),
            ]
        );
        assert_eq!(omp.env.get("TERN_BOT_THREAD_KEY").map(String::as_str), Some("daily-check"));

        let agy = build_tern_headless_launch_spec(
            &sample_bot("agy", Some("g1"), Some("high")),
            &sample_chat("agy", Some("conv-12345678")),
            home,
            pre,
            data,
            "Check",
            false,
            &LaunchOverrides::default(),
        )
        .unwrap();
        assert_eq!(agy.program, "agy");
        assert!(!agy.use_tern_native_agent);
        assert_eq!(
            agy.args,
            vec!["--resume", "conv-12345678", "--model", "g1", "--effort", "high", "--dangerously-skip-permissions", "-i", "Check"]
        );

        let cl_new = build_tern_headless_launch_spec(
            &sample_bot("claude", Some("sonnet"), Some("medium")),
            &sample_chat("claude", Some(sid)),
            home,
            pre,
            data,
            "Go",
            true,
            &LaunchOverrides::default(),
        )
        .unwrap();
        assert_eq!(cl_new.program, "claude");
        assert_eq!(cl_new.args[0], "--dangerously-skip-permissions");
        assert!(cl_new.args.windows(2).any(|w| w == ["--session-id", sid]));
        assert_eq!(cl_new.args.last().map(String::as_str), Some("Go"));

        let cx_res = build_tern_headless_launch_spec(
            &sample_bot("codex", Some("o3"), Some("high")),
            &sample_chat("codex", Some(sid)),
            home,
            pre,
            data,
            "Run",
            false,
            &LaunchOverrides::default(),
        )
        .unwrap();
        assert_eq!(cx_res.program, "codex");
        assert_eq!(cx_res.args[0], "resume");
        assert_eq!(cx_res.args[1], "--dangerously-bypass-approvals-and-sandbox");
        assert!(cx_res.args.iter().any(|a| a == sid));
        assert_eq!(cx_res.args.last().map(String::as_str), Some("Run"));

        let err = build_tern_headless_launch_spec(
            &sample_bot("opencode", None, None),
            &sample_chat("opencode", None),
            home,
            pre,
            data,
            "x",
            true,
            &LaunchOverrides::default(),
        )
        .unwrap_err();
        assert!(err.starts_with("headless_unsupported:"));
    }

    #[test]
    fn build_tern_new_argv_respects_unix_vs_windows() {
        let mut env = HashMap::new();
        env.insert("TERN_BOT_SLUG".into(), "kk".into());
        env.insert("TERN_BOT_CHAT_ID".into(), "chat_1".into());
        env.insert("OTHER_VAR".into(), "skip".into());
        let spec = AgentLaunchSpec {
            program: "omp".into(),
            args: vec!["--session-id=abc".into(), "hello".into()],
            cwd: "/tmp".into(),
            env,
            use_tern_native_agent: true,
            initial_prompt: Some("hello".into()),
        };

        let unix = build_tern_new_argv_for_os(&spec, false);
        assert_eq!(
            unix,
            vec!["env", "TERN_BOT_CHAT_ID=chat_1", "TERN_BOT_SLUG=kk", "omp", "--session-id=abc", "hello"]
        );

        let win = build_tern_new_argv_for_os(&spec, true);
        assert_eq!(win, vec!["omp", "--session-id=abc", "hello"]);
    }

    #[test]
    fn pending_bot_env_merges_and_prunes_expired_entries() {
        let dir = std::env::temp_dir().join(format!("tern_pbe_{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pending-bot-env.json");
        fs::write(
            &path,
            serde_json::to_string(&json!([
                { "cwd": "/old", "env": { "TERN_BOT_SLUG": "old" }, "expires_at": 100 },
                { "cwd": "/live", "env": { "TERN_BOT_SLUG": "live" }, "expires_at": 200 }
            ]))
            .unwrap(),
        )
        .unwrap();

        let mut env = HashMap::new();
        env.insert("TERN_BOT_SLUG".into(), "new".into());
        env.insert("NOT_BOT".into(), "ignored".into());
        write_pending_bot_env_at(&dir, "/new", &env, 150).unwrap();

        let saved: Vec<Value> = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0]["cwd"], "/live");
        assert_eq!(saved[1]["cwd"], "/new");
        assert_eq!(saved[1]["expires_at"], 170);
        assert_eq!(saved[1]["env"]["TERN_BOT_SLUG"], "new");
        assert!(saved[1]["env"].get("NOT_BOT").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_agy_hook_state_reads_pane_and_session_fallback() {
        let dir = std::env::temp_dir().join(format!("tern_agy_hl_{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(dir.join("agy-panes")).unwrap();
        fs::create_dir_all(dir.join("agy-sessions")).unwrap();
        fs::write(
            dir.join("agy-panes").join("77.json"),
            r#"{"status":"idle","title":"Done"}"#,
        )
        .unwrap();
        fs::write(
            dir.join("agy-sessions").join("77.json"),
            r#"{"conversation_id":"conv-abcdef1234"}"#,
        )
        .unwrap();

        let (st, cid) = read_agy_hook_state_at(&dir, 77).unwrap();
        assert_eq!(st.as_deref(), Some("idle"));
        assert_eq!(cid.as_deref(), Some("conv-abcdef1234"));
        assert!(read_agy_hook_state_at(&dir, 88).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn evaluate_turn_timeout_respects_activity_and_hard_cap() {
        let inactivity = Duration::from_secs(1800);
        let hard_max = Duration::from_secs(7200);

        // Active turn past inactivity_timeout must NOT time out.
        assert_eq!(
            evaluate_turn_timeout(
                Duration::from_secs(2400),
                Duration::from_secs(120),
                inactivity,
                hard_max,
                "omp",
            ),
            None
        );

        // Stalled turn past inactivity_timeout reports inactivity timeout.
        assert_eq!(
            evaluate_turn_timeout(
                Duration::from_secs(2400),
                Duration::from_secs(1800),
                inactivity,
                hard_max,
                "omp",
            ),
            Some("headless_timeout: agent 'omp' exceeded 1800s without activity".into())
        );

        // Turn reaching hard cap stops even when active.
        assert_eq!(
            evaluate_turn_timeout(
                Duration::from_secs(7200),
                Duration::from_secs(5),
                inactivity,
                hard_max,
                "omp",
            ),
            Some("headless_timeout: agent 'omp' exceeded hard cap 7200s".into())
        );
    }

    #[test]
    fn surface_activity_hash_ignores_noise_and_tracks_changes() {
        assert_eq!(
            surface_activity_hash("\n  ·  \nRunning\nDone\nUpdate available v2\n5 tokens this turn\n"),
            None
        );
        let h1 = surface_activity_hash("Running\nstep 1: compiling\n10s this turn\n");
        let h2 = surface_activity_hash("Done\nUpdate available v9\nstep 1: compiling\n99s this turn\n");
        let h3 = surface_activity_hash("Running\nstep 2: testing\n100s this turn\n");
        assert!(h1.is_some());
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[test]
    fn agy_login_screen_and_bare_idle_do_not_complete_turn() {
        let elapsed = Duration::from_secs(5);
        let login_screen = "\
Welcome to the Antigravity CLI. You are currently not signed in.

Select login method:
> 1. Continue with Google
2. Use enterprise SSO

Signing in...";
        assert!(is_agy_login_or_refresh_screen(login_screen));
        assert!(is_agy_login_or_refresh_screen("Select login method:"));
        assert!(is_agy_login_or_refresh_screen(
            "You are currently not signed in."
        ));
        assert!(!is_agy_login_or_refresh_screen(
            "? for shortcuts\nOrchestrator · Gemini Neon · xhigh"
        ));
        // Ordinary answer text mentioning one generic phrase must not look like the login screen.
        assert!(!is_agy_login_or_refresh_screen(
            "Updated the login copy: Continue with Google now signs in.\n? for shortcuts"
        ));
        assert!(!is_agy_login_or_refresh_screen(
            "The CLI prints Signing in... while refreshing tokens.\n? for shortcuts"
        ));
        // A bare idle after working (e.g. login/token-refresh screen clearing) is not completion.
        assert_eq!(
            status_idle_turn_outcome(&BotAgent::Agy, true, None, elapsed, false),
            None
        );
        // Even a done outcome must not complete while the login/refresh screen is visible.
        assert_eq!(
            status_idle_turn_outcome(&BotAgent::Agy, true, Some("done"), elapsed, true),
            None
        );
        // Real completion and failure carry Tern's done/error outcome.
        assert_eq!(
            status_idle_turn_outcome(&BotAgent::Agy, true, Some("done"), elapsed, false),
            Some(("completed", None))
        );
        assert_eq!(
            status_idle_turn_outcome(&BotAgent::Agy, true, Some("error"), elapsed, false),
            Some(("failed", Some("headless_turn_error".into())))
        );
        // Other agents keep the existing idle-after-working behavior.
        assert_eq!(
            status_idle_turn_outcome(&BotAgent::Omp, true, None, elapsed, false),
            Some(("completed", None))
        );
    }
}
