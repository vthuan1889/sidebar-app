use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub created_at: i64,
    #[serde(default)]
    pub settled_at: Option<i64>,
    #[serde(default)]
    pub tasks: Vec<TaskSummary>,
    #[serde(default)]
    pub dispatches: Vec<DispatchSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MailMessageSummary {
    pub id: String,
    pub from_addr: String,
    pub to_addr: String,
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
    pub delivery_id: Option<String>,
    #[serde(default)]
    pub acked_at: Option<i64>,
    #[serde(default)]
    pub created_at: i64,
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
    pub enabled: bool,
    pub trigger_kind: String,
    #[serde(default)]
    pub trigger_spec: Value,
    #[serde(default)]
    pub target_chat_mode: String,
    pub prompt: String,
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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunSummary {
    pub id: String,
    pub automation_id: String,
    pub status: String,
    #[serde(default)]
    pub chat_id: Option<String>,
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
