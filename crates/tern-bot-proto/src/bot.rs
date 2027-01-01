use std::fmt;

use serde::{Deserialize, Serialize};

pub const BOT_SLUG_MAX_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BotRef {
    pub host: String,
    pub slug: String,
}

impl BotRef {
    pub fn new(host: impl Into<String>, slug: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            slug: slug.into(),
        }
    }

    /// Parses `<host>/<slug>` or `<slug>` (defaulting host to `"local"` only when explicitly omitted by user input).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("empty bot reference".into());
        }
        if let Some((host, slug)) = trimmed.split_once('/') {
            let h = host.trim();
            let s = slug.trim();
            if h.is_empty() {
                return Err(format!("missing host in bot reference '{raw}'"));
            }
            if !is_valid_slug(s) {
                return Err(format!("invalid bot slug '{s}'"));
            }
            Ok(Self {
                host: h.to_string(),
                slug: s.to_string(),
            })
        } else {
            if !is_valid_slug(trimmed) {
                return Err(format!("invalid bot slug '{trimmed}'"));
            }
            Ok(Self {
                host: "local".to_string(),
                slug: trimmed.to_string(),
            })
        }
    }
}

impl fmt::Display for BotRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.host, self.slug)
    }
}

/// Validates Orca-style slug: lowercase ASCII alphanumeric segments separated by single hyphens.
pub fn is_valid_slug(slug: &str) -> bool {
    if slug.is_empty() || slug.len() > BOT_SLUG_MAX_LEN {
        return false;
    }
    if slug.starts_with('-') || slug.ends_with('-') || slug.contains("--") {
        return false;
    }
    slug.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Derives a safe folder slug from an arbitrary display name.
pub fn slugify(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(BOT_SLUG_MAX_LEN));
    let mut prev_dash = true;
    for ch in name.chars() {
        if let Some(mapped) = match ch {
            'ß' | 'ẞ' => Some("ss"),
            'Æ' | 'æ' => Some("ae"),
            'Œ' | 'œ' => Some("oe"),
            'Þ' | 'þ' => Some("th"),
            'Ð' | 'ð' => Some("d"),
            'Ł' | 'ł' => Some("l"),
            'Ø' | 'ø' => Some("o"),
            'Ħ' | 'ħ' => Some("h"),
            'ı' => Some("i"),
            _ => None,
        } {
            for out_ch in mapped.chars() {
                if out.len() < BOT_SLUG_MAX_LEN {
                    out.push(out_ch);
                }
            }
            prev_dash = false;
            continue;
        }
        let mapped = match ch {
            'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ'
            | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'Á' | 'À' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ắ' | 'Ằ' | 'Ẳ'
            | 'Ẵ' | 'Ặ' | 'Â' | 'Ấ' | 'Ầ' | 'Ẩ' | 'Ẫ' | 'Ậ' => 'a',
            'đ' | 'Đ' => 'd',
            'é' | 'è' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' | 'É' | 'È'
            | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ế' | 'Ề' | 'Ể' | 'Ễ' | 'Ệ' => 'e',
            'í' | 'ì' | 'ỉ' | 'ĩ' | 'ị' | 'Í' | 'Ì' | 'Ỉ' | 'Ĩ' | 'Ị' => 'i',
            'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ'
            | 'ờ' | 'ở' | 'ỡ' | 'ợ' | 'Ó' | 'Ò' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ố' | 'Ồ' | 'Ổ'
            | 'Ỗ' | 'Ộ' | 'Ơ' | 'Ớ' | 'Ờ' | 'Ở' | 'Ỡ' | 'Ợ' => 'o',
            'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' | 'Ú' | 'Ù'
            | 'Ủ' | 'Ũ' | 'Ụ' | 'Ư' | 'Ứ' | 'Ừ' | 'Ử' | 'Ữ' | 'Ự' => 'u',
            'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' | 'Ý' | 'Ỳ' | 'Ỷ' | 'Ỹ' | 'Ỵ' => 'y',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            _ => '-',
        };
        if mapped == '-' {
            if !prev_dash && out.len() < BOT_SLUG_MAX_LEN {
                out.push('-');
                prev_dash = true;
            }
        } else if out.len() < BOT_SLUG_MAX_LEN {
            out.push(mapped);
            prev_dash = false;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "bot".to_string()
    } else {
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotAgent {
    #[default]
    Omp,
    Agy,
    Claude,
    Codex,
    Opencode,
    Hermes,
    Custom(String),
}

impl BotAgent {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Omp => "omp",
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Opencode => "opencode",
            Self::Hermes => "hermes",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "omp" | "" => Self::Omp,
            "agy" | "antigravity" => Self::Agy,
            "claude" | "claude-code" => Self::Claude,
            "codex" => Self::Codex,
            "opencode" => Self::Opencode,
            "hermes" => Self::Hermes,
            _ => Self::Custom(s.trim().to_string()),
        }
    }

    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::Omp => "app-omp",
            Self::Agy => "app-agy",
            Self::Claude => "app-claude",
            Self::Codex => "app-codex",
            Self::Opencode => "provider-opencode",
            Self::Hermes => "app-hermes",
            Self::Custom(_) => "sparkle",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRole {
    Orchestrator,
    #[default]
    WorkerBot,
}

impl BotRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::WorkerBot => "worker_bot",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "orchestrator" | "orch" => Self::Orchestrator,
            _ => Self::WorkerBot,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRunStatus {
    #[default]
    #[serde(alias = "needs_you")]
    Idle,
    Working,
    Paused,
    Offline,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostTransportKind {
    Local,
    Ssh,
    TernRelay,
    ScopedGateway,
    #[default]
    Unknown,
}

impl HostTransportKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Ssh => "SSH",
            Self::TernRelay => "Relay",
            Self::ScopedGateway => "Gateway",
            Self::Unknown => "Host",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayPrincipal {
    pub user_id: String,
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub trust_tier: String,
    #[serde(default)]
    pub is_owner: bool,
    #[serde(default)]
    pub allowed_nodes: Vec<String>,
    #[serde(default)]
    pub allowed_bots: Vec<String>,
    #[serde(default)]
    pub allowed_ops: Vec<String>,
    pub exp: i64,
}

impl GatewayPrincipal {
    pub fn is_external_mcp_only(&self) -> bool {
        !self.is_owner
            && self
                .trust_tier
                .trim()
                .eq_ignore_ascii_case("external_mcp_only")
    }

    pub fn is_staff_restricted(&self) -> bool {
        !self.is_owner
    }

    pub fn allows_op(&self, op: &str) -> bool {
        if self.is_owner {
            return true;
        }
        if self.is_external_mcp_only() {
            return false;
        }
        let target = op.trim().to_ascii_lowercase();
        if target.is_empty() {
            return false;
        }
        self.allowed_ops.iter().any(|allowed| {
            let clean = allowed.trim().to_ascii_lowercase();
            if clean == "*" || clean == target {
                return true;
            }
            if let Some(prefix) = clean.strip_suffix(".*") {
                return target.starts_with(prefix)
                    && matches!(
                        target.as_bytes().get(prefix.len()),
                        Some(b'.') | Some(b':')
                    );
            }
            if let Some(prefix) = clean.strip_suffix(":*") {
                return target.starts_with(prefix)
                    && matches!(
                        target.as_bytes().get(prefix.len()),
                        Some(b'.') | Some(b':')
                    );
            }
            false
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteInstallState {
    #[default]
    Disabled,
    Installing,
    Updating,
    Ready,
    Outdated,
    Error,
}

impl RemoteInstallState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Installing => "installing",
            Self::Updating => "updating",
            Self::Ready => "ready",
            Self::Outdated => "outdated",
            Self::Error => "error",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "installing" => Self::Installing,
            "updating" => Self::Updating,
            "ready" => Self::Ready,
            "outdated" => Self::Outdated,
            "error" => Self::Error,
            _ => Self::Disabled,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostBotStatus {
    pub host_name: String,
    #[serde(default)]
    pub host_kind: String,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub transport: HostTransportKind,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub rtt_ms: Option<f64>,
    #[serde(default)]
    pub daemon_version: Option<String>,
    #[serde(default)]
    pub max_concurrent_workers: u32,
    #[serde(default)]
    pub active_workers: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default)]
    pub install_state: RemoteInstallState,
    #[serde(default)]
    pub install_step: Option<String>,
    #[serde(default)]
    pub remote_os: Option<String>,
    #[serde(default)]
    pub remote_arch: Option<String>,
    #[serde(default)]
    pub remote_bin_path: Option<String>,
    #[serde(default)]
    pub installed_build_id: Option<String>,
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub installed_plugin_version: Option<String>,
    #[serde(default)]
    pub plugin_update_available: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotChatSummary {
    pub id: String,
    pub bot_id: String,
    #[serde(default)]
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub tern_session_name: Option<String>,
    #[serde(default)]
    pub tern_pane_id: Option<u64>,
    #[serde(default)]
    pub provider_session_id: Option<String>,
    #[serde(default)]
    pub thread_key: Option<String>,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_ask: Option<String>,
    #[serde(default)]
    pub last_answer: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub headless_state: Option<String>,
    #[serde(default)]
    pub headless_pid: Option<u32>,
    #[serde(default)]
    pub headless_pane_id: Option<u64>,
    #[serde(default)]
    pub headless_started_at: Option<i64>,
    #[serde(default)]
    pub last_headless_at: Option<i64>,
    #[serde(default)]
    pub last_headless_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotWorkerSummary {
    pub dispatch_id: String,
    pub task_id: String,
    pub title: String,
    pub host_name: String,
    pub agent: String,
    pub status: String,
    #[serde(default)]
    pub tern_session_name: Option<String>,
    #[serde(default)]
    pub tern_pane_id: Option<u64>,
    #[serde(default)]
    pub worktree_branch: Option<String>,
    #[serde(default)]
    pub progress_note: Option<String>,
    #[serde(default)]
    pub started_at: i64,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotSummary {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub host_name: String,
    pub agent: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub automation_config: crate::AutomationExecConfig,
    #[serde(default)]
    pub role: BotRole,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub status: BotRunStatus,
    #[serde(default)]
    pub avatar_color: String,
    #[serde(default)]
    pub home_chat_id: Option<String>,
    #[serde(default)]
    pub home_dir: Option<String>,
    #[serde(default)]
    pub working_dirs: Vec<String>,
    #[serde(default)]
    pub chats: Vec<BotChatSummary>,
    #[serde(default)]
    pub workers: Vec<BotWorkerSummary>,
    #[serde(default)]
    pub open_items_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub unread_mail_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub failed_mail_count: u32,
    #[serde(default)]
    pub updated_at: i64,
}

impl BotSummary {
    pub fn bot_ref(&self) -> String {
        format!("{}/{}", self.host_name, self.slug)
    }

    pub fn initials(&self) -> String {
        let mut chars = self
            .name
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect::<String>();
        if chars.is_empty() {
            chars = self.slug.chars().take(2).collect();
        }
        chars.to_uppercase()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CreateBotInput {
    pub host: String,
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub template: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub role: Option<BotRole>,
    #[serde(default)]
    pub default_cwd: Option<String>,
    #[serde(default)]
    pub working_dirs: Vec<String>,
}
