use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupId {
    #[default]
    Todo,
    Doing,
    Review,
    Paused,
    Stuck,
    Done,
}

impl GroupId {
    pub const ALL: [GroupId; 6] = [
        GroupId::Todo,
        GroupId::Doing,
        GroupId::Review,
        GroupId::Paused,
        GroupId::Stuck,
        GroupId::Done,
    ];

    pub fn id_str(self) -> &'static str {
        match self {
            GroupId::Todo => "todo",
            GroupId::Doing => "doing",
            GroupId::Review => "review",
            GroupId::Paused => "paused",
            GroupId::Stuck => "stuck",
            GroupId::Done => "done",
        }
    }

    pub fn from_str_id(s: &str) -> Option<Self> {
        match s {
            "todo" => Some(GroupId::Todo),
            "doing" => Some(GroupId::Doing),
            "review" => Some(GroupId::Review),
            "paused" => Some(GroupId::Paused),
            "stuck" => Some(GroupId::Stuck),
            "done" => Some(GroupId::Done),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GroupId::Todo => "TODO",
            GroupId::Doing => "WORKING",
            GroupId::Review => "REVIEW",
            GroupId::Paused => "PAUSED",
            GroupId::Stuck => "STUCK",
            GroupId::Done => "DONE",
        }
    }

    pub fn tone(self) -> &'static str {
        match self {
            GroupId::Todo => "info",
            GroupId::Doing => "warning",
            GroupId::Review => "info",
            GroupId::Paused => "neutral",
            GroupId::Stuck => "warning",
            GroupId::Done => "success",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Left,
    Right,
}

impl Side {
    pub fn flipped(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockMode {
    #[default]
    Inside,
    Beside,
    Floating,
}

impl DockMode {
    pub fn next(self) -> Self {
        match self {
            DockMode::Inside => DockMode::Beside,
            DockMode::Beside => DockMode::Floating,
            DockMode::Floating => DockMode::Inside,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DockMode::Inside => "Trong Tern",
            DockMode::Beside => "Bên cạnh",
            DockMode::Floating => "Tách rời",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            DockMode::Inside => "In",
            DockMode::Beside => "Out",
            DockMode::Floating => "Flt",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    #[default]
    None,
    Read,
    Unread,
    Waiting,
    Working,
}

impl ItemStatus {
    pub fn merge(self, other: Self) -> Self {
        if other > self { other } else { self }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StageInsets {
    #[serde(default)]
    pub top: f32,
    #[serde(default)]
    pub bottom: f32,
    #[serde(default)]
    pub gap: f32,
    #[serde(default)]
    pub rail_left: f32,
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default)]
    pub viewport_w: f32,
    #[serde(default)]
    pub viewport_h: f32,
}

fn default_scale() -> f32 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostInfo {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub rtt_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneInfo {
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
    pub floating: bool,
    #[serde(default)]
    pub is_agent: bool,
    #[serde(default)]
    pub agent_kind: Option<String>,
    #[serde(default)]
    pub agent_state: Option<String>,
    #[serde(default)]
    pub plan_pending: bool,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub alert: bool,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub status: ItemStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: u64,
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
    pub icon: String,
    #[serde(default)]
    pub has_agent: bool,
    #[serde(default)]
    pub status: ItemStatus,
    #[serde(default)]
    pub panes: Vec<PaneInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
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
    pub locked: bool,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub status: ItemStatus,
    #[serde(default)]
    pub tabs: Vec<TabInfo>,
    #[serde(default)]
    pub dormant: bool,
}

impl SessionInfo {
    pub fn skey(&self) -> String {
        let host = if self.host_name.is_empty() {
            "local"
        } else {
            self.host_name.as_str()
        };
        format!("{host}::{}", self.name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TernSnapshot {
    #[serde(default)]
    pub hosts: Vec<HostInfo>,
    #[serde(default)]
    pub sessions: Vec<SessionInfo>,
    #[serde(default)]
    pub focused_pane: Option<u64>,
    #[serde(default)]
    pub focused_tab: Option<u64>,
    #[serde(default)]
    pub focused_session: Option<u64>,
    #[serde(default = "default_dark")]
    pub theme_dark: bool,
}

fn default_dark() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionRow {
    pub id: String,
    pub label: String,
    pub text: String,
    pub tone: String,
    pub host_id: u64,
    pub session_id: u64,
    #[serde(default)]
    pub tab_id: Option<u64>,
    #[serde(default)]
    pub pane_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeToApp {
    Init {
        #[serde(default)]
        window_key: String,
        #[serde(default)]
        parent_pid: Option<u32>,
        #[serde(default)]
        data_dir: String,
        #[serde(default = "default_dark")]
        theme_dark: bool,
        #[serde(default)]
        active_pane: Option<u64>,
        #[serde(default)]
        insets: Option<StageInsets>,
    },
    Snapshot(TernSnapshot),
    ToggleVisibility {
        #[serde(default)]
        visible: Option<bool>,
    },
    FlipSide,
    OpenOverview,
    OpenMovePicker,
    SetDockMode {
        mode: DockMode,
    },
    StageInsets(StageInsets),
    AssignSessionStage {
        skey: String,
        stage: GroupId,
    },
    SessionRenamed {
        old_skey: String,
        new_skey: String,
        new_name: String,
    },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppToBridge {
    Ready,
    SetDockCss {
        visible: bool,
        side: Side,
        width_px: u32,
        reserve_space: bool,
    },
    FocusSession {
        host_id: u64,
        session_id: u64,
    },
    FocusTab {
        host_id: u64,
        session_id: u64,
        tab_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        pane_id: Option<u64>,
    },
    FocusPane {
        host_id: u64,
        session_id: u64,
        tab_id: u64,
        pane_id: u64,
    },
    NewSession {
        stage: GroupId,
        prompt_name: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    RenameSession {
        session_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_skey: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old_name: Option<String>,
    },
    CloseSession {
        session_id: u64,
    },
    NewTab {
        host_id: u64,
        session_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        omp: bool,
    },
    RenameTab {
        tab_id: u64,
    },
    CloseTab {
        tab_id: u64,
    },
    OrderTab {
        tab_id: u64,
        position: u32,
    },
    SplitPane {
        pane_id: u64,
        dir: String,
    },
    ClosePane {
        pane_id: u64,
    },
    RequestRefresh,
    ChromeSummary {
        visible: bool,
        current_stage_label: String,
        current_stage_tone: String,
        working_count: u32,
        waiting_count: u32,
        unread_count: u32,
        total_agents: u32,
        attention_rows: Vec<AttentionRow>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_bridge_to_app_snapshot() {
        let msg = BridgeToApp::Snapshot(TernSnapshot {
            hosts: vec![HostInfo {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            }],
            sessions: vec![SessionInfo {
                id: 100,
                name: "KKAgent".into(),
                host_id: 1,
                host_name: "TT-PC-2".into(),
                host_kind: "local".into(),
                host_state: "connected".into(),
                current: true,
                locked: false,
                busy: true,
                status: ItemStatus::Working,
                tabs: vec![TabInfo {
                    id: 200,
                    pos: 1,
                    title: "omp".into(),
                    name: None,
                    cwd: Some("D:\\Developer".into()),
                    active: true,
                    busy: true,
                    icon: "app-omp".into(),
                    has_agent: true,
                    status: ItemStatus::Working,
                    panes: vec![],
                }],
                dormant: false,
            }],
            focused_pane: Some(300),
            focused_tab: Some(200),
            focused_session: Some(100),
            theme_dark: true,
        });
        let raw = serde_json::to_string(&msg).unwrap();
        let back: BridgeToApp = serde_json::from_str(&raw).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn roundtrip_app_to_bridge_commands() {
        let cmd = AppToBridge::SetDockCss {
            visible: true,
            side: Side::Left,
            width_px: 340,
            reserve_space: true,
        };
        let raw = serde_json::to_string(&cmd).unwrap();
        assert!(raw.contains("\"type\":\"set_dock_css\""));
        let back: AppToBridge = serde_json::from_str(&raw).unwrap();
        assert_eq!(cmd, back);
    }

    #[test]
    fn roundtrip_dormant_and_session_rename_messages() {
        let renamed: BridgeToApp = serde_json::from_str(
            r#"{"type":"session_renamed","old_skey":"local::A","new_skey":"local::B","new_name":"B"}"#,
        )
        .unwrap();
        assert_eq!(
            renamed,
            BridgeToApp::SessionRenamed {
                old_skey: "local::A".into(),
                new_skey: "local::B".into(),
                new_name: "B".into(),
            }
        );

        let nt_resurrect = AppToBridge::NewTab {
            host_id: 0,
            session_id: 0,
            host_name: Some("local".into()),
            session_name: Some("work".into()),
            cwd: Some("D:\\proj".into()),
            omp: true,
        };
        let nt_raw = serde_json::to_string(&nt_resurrect).unwrap();
        assert_eq!(serde_json::from_str::<AppToBridge>(&nt_raw).unwrap(), nt_resurrect);

        let nt_live: AppToBridge =
            serde_json::from_str(r#"{"type":"new_tab","host_id":1,"session_id":9,"omp":false}"#)
                .unwrap();
        assert_eq!(
            nt_live,
            AppToBridge::NewTab {
                host_id: 1,
                session_id: 9,
                host_name: None,
                session_name: None,
                cwd: None,
                omp: false,
            }
        );

        let ren = AppToBridge::RenameSession {
            session_id: 0,
            old_skey: Some("local::A".into()),
            old_name: Some("A".into()),
        };
        let ren_raw = serde_json::to_string(&ren).unwrap();
        assert_eq!(serde_json::from_str::<AppToBridge>(&ren_raw).unwrap(), ren);

        let sess: SessionInfo =
            serde_json::from_str(r#"{"id":1,"name":"S","host_id":1}"#).unwrap();
        assert!(!sess.dormant);
    }
}
