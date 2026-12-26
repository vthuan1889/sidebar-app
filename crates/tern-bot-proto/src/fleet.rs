use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetHost {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub rtt_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetPane {
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub program: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub is_agent: bool,
    #[serde(default)]
    pub agent_kind: Option<String>,
    #[serde(default)]
    pub agent_state: Option<String>,
    #[serde(default)]
    pub plan_pending: bool,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub waiting_kind: Option<String>,
    #[serde(default)]
    pub waiting_prompt: Option<String>,
    #[serde(default)]
    pub waiting_options: Vec<String>,
    #[serde(default)]
    pub provider_session_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetTab {
    pub id: u64,
    #[serde(default)]
    pub pos: u32,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub panes: Vec<FleetPane>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetSession {
    pub id: u64,
    pub name: String,
    pub host_id: u64,
    #[serde(default)]
    pub host_name: String,
    #[serde(default)]
    pub host_kind: String,
    #[serde(default)]
    pub host_state: String,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub tabs: Vec<FleetTab>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetSnapshot {
    #[serde(default)]
    pub hosts: Vec<FleetHost>,
    #[serde(default)]
    pub sessions: Vec<FleetSession>,
    #[serde(default)]
    pub focused_pane: Option<u64>,
    #[serde(default)]
    pub focused_tab: Option<u64>,
    #[serde(default)]
    pub focused_session: Option<u64>,
}
