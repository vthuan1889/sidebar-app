use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

fn default_active_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingTerminalWait {
    pub waiting_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_options: Option<Vec<String>>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgyConvState {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_terminal_wait: Option<PendingTerminalWait>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_side_or_child: bool,
    #[serde(default)]
    pub updated_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgyPaneHookState {
    pub pane: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_data_dir: Option<String>,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conversations: BTreeMap<String, AgyConvState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgyPaneSessionRecord {
    pub pane: u64,
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default = "default_active_true")]
    pub active: bool,
    #[serde(default)]
    pub updated_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgyPendingRestore {
    pub pane: u64,
    pub conversation_id: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub expires_at: u64,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn user_home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn default_app_data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("ANTIGRAVITY_APP_DATA_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    user_home_dir().map(|h| h.join(".gemini").join("antigravity-cli"))
}

pub fn default_plugin_data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("TERN_AGY_DATA_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(dir) = env::var_os("TERN_SIDEBAR_AGY_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            let path = PathBuf::from(&dir);
            if path.file_name().and_then(|n| n.to_str()) == Some("agy-panes")
                && let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                return Some(parent.to_path_buf());
            }
        }
    }
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .map(|base| {
                PathBuf::from(base)
                    .join("Tern")
                    .join("plugin-data")
                    .join("sidebar-app")
            })
    } else if cfg!(target_os = "macos") {
        user_home_dir().map(|h| {
            h.join("Library")
                .join("Application Support")
                .join("Tern")
                .join("plugin-data")
                .join("sidebar-app")
        })
    } else {
        if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            return Some(
                PathBuf::from(xdg)
                    .join("tern")
                    .join("plugin-data")
                    .join("sidebar-app"),
            );
        }
        user_home_dir().map(|h| {
            h.join(".local")
                .join("share")
                .join("tern")
                .join("plugin-data")
                .join("sidebar-app")
        })
    }
}

pub fn default_state_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("TERN_SIDEBAR_AGY_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    default_plugin_data_dir().map(|d| d.join("agy-panes"))
}

pub fn default_sessions_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("TERN_AGY_SESSIONS_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    default_plugin_data_dir().map(|d| d.join("agy-sessions"))
}

pub fn default_pending_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("TERN_AGY_PENDING_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    default_plugin_data_dir().map(|d| d.join("agy-restore-pending"))
}

pub fn default_shim_base_dir() -> Option<PathBuf> {
    default_plugin_data_dir().map(|d| d.join("agy-shim"))
}

pub fn is_valid_conversation_id(s: &str) -> bool {
    s.len() >= 8
        && s.len() <= 128
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn conversation_exists_locally(app_data_dir: Option<&Path>, conversation_id: &str) -> bool {
    if !is_valid_conversation_id(conversation_id) {
        return false;
    }
    let Some(dir) = app_data_dir else {
        return true;
    };
    let convs_dir = dir.join("conversations");
    if !convs_dir.is_dir() {
        return true;
    }
    convs_dir.join(format!("{conversation_id}.db")).exists()
        || convs_dir.join(format!("{conversation_id}.pb")).exists()
        || dir
            .join("annotations")
            .join(format!("{conversation_id}.pbtxt"))
            .exists()
        || dir.join("brain").join(conversation_id).exists()
}

/// Parses `title:"..."` from Antigravity's `.pbtxt` annotation files.
/// Handles raw UTF-8 text as well as `\"`, `\\`, `\n`, `\r`, `\t`, `\xHH`, and `\OOO` octal escapes.
pub fn parse_pbtxt_title(content: &str) -> Option<String> {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    while i + 5 < bytes.len() {
        let at_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_boundary && &bytes[i..i + 5] == b"title" {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    let mut raw_out: Vec<u8> = Vec::new();
                    while j < bytes.len() {
                        let b = bytes[j];
                        if b == b'"' {
                            let s = String::from_utf8_lossy(&raw_out).trim().to_string();
                            return if s.is_empty() { None } else { Some(s) };
                        }
                        if b == b'\\' && j + 1 < bytes.len() {
                            j += 1;
                            let esc = bytes[j];
                            match esc {
                                b'"' | b'\\' | b'\'' => {
                                    raw_out.push(esc);
                                    j += 1;
                                }
                                b'n' | b'r' | b't' => {
                                    raw_out.push(b' ');
                                    j += 1;
                                }
                                b'x' if j + 2 < bytes.len() => {
                                    if let Ok(hex_str) = std::str::from_utf8(&bytes[j + 1..j + 3])
                                        && let Ok(val) = u8::from_str_radix(hex_str, 16)
                                    {
                                        raw_out.push(val);
                                        j += 3;
                                        continue;
                                    }
                                    raw_out.push(esc);
                                    j += 1;
                                }
                                b'0'..=b'7' => {
                                    let mut oct_end = j + 1;
                                    while oct_end < bytes.len()
                                        && oct_end < j + 3
                                        && (b'0'..=b'7').contains(&bytes[oct_end])
                                    {
                                        oct_end += 1;
                                    }
                                    if let Ok(oct_str) = std::str::from_utf8(&bytes[j..oct_end])
                                        && let Ok(val) = u8::from_str_radix(oct_str, 8)
                                    {
                                        raw_out.push(val);
                                        j = oct_end;
                                        continue;
                                    }
                                    raw_out.push(esc);
                                    j += 1;
                                }
                                _ => {
                                    raw_out.push(esc);
                                    j += 1;
                                }
                            }
                        } else {
                            raw_out.push(b);
                            j += 1;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

pub fn read_annotation_title(app_data_dir: Option<&Path>, conversation_id: &str) -> Option<String> {
    let dir = app_data_dir?;
    if !is_valid_conversation_id(conversation_id) {
        return None;
    }
    let path = dir.join("annotations").join(format!("{conversation_id}.pbtxt"));
    let content = fs::read_to_string(path).ok()?;
    parse_pbtxt_title(&content)
}

pub fn strip_verbatim_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
}

pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state.json"),
        std::process::id()
    );
    let tmp = target.with_file_name(tmp_name);
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(target);
            match fs::rename(&tmp, target) {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    fs::write(target, bytes).map_err(|_| e)
                }
            }
        }
    }
}

pub fn save_pane_session(
    sessions_dir: &Path,
    pane: u64,
    conversation_id: &str,
    title: Option<String>,
    cwd: Option<String>,
    source: &str,
    timestamp_ms: u64,
) -> io::Result<AgyPaneSessionRecord> {
    let path = sessions_dir.join(format!("{pane}.json"));
    let existing = fs::read_to_string(&path)
        .ok()
        .and_then(|txt| serde_json::from_str::<AgyPaneSessionRecord>(&txt).ok());

    let mut merged_title = title.filter(|t| !t.trim().is_empty());
    let mut merged_cwd = cwd.filter(|c| !c.trim().is_empty());
    if let Some(old) = existing
        && old.conversation_id == conversation_id
    {
        if merged_title.is_none() {
            merged_title = old.title;
        }
        if merged_cwd.is_none() {
            merged_cwd = old.cwd;
        }
    }

    let record = AgyPaneSessionRecord {
        pane,
        conversation_id: conversation_id.to_string(),
        title: merged_title,
        cwd: merged_cwd,
        source: source.to_string(),
        active: true,
        updated_ms: timestamp_ms,
    };
    let encoded = serde_json::to_vec(&record)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_atomic(&path, &encoded)?;
    Ok(record)
}

pub fn write_resumed_pane_hook_state(
    state_dir: &Path,
    pane: u64,
    conversation_id: &str,
    title: Option<String>,
    cwd: Option<String>,
    app_data_dir: Option<&Path>,
    timestamp_ms: u64,
) -> io::Result<()> {
    let resolved_title = title
        .filter(|t| !t.trim().is_empty())
        .or_else(|| read_annotation_title(app_data_dir, conversation_id));
    let state = AgyPaneHookState {
        pane,
        conversation_id: Some(conversation_id.to_string()),
        title: resolved_title,
        last_user_input: None,
        cwd: cwd.filter(|c| !c.trim().is_empty()),
        event: "SessionResume".to_string(),
        state: "idle".to_string(),
        waiting_kind: None,
        waiting_prompt: None,
        waiting_options: None,
        app_data_dir: app_data_dir.map(|p| p.to_string_lossy().into_owned()),
        updated_ms: timestamp_ms,
        conversations: BTreeMap::new(),
    };
    let encoded = serde_json::to_vec(&state)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_file_atomic(&state_dir.join(format!("{pane}.json")), &encoded)
}
