use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModelProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

fn clean_opt_str(v: Option<&str>) -> Option<String> {
    let trimmed = v?.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("inherit")
        || trimmed.eq_ignore_ascii_case("default")
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

impl AgentModelProfile {
    pub fn normalized(&self) -> Self {
        let effort = clean_opt_str(self.effort.as_deref()).and_then(|e| {
            if e.eq_ignore_ascii_case("auto") {
                None
            } else {
                Some(e.to_ascii_lowercase())
            }
        });
        Self {
            agent: clean_opt_str(self.agent.as_deref()).map(|a| a.to_ascii_lowercase()),
            model: clean_opt_str(self.model.as_deref()),
            effort,
        }
    }

    pub fn is_empty(&self) -> bool {
        let n = self.normalized();
        n.agent.is_none() && n.model.is_none() && n.effort.is_none()
    }
}

// [omp-persistent:start]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmpPersistentConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agents: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_cmd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_timeout_s: Option<u32>,
}

impl OmpPersistentConfig {
    pub fn normalized(&self) -> Self {
        let verify_cmd = self
            .verify_cmd
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && !s.eq_ignore_ascii_case("off")
                    && !s.eq_ignore_ascii_case("none")
            })
            .map(ToString::to_string);
        Self {
            enabled: self.enabled,
            max_rounds: self.max_rounds.filter(|&v| v > 0),
            max_minutes: self.max_minutes.filter(|&v| v > 0),
            max_agents: self.max_agents,
            verify_cmd,
            verify_timeout_s: self.verify_timeout_s.filter(|&v| v > 0),
        }
    }

    pub fn is_empty(&self) -> bool {
        let n = self.normalized();
        n.enabled.is_none()
            && n.max_rounds.is_none()
            && n.max_minutes.is_none()
            && n.max_agents.is_none()
            && n.verify_cmd.is_none()
            && n.verify_timeout_s.is_none()
    }

    pub fn merge_over(&self, fallback: &Self) -> Self {
        let a = self.normalized();
        let b = fallback.normalized();
        Self {
            enabled: a.enabled.or(b.enabled),
            max_rounds: a.max_rounds.or(b.max_rounds),
            max_minutes: a.max_minutes.or(b.max_minutes),
            max_agents: a.max_agents.or(b.max_agents),
            verify_cmd: a.verify_cmd.or(b.verify_cmd),
            verify_timeout_s: a.verify_timeout_s.or(b.verify_timeout_s),
        }
    }

    pub fn is_auto_armed(&self) -> bool {
        self.enabled == Some(true)
    }
}
// [omp-persistent:end]

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationExecConfig {
    #[serde(default)]
    pub coordinator: AgentModelProfile,
    #[serde(default)]
    pub worker: AgentModelProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm_enabled: Option<bool>,
    // [omp-persistent:start]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omp_persistent: Option<OmpPersistentConfig>,
    // [omp-persistent:end]
}

impl AutomationExecConfig {
    pub fn normalized(&self) -> Self {
        // [omp-persistent:start]
        let omp_persistent = self
            .omp_persistent
            .as_ref()
            .map(OmpPersistentConfig::normalized)
            .filter(|c| !c.is_empty());
        // [omp-persistent:end]
        Self {
            coordinator: self.coordinator.normalized(),
            worker: self.worker.normalized(),
            swarm_enabled: self.swarm_enabled,
            // [omp-persistent]
            omp_persistent,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.coordinator.is_empty()
            && self.worker.is_empty()
            && self.swarm_enabled.is_none()
            // [omp-persistent]
            && self.omp_persistent.as_ref().is_none_or(OmpPersistentConfig::is_empty)
    }

    pub fn default_global() -> Self {
        Self {
            coordinator: AgentModelProfile {
                agent: Some("omp".into()),
                model: None,
                effort: None,
            },
            worker: AgentModelProfile {
                agent: Some("omp".into()),
                model: None,
                effort: None,
            },
            swarm_enabled: Some(true),
            // [omp-persistent]
            omp_persistent: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAgentProfile {
    pub agent: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub source: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAutomationExecConfig {
    pub coordinator: ResolvedAgentProfile,
    pub worker: ResolvedAgentProfile,
    pub swarm_enabled: bool,
    // [omp-persistent:start]
    #[serde(default)]
    pub omp_persistent: OmpPersistentConfig,
    // [omp-persistent:end]
}

fn resolve_profile_stack(
    layers: &[(&str, AgentModelProfile)],
    fallback_agent: &str,
    fallback_source: &str,
) -> ResolvedAgentProfile {
    let mut winning_agent: Option<String> = None;
    let mut winning_source: Option<&str> = None;

    for (src, prof) in layers {
        if let Some(ag) = &prof.agent {
            winning_agent = Some(ag.clone());
            winning_source = Some(*src);
            break;
        }
    }

    let agent = winning_agent.unwrap_or_else(|| fallback_agent.to_ascii_lowercase());
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut highest_src: Option<&str> = None;

    for (src, prof) in layers {
        if let Some(layer_agent) = &prof.agent
            && !layer_agent.eq_ignore_ascii_case(&agent)
        {
            break;
        }
        let mut contributed = prof.agent.is_some();
        if model.is_none()
            && let Some(m) = &prof.model
        {
            model = Some(m.clone());
            contributed = true;
        }
        if effort.is_none()
            && let Some(e) = &prof.effort
        {
            effort = Some(e.clone());
            contributed = true;
        }
        if contributed && highest_src.is_none() {
            highest_src = Some(*src);
        }
    }

    let source = highest_src
        .or(winning_source)
        .unwrap_or(fallback_source)
        .to_string();

    ResolvedAgentProfile {
        agent,
        model,
        effort,
        source,
    }
}

pub fn resolve_automation_exec_config(
    global: &AutomationExecConfig,
    bot_base: &AgentModelProfile,
    bot_override: &AutomationExecConfig,
    auto_override: &AutomationExecConfig,
) -> ResolvedAutomationExecConfig {
    let g = global.normalized();
    let base = bot_base.normalized();
    let bo = bot_override.normalized();
    let ao = auto_override.normalized();

    let coord_layers = [
        ("automation", ao.coordinator),
        ("bot", bo.coordinator),
        ("default", g.coordinator),
        ("bot_base", base),
    ];
    let coordinator = resolve_profile_stack(&coord_layers, "omp", "default");

    let worker_layers = [
        ("automation", ao.worker),
        ("bot", bo.worker),
        ("default", g.worker),
    ];
    let worker = resolve_profile_stack(&worker_layers, &coordinator.agent, "default");

    let swarm_enabled = ao
        .swarm_enabled
        .or(bo.swarm_enabled)
        .or(g.swarm_enabled)
        .unwrap_or(true);

    // [omp-persistent:start]
    let omp_persistent = ao
        .omp_persistent
        .unwrap_or_default()
        .merge_over(&bo.omp_persistent.unwrap_or_default())
        .merge_over(&g.omp_persistent.unwrap_or_default());
    // [omp-persistent:end]

    ResolvedAutomationExecConfig {
        coordinator,
        worker,
        swarm_enabled,
        // [omp-persistent]
        omp_persistent,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentModelOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCatalogEntry {
    pub agent: String,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub models: Vec<AgentModelOption>,
    #[serde(default)]
    pub default_efforts: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub run_id: String,
    pub title: String,
    pub spec: String,
    pub target_host: String,
    #[serde(default)]
    pub repo_path: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub worktree_mode: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub depth: i64,
    #[serde(default)]
    pub auto_dispatch: bool,
    #[serde(default)]
    pub result_summary: Option<String>,
    #[serde(default)]
    pub item_id: Option<i64>,
    #[serde(default)]
    pub deps: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DispatchSummary {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    #[serde(default)]
    pub task_title: String,
    #[serde(default)]
    pub creator_dispatch_id: Option<String>,
    pub target_host: String,
    #[serde(default)]
    pub ownership: String,
    #[serde(default)]
    pub remote_dispatch_id: Option<String>,
    pub agent: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub execution_mode: String,
    #[serde(default)]
    pub tern_session_name: Option<String>,
    #[serde(default)]
    pub tern_pane_id: Option<u64>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub progress_note: Option<String>,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub settled_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
    pub id: String,
    pub bot_id: String,
    #[serde(default)]
    pub bot_ref: String,
    pub objective: String,
    pub cwd: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub worker_agent: Option<String>,
    #[serde(default)]
    pub worker_model: Option<String>,
    #[serde(default)]
    pub worker_effort: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub settled_at: Option<i64>,
    #[serde(default)]
    pub tasks: Vec<TaskSummary>,
    #[serde(default)]
    pub dispatches: Vec<DispatchSummary>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailUrgency {
    Passive,
    #[default]
    Normal,
    Immediate,
    Interrupt,
}

impl MailUrgency {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "passive",
            Self::Normal => "normal",
            Self::Immediate => "immediate",
            Self::Interrupt => "interrupt",
        }
    }

    pub fn from_str_strict(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "passive" => Ok(Self::Passive),
            "normal" => Ok(Self::Normal),
            "immediate" | "urgent" | "wake_now" | "now" | "steer" | "high" => Ok(Self::Immediate),
            "interrupt" => Ok(Self::Interrupt),
            other => Err(format!(
                "invalid_params: unknown urgency '{other}' (expected passive|normal|immediate|interrupt)"
            )),
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        Self::from_str_strict(s).unwrap_or(Self::Normal)
    }

    pub fn is_passive(self) -> bool {
        matches!(self, Self::Passive)
    }

    pub fn wakes_when_working(self) -> bool {
        matches!(self, Self::Immediate | Self::Interrupt)
    }

    pub fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }
}

fn default_mail_urgency() -> String {
    "normal".into()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MailMessageSummary {
    pub id: String,
    pub from_addr: String,
    #[serde(default)]
    pub from_chat_id: Option<String>,
    pub to_addr: String,
    #[serde(default)]
    pub to_chat_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub dispatch_id: Option<String>,
    #[serde(default)]
    pub item_id: Option<i64>,
    pub msg_type: String,
    #[serde(default)]
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub thread_key: Option<String>,
    #[serde(default)]
    pub wake_state: Option<String>,
    #[serde(default)]
    pub wake_mode: Option<String>,
    #[serde(default = "default_mail_urgency")]
    pub urgency: String,
    #[serde(default)]
    pub wake_attempts: u32,
    #[serde(default)]
    pub wake_error: Option<String>,
    #[serde(default)]
    pub delivery_id: Option<String>,
    #[serde(default)]
    pub acked_at: Option<i64>,
    #[serde(default)]
    pub created_at: i64,
}

impl MailMessageSummary {
    pub fn parsed_urgency(&self) -> MailUrgency {
        MailUrgency::from_str_lossy(&self.urgency)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WakeDeliveryReceipt {
    pub status: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub thread_key: Option<String>,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub pane_id: Option<u64>,
    #[serde(default)]
    pub provider_session_id: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutomationSummary {
    pub id: String,
    pub bot_id: String,
    #[serde(default)]
    pub bot_ref: String,
    #[serde(default)]
    pub bot_name: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub enabled: bool,
    pub trigger_kind: String,
    #[serde(default)]
    pub trigger_spec: Value,
    #[serde(default)]
    pub target_chat_mode: String,
    pub prompt: String,
    #[serde(default)]
    pub exec_config: AutomationExecConfig,
    #[serde(default)]
    pub linked_item_id: Option<i64>,
    #[serde(default)]
    pub next_run_at: Option<i64>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub last_run_at: Option<i64>,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_summary: Option<String>,
    #[serde(default)]
    pub last_chat_id: Option<String>,
    #[serde(default)]
    pub last_orch_run_id: Option<String>,
}

impl AutomationSummary {
    pub fn is_finished_once(&self) -> bool {
        self.trigger_kind == "once"
            && !self.enabled
            && self.last_run_at.is_some()
            && !matches!(self.last_status.as_deref(), Some("running" | "failed"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunSummary {
    pub id: String,
    pub automation_id: String,
    pub status: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub orch_run_id: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub ended_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotGroupMemberSummary {
    pub group_id: String,
    pub host_name: String,
    pub bot_slug: String,
    pub bot_name: String,
    #[serde(default)]
    pub is_remote: bool,
    #[serde(default)]
    pub joined_after_seq: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotGroupMessageSummary {
    pub id: String,
    pub group_id: String,
    pub seq: i64,
    pub author_kind: String,
    pub author_ref: String,
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub handoff_depth: u32,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotGroupSummary {
    pub id: String,
    pub name: String,
    pub host_name: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub members: Vec<BotGroupMemberSummary>,
    #[serde(default)]
    pub messages: Vec<BotGroupMessageSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnectorSummary {
    pub id: String,
    pub bot_id: String,
    #[serde(default)]
    pub bot_ref: String,
    #[serde(default)]
    pub bot_name: String,
    pub kind: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub redacted_config: Value,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotMemberSummary {
    pub id: String,
    pub bot_id: String,
    #[serde(default)]
    pub bot_ref: String,
    pub source: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    pub external_user_id: String,
    pub display_name: String,
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub created_at: i64,
}
