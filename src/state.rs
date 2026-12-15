use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_bot_proto::{
    AskOption, AutomationSummary, BotChatSummary, BotGroupMemberSummary, BotGroupMessageSummary,
    BotGroupSummary, BotMemberSummary, BotRole, BotRunStatus, BotSummary, BotWorkerSummary,
    BotsSnapshot, ConnectorSummary, CreateBotInput, DispatchSummary, HostBotStatus,
    HostTransportKind, NeedsYouAsk, RemoteInstallState, RunSummary, TaskSummary, WorkItemLink,
    WorkItemStatus, WorkItemSummary, slugify,
};

use crate::protocol::{
    AppToBridge, AttentionRow, DockMode, GroupId, HostInfo, ItemStatus, PaneInfo, SessionInfo,
    Side, StageInsets, TabInfo, TernSnapshot,
};

pub const DEFAULT_WIDTH_PX: u32 = 340;
pub const MIN_WIDTH_PX: u32 = 220;
pub const MAX_WIDTH_PX: u32 = 760;
pub const WIDTH_SHARE: f32 = 0.60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadgeVis {
    #[serde(default = "yes")]
    pub total: bool,
    #[serde(default = "yes")]
    pub running: bool,
    #[serde(default = "yes")]
    pub idle: bool,
    #[serde(default = "yes")]
    pub waiting: bool,
    #[serde(default)]
    pub hide_zero: bool,
}

fn yes() -> bool {
    true
}

impl Default for BadgeVis {
    fn default() -> Self {
        Self {
            total: true,
            running: true,
            idle: true,
            waiting: true,
            hide_zero: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub host_name: String,
    pub host_kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cwd: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarTab {
    #[default]
    Sessions,
    Bots,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSessionMode {
    #[default]
    Grouped,
    Mixed,
    Hidden,
}

impl BotSessionMode {
    pub fn next(self) -> Self {
        match self {
            Self::Grouped => Self::Hidden,
            Self::Hidden => Self::Mixed,
            Self::Mixed => Self::Grouped,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Grouped => "Gom riêng",
            Self::Mixed => "Hiện chung",
            Self::Hidden => "Ẩn bot",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewTab {
    #[default]
    Kanban,
    Bots,
    NeedsYou,
    AutomationsGroups,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotDetailTab {
    #[default]
    Items,
    Workers,
    Automations,
    SoulMemory,
    Settings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoFormMode {
    Create,
    Edit {
        automation_id: String,
        bot_ref: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CronMode {
    #[default]
    EveryMinutes,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CronPopupGrid {
    Hour,
    Minute,
    DayOfMonth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CronPickerState {
    pub mode: CronMode,
    pub every_minutes: u8,
    pub every_hours: u8,
    pub hour: u8,
    pub minute: u8,
    pub weekdays: [bool; 7],
    pub day_of_month: u8,
}

impl Default for CronPickerState {
    fn default() -> Self {
        Self {
            mode: CronMode::EveryMinutes,
            every_minutes: 15,
            every_hours: 1,
            hour: 9,
            minute: 0,
            weekdays: [false, true, true, true, true, true, false],
            day_of_month: 1,
        }
    }
}

impl CronPickerState {
    pub fn from_cron_expr(expr: &str) -> Self {
        let mut st = Self::default();
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 || fields[3] != "*" {
            st.mode = CronMode::Custom;
            return st;
        }
        let (min_s, hr_s, dom_s, dow_s) = (fields[0], fields[1], fields[2], fields[4]);

        if hr_s == "*" && dom_s == "*" && dow_s == "*" {
            if min_s == "*" {
                st.mode = CronMode::EveryMinutes;
                st.every_minutes = 1;
                return st;
            }
            if let Some(step) = min_s
                .strip_prefix("*/")
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|&n| (1..=59).contains(&n))
            {
                st.mode = CronMode::EveryMinutes;
                st.every_minutes = step;
                return st;
            }
        }

        if let Some(m) = min_s.parse::<u8>().ok().filter(|&v| v <= 59) {
            if dom_s == "*" && dow_s == "*" {
                if hr_s == "*" {
                    st.mode = CronMode::Hourly;
                    st.every_hours = 1;
                    st.minute = m;
                    return st;
                }
                if let Some(h_step) = hr_s
                    .strip_prefix("*/")
                    .and_then(|n| n.parse::<u8>().ok())
                    .filter(|&n| (1..=23).contains(&n))
                {
                    st.mode = CronMode::Hourly;
                    st.every_hours = h_step;
                    st.minute = m;
                    return st;
                }
                if let Some(h) = hr_s.parse::<u8>().ok().filter(|&v| v <= 23) {
                    st.mode = CronMode::Daily;
                    st.hour = h;
                    st.minute = m;
                    return st;
                }
            } else if dom_s == "*" && dow_s != "*" {
                if let (Some(h), Some(days)) = (
                    hr_s.parse::<u8>().ok().filter(|&v| v <= 23),
                    parse_cron_dow(dow_s),
                ) {
                    st.mode = CronMode::Weekly;
                    st.hour = h;
                    st.minute = m;
                    st.weekdays = days;
                    return st;
                }
            } else if dow_s == "*" && dom_s != "*" {
                if let (Some(h), Some(d)) = (
                    hr_s.parse::<u8>().ok().filter(|&v| v <= 23),
                    dom_s.parse::<u8>().ok().filter(|&v| (1..=31).contains(&v)),
                ) {
                    st.mode = CronMode::Monthly;
                    st.hour = h;
                    st.minute = m;
                    st.day_of_month = d;
                    return st;
                }
            }
        }

        st.mode = CronMode::Custom;
        st
    }

    pub fn to_cron_expr(&self) -> Option<String> {
        match self.mode {
            CronMode::EveryMinutes => {
                let n = self.every_minutes.clamp(1, 59);
                if n <= 1 {
                    Some("* * * * *".into())
                } else {
                    Some(format!("*/{n} * * * *"))
                }
            }
            CronMode::Hourly => {
                let m = self.minute.min(59);
                let h = self.every_hours.clamp(1, 23);
                if h <= 1 {
                    Some(format!("{m} * * * *"))
                } else {
                    Some(format!("{m} */{h} * * *"))
                }
            }
            CronMode::Daily => Some(format!("{} {} * * *", self.minute.min(59), self.hour.min(23))),
            CronMode::Weekly => Some(format!(
                "{} {} * * {}",
                self.minute.min(59),
                self.hour.min(23),
                format_cron_dow(&self.weekdays)
            )),
            CronMode::Monthly => Some(format!(
                "{} {} {} * *",
                self.minute.min(59),
                self.hour.min(23),
                self.day_of_month.clamp(1, 31)
            )),
            CronMode::Custom => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoGroupsSubTab {
    #[default]
    Automations,
    Groups,
    Connectors,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub side: Side,
    #[serde(default)]
    pub dock_mode: DockMode,
    #[serde(default = "default_width")]
    pub width_px: u32,
    #[serde(default)]
    pub groups: HashMap<String, GroupId>,
    #[serde(default)]
    pub manual_groups: HashMap<String, bool>,
    #[serde(default)]
    pub session_order: HashMap<String, f64>,
    #[serde(default)]
    pub saved_sessions: HashMap<String, SavedSession>,
    #[serde(default)]
    pub fold_groups: HashMap<GroupId, bool>,
    #[serde(default)]
    pub fold_sessions: HashMap<String, bool>,
    #[serde(default)]
    pub fold_tabs: HashMap<String, bool>,
    #[serde(default)]
    pub marked_tabs: HashMap<String, bool>,
    #[serde(default)]
    pub badge_vis: BadgeVis,
    #[serde(default)]
    pub stage_vis: HashMap<GroupId, bool>,
    #[serde(default)]
    pub hide_empty: bool,
    #[serde(default)]
    pub bot_session_mode: BotSessionMode,
    #[serde(default)]
    pub session_bot_override: HashMap<String, bool>,
    #[serde(default)]
    pub expand_group_bots: HashMap<GroupId, bool>,
    #[serde(default)]
    pub show_bots_in_sidebar: bool,
    #[serde(default)]
    pub sidebar_tab: SidebarTab,
    #[serde(default)]
    pub fold_bots: HashMap<String, bool>,
    #[serde(default)]
    pub fold_bot_hosts: HashMap<String, bool>,
}

fn default_width() -> u32 {
    DEFAULT_WIDTH_PX
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            visible: true,
            side: Side::Left,
            dock_mode: DockMode::Inside,
            width_px: DEFAULT_WIDTH_PX,
            groups: HashMap::new(),
            manual_groups: HashMap::new(),
            session_order: HashMap::new(),
            saved_sessions: HashMap::new(),
            fold_groups: HashMap::new(),
            fold_sessions: HashMap::new(),
            fold_tabs: HashMap::new(),
            marked_tabs: HashMap::new(),
            badge_vis: BadgeVis::default(),
            stage_vis: HashMap::new(),
            hide_empty: false,
            bot_session_mode: BotSessionMode::default(),
            session_bot_override: HashMap::new(),
            expand_group_bots: HashMap::new(),
            show_bots_in_sidebar: false,
            sidebar_tab: SidebarTab::default(),
            fold_bots: HashMap::new(),
            fold_bot_hosts: HashMap::new(),
        }
    }
}

impl PersistedState {
    pub fn clamp_width(raw: u32, viewport_w: f32) -> u32 {
        let max_by_vp = if viewport_w > 100.0 {
            ((viewport_w * WIDTH_SHARE).round() as u32).clamp(MIN_WIDTH_PX, MAX_WIDTH_PX)
        } else {
            MAX_WIDTH_PX
        };
        raw.clamp(MIN_WIDTH_PX, max_by_vp)
    }

    pub fn is_stage_visible(&self, g: GroupId) -> bool {
        self.stage_vis.get(&g).copied().unwrap_or(true)
    }

    pub fn effective_sidebar_tab(&self) -> SidebarTab {
        if self.show_bots_in_sidebar {
            self.sidebar_tab
        } else {
            SidebarTab::Sessions
        }
    }

    pub fn is_group_bots_expanded(&self, g: GroupId) -> bool {
        self.expand_group_bots.get(&g).copied().unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default)]
pub struct GroupCounts {
    pub total: u32,
    pub running: u32,
    pub idle: u32,
    pub unread: u32,
    pub waiting: u32,
    pub marked: u32,
}

#[derive(Clone, Debug)]
pub struct OrderedSession {
    pub info: SessionInfo,
    pub skey: String,
    pub group: GroupId,
    pub pos: usize,
    pub pane_count: usize,
    pub is_bot: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GroupPartition {
    pub regular: Vec<OrderedSession>,
    pub bots: Vec<OrderedSession>,
    pub regular_counts: GroupCounts,
    pub bot_counts: GroupCounts,
}

impl GroupPartition {
    pub fn visible_session_count(&self) -> usize {
        self.regular.len() + self.bots.len()
    }
}

#[derive(Clone, Debug)]
pub struct OverviewAttention {
    pub waiting: Vec<AttentionItem>,
    pub unread: Vec<AttentionItem>,
    pub marked: Vec<AttentionItem>,
}

#[derive(Clone, Debug)]
pub struct AttentionItem {
    pub host_id: u64,
    pub host_name: String,
    pub session_id: u64,
    pub session_name: String,
    pub stage: GroupId,
    pub tab_id: u64,
    pub tab_pos: u32,
    pub tab_title: String,
    pub pane_id: Option<u64>,
    pub detail: String,
    pub is_plan: bool,
    pub is_bot: bool,
}

#[derive(Clone, Debug)]
pub enum DragKind {
    Session { skey: String },
    Tab { session_id: u64, tab_id: u64, from_pos: u32 },
}

#[derive(Clone, Debug)]
pub enum DropTarget {
    GroupHeader(GroupId),
    SessionSlot { group: GroupId, skey: String, after: bool, target_pos: usize },
    TabSlot { session_id: u64, tab_id: u64, after: bool, target_pos: u32 },
}

#[derive(Clone, Debug)]
pub struct ActiveDrag {
    pub kind: DragKind,
    pub target: Option<DropTarget>,
}

pub type OutboundFn = Box<dyn Fn(AppToBridge) + Send + Sync>;
pub type DockRefreshFn = Box<dyn Fn(bool, Side, DockMode, u32, StageInsets) + Send + Sync>;
pub type FocusTernFn = Box<dyn Fn(bool) + Send + Sync>;
pub type ScreenOriginFn = Box<dyn Fn() -> Option<(i32, i32, f32)> + Send + Sync>;
pub type DockUiSyncFn = Box<dyn Fn() + Send + Sync>;
pub type SnapshotDiagFn = Box<dyn Fn(usize) + Send + Sync>;
pub type SetResizingFn = Box<dyn Fn(bool) + Send + Sync>;

pub struct AppState {
    pub persisted: PersistedState,
    pub snapshot: TernSnapshot,
    pub insets: StageInsets,
    pub window_key: String,
    pub data_dir: Option<PathBuf>,
    pub state_path: Option<PathBuf>,
    pub search_open: bool,
    pub search_edit: TextEdit,
    pub filter_drawer: Option<FilterDrawer>,
    pub move_picker_open: bool,
    pub active_drag: Option<ActiveDrag>,
    pub resizing_width: Option<u32>,
    pub resize_anchor: Option<(i32, u32)>,
    pub overview_open: bool,
    pub pending_open_overview: bool,
    pub demo_mode: bool,
    pub pulse_on: bool,
    pub status_msg: Option<String>,
    pub bots: BotsSnapshot,
    pub overview_tab: OverviewTab,
    pub selected_bot: Option<String>,
    pub bot_detail_tab: BotDetailTab,
    pub bot_create_open: bool,
    pub bot_create_name: TextEdit,
    pub bot_create_purpose: TextEdit,
    pub bot_create_host: String,
    pub bot_create_agent: String,
    pub bot_create_role: BotRole,
    pub bot_create_template: String,
    pub bot_home_files: HashMap<String, (String, String)>,
    pub item_reply_edits: HashMap<String, TextEdit>,
    pub empty_reply_edit: TextEdit,
    pub auto_groups_subtab: AutoGroupsSubTab,
    pub selected_group_id: Option<String>,
    pub new_item_open: bool,
    pub new_item_title: TextEdit,
    pub new_item_done_means: TextEdit,
    pub home_edit_bot_ref: Option<String>,
    pub soul_edit: TextEdit,
    pub memory_edit: TextEdit,
    pub auto_form_mode: Option<AutoFormMode>,
    pub auto_form_bot_ref: String,
    pub auto_form_name: TextEdit,
    pub auto_form_kind: String,
    pub auto_form_spec: TextEdit,
    pub auto_form_prompt: TextEdit,
    pub auto_form_chat_mode: String,
    pub auto_form_error: Option<String>,
    pub auto_cron_picker: CronPickerState,
    pub auto_cron_grid: Option<CronPopupGrid>,
    pub group_create_open: bool,
    pub group_create_name: TextEdit,
    pub group_create_members: TextEdit,
    pub group_msg_edit: TextEdit,
    pub ipc_rx: Option<std::sync::mpsc::Receiver<crate::protocol::BridgeToApp>>,
    pub outbound: Option<OutboundFn>,
    pub dock_refresh: Option<DockRefreshFn>,
    pub focus_tern: Option<FocusTernFn>,
    pub screen_origin: Option<ScreenOriginFn>,
    pub dock_ui_sync: Option<DockUiSyncFn>,
    pub on_snapshot_diag: Option<SnapshotDiagFn>,
    pub set_resizing: Option<SetResizingFn>,
    pub dock_ctrl: Option<crate::win32_dock::DockController>,
    pub quit_requested: bool,
    last_sent_dock: Option<(bool, Side, u32, bool)>,
    last_sent_chrome_fp: String,
    closing_skeys: HashMap<String, std::time::Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterDrawer {
    Stages,
    Badges,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            persisted: PersistedState::default(),
            snapshot: TernSnapshot::default(),
            insets: StageInsets {
                top: 40.0,
                bottom: 34.0,
                gap: 4.0,
                rail_left: 0.0,
                scale: 1.0,
                viewport_w: 1920.0,
                viewport_h: 1080.0,
            },
            window_key: String::new(),
            data_dir: None,
            state_path: None,
            search_open: false,
            search_edit: TextEdit::new(""),
            filter_drawer: None,
            move_picker_open: false,
            active_drag: None,
            resizing_width: None,
            resize_anchor: None,
            overview_open: false,
            pending_open_overview: false,
            demo_mode: false,
            pulse_on: true,
            status_msg: None,
            bots: BotsSnapshot::default(),
            overview_tab: OverviewTab::default(),
            selected_bot: None,
            bot_detail_tab: BotDetailTab::default(),
            bot_create_open: false,
            bot_create_name: TextEdit::new(""),
            bot_create_purpose: TextEdit::new(""),
            bot_create_host: "local".into(),
            bot_create_agent: "omp".into(),
            bot_create_role: BotRole::WorkerBot,
            bot_create_template: "coder".into(),
            bot_home_files: HashMap::new(),
            item_reply_edits: HashMap::new(),
            empty_reply_edit: TextEdit::new(""),
            auto_groups_subtab: AutoGroupsSubTab::default(),
            selected_group_id: None,
            new_item_open: false,
            new_item_title: TextEdit::new(""),
            new_item_done_means: TextEdit::new(""),
            home_edit_bot_ref: None,
            soul_edit: TextEdit::new(""),
            memory_edit: TextEdit::new(""),
            auto_form_mode: None,
            auto_form_bot_ref: String::new(),
            auto_form_name: TextEdit::new(""),
            auto_form_kind: "cron".into(),
            auto_form_spec: TextEdit::new("*/15 * * * *"),
            auto_form_prompt: TextEdit::new(""),
            auto_form_chat_mode: "home".into(),
            auto_form_error: None,
            auto_cron_picker: CronPickerState::default(),
            auto_cron_grid: None,
            group_create_open: false,
            group_create_name: TextEdit::new(""),
            group_create_members: TextEdit::new(""),
            group_msg_edit: TextEdit::new(""),
            ipc_rx: None,
            outbound: None,
            dock_refresh: None,
            focus_tern: None,
            screen_origin: None,
            dock_ui_sync: None,
            on_snapshot_diag: None,
            set_resizing: None,
            dock_ctrl: None,
            quit_requested: false,
            last_sent_dock: None,
            last_sent_chrome_fp: String::new(),
            closing_skeys: HashMap::new(),
        }
    }
}

impl AppState {
    pub fn effective_width_px(&self) -> u32 {
        let w = self.resizing_width.unwrap_or(self.persisted.width_px);
        PersistedState::clamp_width(w, self.insets.viewport_w)
    }

    pub fn reserve_space(&self) -> bool {
        self.persisted.visible && self.persisted.dock_mode == DockMode::Inside
    }

    pub fn send(&self, cmd: AppToBridge) {
        if let Some(f) = &self.outbound {
            f(cmd);
        }
    }

    pub fn sync_dock_if_needed(&mut self, force: bool) {
        let key = (
            self.persisted.visible,
            self.persisted.side,
            self.effective_width_px(),
            self.reserve_space(),
        );
        if force || self.last_sent_dock != Some(key) {
            self.sync_dock_css_and_window();
        }
    }

    pub fn sync_dock_css_and_window(&mut self) {
        let key = (
            self.persisted.visible,
            self.persisted.side,
            self.effective_width_px(),
            self.reserve_space(),
        );
        if self.last_sent_dock != Some(key) {
            self.last_sent_dock = Some(key);
            self.send(AppToBridge::SetDockCss {
                visible: key.0,
                side: key.1,
                width_px: key.2,
                reserve_space: key.3,
            });
        }
        if let Some(f) = &self.dock_refresh {
            f(
                self.persisted.visible,
                self.persisted.side,
                self.persisted.dock_mode,
                self.effective_width_px(),
                self.insets.clone(),
            );
        }
    }

    pub fn save(&self) {
        let Some(path) = &self.state_path else {
            return;
        };
        let Ok(json) = serde_json::to_string_pretty(&self.persisted) else {
            return;
        };
        let _ = crate::win32_dock::atomic_replace_file(path, json.as_bytes());
    }

    pub fn init_storage(&mut self, data_dir: &Path) {
        self.data_dir = Some(data_dir.to_path_buf());
        let state_path = data_dir.join("sidebar_state.json");
        self.state_path = Some(state_path.clone());
        if let Ok(raw) = std::fs::read_to_string(&state_path)
            && let Ok(parsed) = serde_json::from_str::<PersistedState>(&raw)
        {
            self.persisted = parsed;
            self.persisted.width_px =
                PersistedState::clamp_width(self.persisted.width_px, self.insets.viewport_w);
            return;
        }
        if let Some(migrated) = try_migrate_from_sidebar2_default_path() {
            self.persisted = migrated;
            self.persisted.width_px =
                PersistedState::clamp_width(self.persisted.width_px, self.insets.viewport_w);
            self.save();
        }
    }

    pub fn load_initial_persisted(data_dir: Option<&Path>) -> PersistedState {
        if let Some(dir) = data_dir {
            let state_path = dir.join("sidebar_state.json");
            if let Ok(raw) = std::fs::read_to_string(&state_path)
                && let Ok(parsed) = serde_json::from_str::<PersistedState>(&raw)
            {
                return parsed;
            }
        }
        try_migrate_from_sidebar2_default_path().unwrap_or_default()
    }

    pub fn apply_snapshot(&mut self, snap: TernSnapshot) {
        self.snapshot = snap;
        if let Some(f) = &self.on_snapshot_diag {
            f(self.snapshot.sessions.len());
        }
        let live_skeys: HashSet<String> = self.snapshot.sessions.iter().map(SessionInfo::skey).collect();
        let ttl = std::time::Duration::from_secs(3);
        self.closing_skeys
            .retain(|k, inst| inst.elapsed() < ttl && live_skeys.contains(k));

        let mut changed = false;
        for s in &self.snapshot.sessions {
            if s.name == "Kanban Tổng quan" && s.host_kind == "local" {
                continue;
            }
            let skey = s.skey();
            if self.closing_skeys.contains_key(&skey) {
                continue;
            }
            let host_name = if s.host_name.is_empty() {
                "local".to_string()
            } else {
                s.host_name.clone()
            };
            let host_kind = if s.host_kind.is_empty() {
                "local".to_string()
            } else {
                s.host_kind.clone()
            };
            let live_cwd = best_session_cwd(s);
            let prev_cwd = self
                .persisted
                .saved_sessions
                .get(&skey)
                .and_then(|x| x.last_cwd.clone());
            let entry = SavedSession {
                host_name,
                host_kind,
                name: s.name.clone(),
                last_cwd: live_cwd.or(prev_cwd),
            };
            if self.persisted.saved_sessions.get(&skey) != Some(&entry) {
                self.persisted.saved_sessions.insert(skey, entry);
                changed = true;
            }
        }

        if self.apply_auto_promotion() {
            changed = true;
        }
        if changed {
            self.save();
        }
        if self.bot_create_host == "local"
            && let Some(lh) = self.snapshot.hosts.iter().find(|h| h.kind == "local")
        {
            self.bot_create_host = lh.name.clone();
        }
        self.emit_chrome_summary();
    }

    pub fn apply_bots_snapshot(&mut self, snap: BotsSnapshot) {
        for it in &snap.items {
            if it.status == WorkItemStatus::NeedsYou {
                let k = format!("{}:{}", it.bot_ref, it.id);
                self.item_reply_edits
                    .entry(k)
                    .or_insert_with(|| TextEdit::new(""));
            }
        }
        self.bots = snap;
        let selected_valid = self
            .selected_bot
            .as_ref()
            .is_some_and(|sel| self.bots.bots.iter().any(|b| b.bot_ref() == *sel));
        if !selected_valid {
            self.selected_bot = self.bots.bots.first().map(BotSummary::bot_ref);
        }
        let grp_valid = self
            .selected_group_id
            .as_ref()
            .is_some_and(|gid| self.bots.groups.iter().any(|g| g.id == *gid));
        if !grp_valid {
            self.selected_group_id = self.bots.groups.first().map(|g| g.id.clone());
        }
        if let Some(sel) = self.selected_bot.clone() {
            self.sync_home_editors_for(&sel);
        }
        self.emit_chrome_summary();
    }

    pub fn sync_home_editors_for(&mut self, bot_ref: &str) {
        if self.home_edit_bot_ref.as_deref() == Some(bot_ref) {
            return;
        }
        self.home_edit_bot_ref = Some(bot_ref.to_string());
        if let Some((soul, mem)) = self.bot_home_files.get(bot_ref) {
            self.soul_edit = TextEdit::new(soul);
            self.memory_edit = TextEdit::new(mem);
        } else if self.demo_mode {
            let bot = self.bots.bots.iter().find(|b| b.bot_ref() == bot_ref);
            let name = bot.map(|b| b.name.as_str()).unwrap_or("Bot");
            let purpose = bot.map(|b| b.purpose.as_str()).unwrap_or("");
            self.soul_edit = TextEdit::new(&format!(
                "# {name}\n\n{purpose}\n\n## How I work\n- Điều phối song song trên nhiều host qua Task DAG & Worktrees.\n"
            ));
            self.memory_edit = TextEdit::new(
                "- [2026-12-11] Luôn chạy cargo test trước khi báo xong.\n- [2026-12-11] Host localdev2 hỗ trợ build Linux x86_64 qua SSH.\n",
            );
        }
    }

    pub fn save_home_file(&mut self, bot_ref: &str, file: &str) {
        let content = if file.eq_ignore_ascii_case("SOUL.md") {
            self.soul_edit.text.clone()
        } else {
            self.memory_edit.text.clone()
        };
        if self.demo_mode {
            let entry = self
                .bot_home_files
                .entry(bot_ref.to_string())
                .or_insert_with(|| (self.soul_edit.text.clone(), self.memory_edit.text.clone()));
            if file.eq_ignore_ascii_case("SOUL.md") {
                entry.0 = content;
            } else {
                entry.1 = content;
            }
            return;
        }
        self.send(AppToBridge::BotSaveHomeFile {
            bot_ref: bot_ref.to_string(),
            file: file.to_string(),
            content,
        });
    }

    pub fn submit_add_work_item(&mut self, bot_ref: &str) {
        let title = self.new_item_title.text.trim().to_string();
        if title.is_empty() {
            return;
        }
        let done_means = {
            let s = self.new_item_done_means.text.trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        if self.demo_mode {
            let next_id = self.bots.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
            let bot = self.bots.bots.iter().find(|b| b.bot_ref() == bot_ref);
            let bot_name = bot.map(|b| b.name.clone()).unwrap_or_else(|| bot_ref.into());
            let host_name = bot.map(|b| b.host_name.clone()).unwrap_or_else(|| "local".into());
            self.bots.items.insert(
                0,
                WorkItemSummary {
                    id: next_id,
                    uid: format!("it_demo_{next_id}"),
                    bot_ref: bot_ref.to_string(),
                    bot_name,
                    host_name,
                    title,
                    description: None,
                    done_means,
                    status: WorkItemStatus::Planned,
                    wait_note: None,
                    version: 1,
                    updated_at: 1,
                    pending_ask: None,
                    links: vec![],
                },
            );
        } else {
            self.send(AppToBridge::BotAddItem {
                bot_ref: bot_ref.to_string(),
                title,
                description: None,
                done_means,
            });
        }
        self.new_item_title.clear();
        self.new_item_done_means.clear();
        self.new_item_open = false;
    }

    pub fn update_work_item_status(
        &mut self,
        bot_ref: &str,
        item_id: i64,
        status: &str,
        reason: Option<String>,
        force: bool,
    ) {
        if self.demo_mode {
            if let Some(it) = self
                .bots
                .items
                .iter_mut()
                .find(|i| i.id == item_id && i.bot_ref == bot_ref)
                && let Some(st) = WorkItemStatus::from_str_lossy(status)
            {
                it.status = st;
                it.pending_ask = None;
                it.version += 1;
            }
            self.bots.needs_you_total = self
                .bots
                .items
                .iter()
                .filter(|i| i.status == WorkItemStatus::NeedsYou)
                .count() as u32;
            return;
        }
        self.send(AppToBridge::BotUpdateItemStatus {
            bot_ref: bot_ref.to_string(),
            item_id,
            status: status.to_string(),
            reason,
            force,
        });
    }

    pub fn stop_worker(&mut self, host: &str, dispatch_id: &str) {
        if self.demo_mode {
            for b in &mut self.bots.bots {
                for w in &mut b.workers {
                    if w.dispatch_id == dispatch_id {
                        w.progress_note = Some("interrupted".into());
                    }
                }
            }
            return;
        }
        self.send(AppToBridge::BotWorkerStop {
            host: host.to_string(),
            dispatch_id: dispatch_id.to_string(),
        });
    }

    pub fn release_worker(&mut self, host: &str, dispatch_id: &str) {
        if self.demo_mode {
            for b in &mut self.bots.bots {
                b.workers.retain(|w| w.dispatch_id != dispatch_id);
            }
            return;
        }
        self.send(AppToBridge::BotWorkerRelease {
            host: host.to_string(),
            dispatch_id: dispatch_id.to_string(),
            force: true,
            delete_branch: false,
        });
    }

    pub fn automations_for_bot(&self, bot_ref: &str) -> Vec<&AutomationSummary> {
        self.bots
            .automations
            .iter()
            .filter(|a| a.bot_ref.eq_ignore_ascii_case(bot_ref))
            .collect()
    }

    pub fn open_create_automation(&mut self, scope_bot_ref: Option<&str>) {
        let resolved_bot_ref = scope_bot_ref
            .map(ToString::to_string)
            .or_else(|| self.selected_bot.clone())
            .or_else(|| self.bots.bots.first().map(BotSummary::bot_ref))
            .unwrap_or_else(|| "local/orch".into());
        self.auto_form_mode = Some(AutoFormMode::Create);
        self.auto_form_bot_ref = resolved_bot_ref;
        self.auto_form_name = TextEdit::new("");
        self.auto_form_kind = "cron".into();
        let default_spec = default_spec_for_kind("cron");
        self.auto_form_spec = TextEdit::new(default_spec);
        self.auto_cron_picker = CronPickerState::from_cron_expr(default_spec);
        self.auto_cron_grid = None;
        self.auto_form_prompt = TextEdit::new("");
        self.auto_form_chat_mode = "home".into();
        self.auto_form_error = None;
    }

    pub fn open_edit_automation(&mut self, a: &AutomationSummary) {
        self.auto_form_mode = Some(AutoFormMode::Edit {
            automation_id: a.id.clone(),
            bot_ref: a.bot_ref.clone(),
        });
        self.auto_form_bot_ref = a.bot_ref.clone();
        self.auto_form_name = TextEdit::new(&a.name);
        self.auto_form_kind = a.trigger_kind.clone();
        let spec_input = extract_trigger_spec_input(&a.trigger_kind, &a.trigger_spec);
        self.auto_form_spec = TextEdit::new(&spec_input);
        self.auto_cron_picker = if is_cron_trigger_kind(&a.trigger_kind) {
            CronPickerState::from_cron_expr(&spec_input)
        } else {
            CronPickerState::default()
        };
        self.auto_cron_grid = None;
        self.auto_form_prompt = TextEdit::new(&a.prompt);
        self.auto_form_chat_mode = if a.target_chat_mode == "new" {
            "new".into()
        } else {
            "home".into()
        };
        self.auto_form_error = None;
    }

    pub fn close_automation_editor(&mut self) {
        self.auto_form_mode = None;
        self.auto_form_error = None;
        self.auto_cron_grid = None;
    }

    pub fn set_auto_form_kind(&mut self, new_kind: &str) {
        let cur_spec = self.auto_form_spec.text.trim();
        let prev_default = default_spec_for_kind(&self.auto_form_kind);
        let switching_cron_group =
            is_cron_trigger_kind(new_kind) != is_cron_trigger_kind(&self.auto_form_kind);
        if cur_spec.is_empty() || cur_spec == prev_default || switching_cron_group {
            self.auto_form_spec = TextEdit::new(default_spec_for_kind(new_kind));
        }
        self.auto_form_kind = new_kind.to_string();
        if is_cron_trigger_kind(new_kind) {
            self.auto_cron_picker = CronPickerState::from_cron_expr(&self.auto_form_spec.text);
        }
        self.auto_cron_grid = None;
        self.auto_form_error = None;
    }

    fn sync_spec_from_cron_picker(&mut self) {
        if let Some(expr) = self.auto_cron_picker.to_cron_expr() {
            self.auto_form_spec = TextEdit::new(&expr);
            self.auto_form_error = None;
        }
    }

    pub fn set_cron_mode(&mut self, mode: CronMode) {
        self.auto_cron_picker.mode = mode;
        self.auto_cron_grid = None;
        if mode != CronMode::Custom {
            self.sync_spec_from_cron_picker();
        }
    }

    pub fn set_cron_every_minutes(&mut self, n: u8) {
        self.auto_cron_picker.mode = CronMode::EveryMinutes;
        self.auto_cron_picker.every_minutes = n.clamp(1, 59);
        self.sync_spec_from_cron_picker();
    }

    pub fn step_cron_every_minutes(&mut self, delta: i8) {
        let cur = self.auto_cron_picker.every_minutes.clamp(1, 59) as i16;
        let next = (cur + delta as i16).clamp(1, 59) as u8;
        self.set_cron_every_minutes(next);
    }

    pub fn set_cron_every_hours(&mut self, n: u8) {
        self.auto_cron_picker.mode = CronMode::Hourly;
        self.auto_cron_picker.every_hours = n.clamp(1, 23);
        self.sync_spec_from_cron_picker();
    }

    pub fn step_cron_every_hours(&mut self, delta: i8) {
        let cur = self.auto_cron_picker.every_hours.clamp(1, 23) as i16;
        let next = (cur + delta as i16).clamp(1, 23) as u8;
        self.set_cron_every_hours(next);
    }

    pub fn set_cron_hour(&mut self, h: u8) {
        self.auto_cron_picker.hour = h % 24;
        self.auto_cron_grid = None;
        self.sync_spec_from_cron_picker();
    }

    pub fn step_cron_hour(&mut self, delta: i8) {
        let next = (self.auto_cron_picker.hour as i16 + delta as i16).rem_euclid(24) as u8;
        self.auto_cron_picker.hour = next;
        self.sync_spec_from_cron_picker();
    }

    pub fn set_cron_minute(&mut self, m: u8) {
        self.auto_cron_picker.minute = m % 60;
        self.auto_cron_grid = None;
        self.sync_spec_from_cron_picker();
    }

    pub fn step_cron_minute(&mut self, delta: i8) {
        let next = (self.auto_cron_picker.minute as i16 + delta as i16).rem_euclid(60) as u8;
        self.auto_cron_picker.minute = next;
        self.sync_spec_from_cron_picker();
    }

    pub fn apply_cron_time_preset(&mut self, hour: u8, minute: u8) {
        self.auto_cron_picker.hour = hour % 24;
        self.auto_cron_picker.minute = minute % 60;
        self.auto_cron_grid = None;
        self.sync_spec_from_cron_picker();
    }

    pub fn toggle_cron_weekday(&mut self, dow_idx: usize) {
        if dow_idx >= 7 {
            return;
        }
        let selected_count = self.auto_cron_picker.weekdays.iter().filter(|&&b| b).count();
        if self.auto_cron_picker.weekdays[dow_idx] && selected_count <= 1 {
            return;
        }
        self.auto_cron_picker.weekdays[dow_idx] = !self.auto_cron_picker.weekdays[dow_idx];
        self.sync_spec_from_cron_picker();
    }

    pub fn set_cron_weekdays(&mut self, mask: [bool; 7]) {
        if !mask.iter().any(|&b| b) {
            return;
        }
        self.auto_cron_picker.weekdays = mask;
        self.sync_spec_from_cron_picker();
    }

    pub fn set_cron_day_of_month(&mut self, d: u8) {
        self.auto_cron_picker.day_of_month = d.clamp(1, 31);
        self.auto_cron_grid = None;
        self.sync_spec_from_cron_picker();
    }

    pub fn step_cron_day_of_month(&mut self, delta: i8) {
        let cur = self.auto_cron_picker.day_of_month.clamp(1, 31) as i16 - 1;
        let next = (cur + delta as i16).rem_euclid(31) as u8 + 1;
        self.auto_cron_picker.day_of_month = next;
        self.sync_spec_from_cron_picker();
    }

    pub fn toggle_cron_grid(&mut self, grid: CronPopupGrid) {
        self.auto_cron_grid = if self.auto_cron_grid == Some(grid) {
            None
        } else {
            Some(grid)
        };
    }

    pub fn submit_automation_form(&mut self) -> bool {
        let Some(mode) = self.auto_form_mode.clone() else {
            return false;
        };
        let name = self.auto_form_name.text.trim().to_string();
        let kind = self.auto_form_kind.clone();
        let spec_txt = self.auto_form_spec.text.trim().to_string();
        let prompt = self.auto_form_prompt.text.trim().to_string();
        let chat_mode = if self.auto_form_chat_mode == "new" {
            "new".to_string()
        } else {
            "home".to_string()
        };

        if let Err(err) = validate_automation_form(&name, &kind, &spec_txt) {
            self.auto_form_error = Some(err);
            return false;
        }

        let trigger_spec = build_trigger_spec(&kind, &spec_txt);
        match mode {
            AutoFormMode::Create => {
                let bot_ref = if !self.auto_form_bot_ref.trim().is_empty() {
                    self.auto_form_bot_ref.trim().to_string()
                } else {
                    self.selected_bot
                        .clone()
                        .or_else(|| self.bots.bots.first().map(BotSummary::bot_ref))
                        .unwrap_or_else(|| "local/orch".into())
                };
                if self.demo_mode {
                    let matched_bot = self
                        .bots
                        .bots
                        .iter()
                        .find(|b| b.bot_ref().eq_ignore_ascii_case(&bot_ref));
                    let bot_id = matched_bot
                        .map(|b| b.id.clone())
                        .unwrap_or_else(|| "bot_demo".into());
                    let bot_name = matched_bot
                        .map(|b| b.name.clone())
                        .unwrap_or_else(|| {
                            bot_ref
                                .split_once('/')
                                .map(|(_, s)| s.to_string())
                                .unwrap_or_else(|| bot_ref.clone())
                        });
                    let aid = format!("auto_demo_{}", self.bots.automations.len() + 1);
                    self.bots.automations.insert(
                        0,
                        AutomationSummary {
                            id: aid,
                            bot_id,
                            bot_ref,
                            bot_name,
                            name,
                            enabled: true,
                            trigger_kind: kind,
                            trigger_spec,
                            target_chat_mode: chat_mode,
                            prompt,
                            linked_item_id: None,
                            next_run_at: Some(1),
                            expires_at: None,
                            last_run_at: None,
                            last_status: None,
                            last_summary: None,
                        },
                    );
                } else {
                    self.send(AppToBridge::BotAutoCreate {
                        bot_ref,
                        name,
                        trigger_kind: kind,
                        trigger_spec,
                        prompt,
                        target_chat_mode: Some(chat_mode),
                    });
                }
            }
            AutoFormMode::Edit {
                automation_id,
                bot_ref,
            } => {
                if self.demo_mode {
                    if let Some(item) = self
                        .bots
                        .automations
                        .iter_mut()
                        .find(|a| a.id == automation_id)
                    {
                        item.name = name;
                        item.trigger_kind = kind;
                        item.trigger_spec = trigger_spec;
                        item.prompt = prompt;
                        item.target_chat_mode = chat_mode;
                    }
                } else {
                    self.send(AppToBridge::BotAutoUpdate {
                        bot_ref,
                        automation_id,
                        name,
                        trigger_kind: kind,
                        trigger_spec,
                        prompt,
                        target_chat_mode: Some(chat_mode),
                        enabled: None,
                    });
                }
            }
        }

        self.auto_form_name.clear();
        self.auto_form_prompt.clear();
        self.close_automation_editor();
        true
    }

    pub fn submit_create_group(&mut self) {
        let name = self.group_create_name.text.trim().to_string();
        if name.is_empty() {
            return;
        }
        let raw_members = self.group_create_members.text.trim().to_string();
        let member_specs: Vec<String> = if raw_members.is_empty() {
            self.bots.bots.iter().take(3).map(BotSummary::bot_ref).collect()
        } else {
            raw_members
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        if self.demo_mode {
            let gid = format!("grp_demo_{}", self.bots.groups.len() + 1);
            let members = member_specs
                .iter()
                .map(|sp| {
                    let (h, sl) = sp.split_once('/').unwrap_or(("local", sp.as_str()));
                    BotGroupMemberSummary {
                        group_id: gid.clone(),
                        host_name: h.into(),
                        bot_slug: sl.into(),
                        bot_name: sl.into(),
                        is_remote: h != "TT-PC-2" && h != "local",
                        joined_after_seq: 0,
                    }
                })
                .collect();
            self.bots.groups.insert(
                0,
                BotGroupSummary {
                    id: gid.clone(),
                    name,
                    host_name: "TT-PC-2".into(),
                    created_at: 1,
                    members,
                    messages: vec![],
                },
            );
            self.selected_group_id = Some(gid);
        } else {
            self.send(AppToBridge::BotGroupCreate {
                name,
                members: member_specs,
            });
        }
        self.group_create_name.clear();
        self.group_create_members.clear();
        self.group_create_open = false;
    }

    pub fn submit_group_message(&mut self, group_id: &str) {
        let txt = self.group_msg_edit.text.trim().to_string();
        if txt.is_empty() {
            return;
        }
        if self.demo_mode {
            if let Some(g) = self.bots.groups.iter_mut().find(|g| g.id == group_id) {
                let seq = g.messages.last().map(|m| m.seq + 1).unwrap_or(1);
                g.messages.push(BotGroupMessageSummary {
                    id: format!("gmsg_{seq}"),
                    group_id: group_id.to_string(),
                    seq,
                    author_kind: "owner".into(),
                    author_ref: "owner".into(),
                    text: txt,
                    mentions: vec![],
                    handoff_depth: 0,
                    created_at: 1,
                });
            }
            self.group_msg_edit.clear();
            return;
        }
        self.send(AppToBridge::BotGroupPost {
            group_id: group_id.to_string(),
            from: "owner".into(),
            text: txt,
        });
        self.group_msg_edit.clear();
    }

    pub fn submit_create_bot(&mut self) {
        let name = self.bot_create_name.text.trim().to_string();
        if name.is_empty() {
            return;
        }
        let purpose = self.bot_create_purpose.text.trim().to_string();
        let host = if self.bot_create_host.trim().is_empty() {
            "local".to_string()
        } else {
            self.bot_create_host.trim().to_string()
        };
        let input = CreateBotInput {
            host: host.clone(),
            name: name.clone(),
            slug: None,
            purpose: purpose.clone(),
            template: Some(self.bot_create_template.clone()),
            agent: Some(self.bot_create_agent.clone()),
            model: None,
            effort: None,
            role: Some(self.bot_create_role),
            default_cwd: None,
        };
        if self.demo_mode {
            let slug = slugify(&name);
            let bot = BotSummary {
                id: format!("bot_demo_{slug}"),
                slug: slug.clone(),
                name,
                host_name: host.clone(),
                agent: self.bot_create_agent.clone(),
                model: None,
                effort: None,
                role: self.bot_create_role,
                purpose: if purpose.is_empty() {
                    "Bot mới vừa khởi tạo trong demo.".into()
                } else {
                    purpose
                },
                paused: false,
                status: BotRunStatus::Idle,
                avatar_color: "#58a6ff".into(),
                home_chat_id: Some(format!("chat_demo_{slug}")),
                chats: vec![BotChatSummary {
                    id: format!("chat_demo_{slug}"),
                    bot_id: format!("bot_demo_{slug}"),
                    kind: "home".into(),
                    title: "Home Chat".into(),
                    tern_session_name: Some(format!("bot:{slug}")),
                    tern_pane_id: None,
                    agent: self.bot_create_agent.clone(),
                    status: "open".into(),
                    last_ask: None,
                    last_answer: None,
                    updated_at: 0,
                }],
                workers: vec![],
                needs_you_count: 0,
                open_items_count: 0,
                updated_at: 0,
            };
            self.selected_bot = Some(bot.bot_ref());
            self.bots.bots.push(bot);
        } else {
            self.send(AppToBridge::BotCreate(input));
        }
        self.bot_create_name.clear();
        self.bot_create_purpose.clear();
        self.bot_create_open = false;
    }

    pub fn answer_bot_item(&mut self, bot_ref: &str, item_id: i64, comment_id: Option<String>, text: String) {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if self.demo_mode {
            if let Some(it) = self
                .bots
                .items
                .iter_mut()
                .find(|i| i.id == item_id && i.bot_ref == bot_ref)
            {
                it.status = WorkItemStatus::InProgress;
                it.pending_ask = None;
                it.version += 1;
            }
            self.bots.needs_you_total = self
                .bots
                .items
                .iter()
                .filter(|i| i.status == WorkItemStatus::NeedsYou)
                .count() as u32;
            for b in &mut self.bots.bots {
                if b.bot_ref() == bot_ref {
                    b.needs_you_count = self
                        .bots
                        .items
                        .iter()
                        .filter(|i| i.bot_ref == bot_ref && i.status == WorkItemStatus::NeedsYou)
                        .count() as u32;
                    if b.needs_you_count == 0 && b.status == BotRunStatus::NeedsYou {
                        b.status = BotRunStatus::Working;
                    }
                }
            }
            let k = format!("{bot_ref}:{item_id}");
            if let Some(ed) = self.item_reply_edits.get_mut(&k) {
                ed.clear();
            }
            return;
        }
        self.send(AppToBridge::BotAnswerItem {
            bot_ref: bot_ref.to_string(),
            item_id,
            comment_id,
            answer_text: trimmed,
        });
    }

    pub fn toggle_bot_pause(&mut self, bot_ref: &str, paused: bool) {
        if self.demo_mode {
            if let Some(b) = self.bots.bots.iter_mut().find(|b| b.bot_ref() == bot_ref) {
                b.paused = paused;
                b.status = if paused {
                    BotRunStatus::Paused
                } else {
                    BotRunStatus::Idle
                };
            }
            return;
        }
        self.send(AppToBridge::BotTogglePause {
            bot_ref: bot_ref.to_string(),
            paused,
        });
    }

    pub fn delete_bot(&mut self, bot_ref: &str) {
        if self.demo_mode {
            self.bots.bots.retain(|b| b.bot_ref() != bot_ref);
            self.bots.items.retain(|i| i.bot_ref != bot_ref);
            if self.selected_bot.as_deref() == Some(bot_ref) {
                self.selected_bot = self.bots.bots.first().map(BotSummary::bot_ref);
            }
            return;
        }
        self.send(AppToBridge::BotDelete {
            bot_ref: bot_ref.to_string(),
            delete_folder: false,
        });
    }

    pub fn clear_closing(&mut self, skey: &str) {
        self.closing_skeys.remove(skey);
    }

    pub fn saved_cwd(&self, skey: &str) -> Option<String> {
        self.persisted
            .saved_sessions
            .get(skey)
            .and_then(|x| x.last_cwd.clone())
    }

    pub fn all_sessions(&self) -> Vec<SessionInfo> {
        let mut out = self.snapshot.sessions.clone();
        let live_skeys: HashSet<String> = out.iter().map(SessionInfo::skey).collect();
        for (skey, saved) in &self.persisted.saved_sessions {
            if live_skeys.contains(skey) {
                continue;
            }
            let host = self
                .snapshot
                .hosts
                .iter()
                .find(|h| h.name == saved.host_name)
                .or_else(|| {
                    if saved.host_name == "local" {
                        self.snapshot.hosts.iter().find(|h| h.kind == "local")
                    } else {
                        None
                    }
                });
            let (host_id, host_state, host_kind) = match host {
                Some(h) => (h.id, h.state.clone(), h.kind.clone()),
                None => (0, "disconnected".to_string(), saved.host_kind.clone()),
            };
            out.push(SessionInfo {
                id: 0,
                name: saved.name.clone(),
                host_id,
                host_name: saved.host_name.clone(),
                host_kind,
                host_state,
                current: false,
                locked: false,
                busy: false,
                status: ItemStatus::None,
                tabs: Vec::new(),
                dormant: true,
            });
        }
        out
    }

    pub fn remove_saved_session(&mut self, skey: &str) {
        self.closing_skeys
            .insert(skey.to_string(), std::time::Instant::now());
        self.persisted.saved_sessions.remove(skey);
        self.persisted.groups.remove(skey);
        self.persisted.manual_groups.remove(skey);
        self.persisted.session_order.remove(skey);
        self.persisted.fold_sessions.remove(skey);
        self.persisted.session_bot_override.remove(skey);
        self.save();
        self.emit_chrome_summary();
    }

    pub fn rename_saved_session(&mut self, old_skey: &str, new_skey: &str, new_name: &str) {
        self.closing_skeys.remove(new_skey);
        if old_skey == new_skey {
            if let Some(ent) = self.persisted.saved_sessions.get_mut(new_skey)
                && ent.name != new_name
            {
                ent.name = new_name.to_string();
                self.save();
                self.emit_chrome_summary();
            }
            return;
        }
        if let Some(mut ent) = self.persisted.saved_sessions.remove(old_skey) {
            ent.name = new_name.to_string();
            self.persisted.saved_sessions.insert(new_skey.to_string(), ent);
        } else {
            let host_prefix = new_skey.split("::").next().unwrap_or("local").to_string();
            let host_kind = self
                .snapshot
                .hosts
                .iter()
                .find(|h| h.name == host_prefix)
                .map(|h| h.kind.clone())
                .unwrap_or_else(|| "local".to_string());
            self.persisted.saved_sessions.insert(
                new_skey.to_string(),
                SavedSession {
                    host_name: host_prefix,
                    host_kind,
                    name: new_name.to_string(),
                    last_cwd: None,
                },
            );
        }
        if let Some(v) = self.persisted.groups.remove(old_skey) {
            self.persisted.groups.insert(new_skey.to_string(), v);
        }
        if let Some(v) = self.persisted.manual_groups.remove(old_skey) {
            self.persisted.manual_groups.insert(new_skey.to_string(), v);
        }
        if let Some(v) = self.persisted.session_order.remove(old_skey) {
            self.persisted.session_order.insert(new_skey.to_string(), v);
        }
        if let Some(v) = self.persisted.fold_sessions.remove(old_skey) {
            self.persisted.fold_sessions.insert(new_skey.to_string(), v);
        }
        if let Some(v) = self.persisted.session_bot_override.remove(old_skey) {
            self.persisted.session_bot_override.insert(new_skey.to_string(), v);
        }
        self.save();
        self.emit_chrome_summary();
    }

    pub fn apply_auto_promotion(&mut self) -> bool {
        let mut changed = false;
        for s in self.all_sessions() {
            let skey = s.skey();
            let manual = self.persisted.manual_groups.get(&skey).copied().unwrap_or(false);
            let cur = self.persisted.groups.get(&skey).copied();
            if cur.is_none() {
                self.persisted.groups.insert(skey.clone(), GroupId::Todo);
                changed = true;
            }
            if !s.dormant && !manual {
                let effective = cur.unwrap_or(GroupId::Todo);
                if effective == GroupId::Todo && (s.busy || s.status == ItemStatus::Working) {
                    self.persisted.groups.insert(skey, GroupId::Doing);
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn is_bot_session(&self, s: &SessionInfo) -> bool {
        let idx = BotSessionIndex::from_snapshot(&self.bots);
        self.is_bot_session_with_index(s, &idx)
    }

    fn is_auto_bot_session_with_index(&self, s: &SessionInfo, idx: &BotSessionIndex) -> bool {
        if name_has_bot_prefix(&s.name) || idx.matches_session(s) {
            return true;
        }
        if self
            .saved_cwd(&s.skey())
            .as_deref()
            .is_some_and(cwd_is_bot_dir)
        {
            return true;
        }
        s.tabs.iter().any(|t| {
            t.cwd.as_deref().is_some_and(cwd_is_bot_dir)
                || t.panes
                    .iter()
                    .any(|p| p.cwd.as_deref().is_some_and(cwd_is_bot_dir))
        })
    }

    fn is_bot_session_with_index(&self, s: &SessionInfo, idx: &BotSessionIndex) -> bool {
        if let Some(manual) = self.persisted.session_bot_override.get(&s.skey()).copied() {
            return manual;
        }
        self.is_auto_bot_session_with_index(s, idx)
    }

    pub fn set_bot_session_mode(&mut self, mode: BotSessionMode) {
        self.persisted.bot_session_mode = mode;
        self.save();
    }

    pub fn toggle_group_bots_expanded(&mut self, g: GroupId) {
        let expanded = self.persisted.is_group_bots_expanded(g);
        if expanded {
            self.persisted.expand_group_bots.remove(&g);
        } else {
            self.persisted.expand_group_bots.insert(g, true);
        }
        self.save();
    }

    pub fn set_session_bot_override(&mut self, skey: &str, is_bot: bool) {
        let idx = BotSessionIndex::from_snapshot(&self.bots);
        let all = self.all_sessions();
        let auto = all
            .iter()
            .find(|s| s.skey() == skey)
            .is_some_and(|s| self.is_auto_bot_session_with_index(s, &idx));
        if is_bot == auto {
            self.persisted.session_bot_override.remove(skey);
        } else {
            self.persisted
                .session_bot_override
                .insert(skey.to_string(), is_bot);
        }
        self.save();
    }

    fn accumulate_session_counts(&self, s: &SessionInfo, gc: &mut GroupCounts) {
        for t in &s.tabs {
            if self
                .persisted
                .marked_tabs
                .get(&t.id.to_string())
                .copied()
                .unwrap_or(false)
            {
                gc.marked += 1;
            }
            for p in &t.panes {
                if p.is_agent {
                    gc.total += 1;
                    match p.status {
                        ItemStatus::Working => gc.running += 1,
                        ItemStatus::Waiting => {
                            gc.waiting += 1;
                            gc.idle += 1;
                        }
                        ItemStatus::Unread => {
                            gc.unread += 1;
                            gc.idle += 1;
                        }
                        ItemStatus::Read | ItemStatus::None => gc.idle += 1,
                    }
                }
            }
        }
    }

    fn sort_and_number_group_sessions(&self, list: &mut [OrderedSession]) {
        list.sort_by(|a, b| {
            let oa = self
                .persisted
                .session_order
                .get(&a.skey)
                .copied()
                .unwrap_or(f64::MAX);
            let ob = self
                .persisted
                .session_order
                .get(&b.skey)
                .copied()
                .unwrap_or(f64::MAX);
            oa.total_cmp(&ob)
                .then_with(|| {
                    let la = a.info.host_kind == "local";
                    let lb = b.info.host_kind == "local";
                    lb.cmp(&la)
                })
                .then_with(|| a.info.host_name.cmp(&b.info.host_name))
                .then_with(|| a.info.dormant.cmp(&b.info.dormant))
                .then_with(|| a.info.id.cmp(&b.info.id))
                .then_with(|| a.info.name.cmp(&b.info.name))
        });
        for (idx, item) in list.iter_mut().enumerate() {
            item.pos = idx + 1;
        }
    }

    pub fn grouped_sessions(
        &self,
        query: &str,
    ) -> (HashMap<GroupId, Vec<OrderedSession>>, HashMap<GroupId, GroupCounts>) {
        let q = query.trim().to_lowercase();
        let idx = BotSessionIndex::from_snapshot(&self.bots);
        let mut by_group: HashMap<GroupId, Vec<OrderedSession>> = HashMap::new();
        let mut counts: HashMap<GroupId, GroupCounts> = HashMap::new();
        for g in GroupId::ALL {
            by_group.insert(g, Vec::new());
            counts.insert(g, GroupCounts::default());
        }

        for s in &self.all_sessions() {
            let skey = s.skey();
            let group = self
                .persisted
                .groups
                .get(&skey)
                .copied()
                .unwrap_or(GroupId::Todo);
            if let Some(gc) = counts.get_mut(&group) {
                self.accumulate_session_counts(s, gc);
            }

            if !q.is_empty() && !session_matches_query(s, &q) {
                continue;
            }

            let pane_count = s.tabs.iter().map(|t| t.panes.len()).sum();
            let is_bot = self.is_bot_session_with_index(s, &idx);
            by_group.get_mut(&group).unwrap().push(OrderedSession {
                info: s.clone(),
                skey,
                group,
                pos: 0,
                pane_count,
                is_bot,
            });
        }

        for g in GroupId::ALL {
            let list = by_group.get_mut(&g).unwrap();
            self.sort_and_number_group_sessions(list);
        }

        (by_group, counts)
    }

    pub fn partitioned_groups(&self, query: &str) -> HashMap<GroupId, GroupPartition> {
        let q = query.trim().to_lowercase();
        let mode = self.persisted.bot_session_mode;
        let idx = BotSessionIndex::from_snapshot(&self.bots);
        let mut raw_by_group: HashMap<GroupId, Vec<OrderedSession>> = HashMap::new();
        let mut parts: HashMap<GroupId, GroupPartition> = HashMap::new();
        for g in GroupId::ALL {
            raw_by_group.insert(g, Vec::new());
            parts.insert(g, GroupPartition::default());
        }

        for s in &self.all_sessions() {
            let skey = s.skey();
            let group = self
                .persisted
                .groups
                .get(&skey)
                .copied()
                .unwrap_or(GroupId::Todo);
            let is_bot = self.is_bot_session_with_index(s, &idx);
            if let Some(part) = parts.get_mut(&group) {
                match mode {
                    BotSessionMode::Mixed => self.accumulate_session_counts(s, &mut part.regular_counts),
                    BotSessionMode::Grouped => {
                        if is_bot {
                            self.accumulate_session_counts(s, &mut part.bot_counts);
                        } else {
                            self.accumulate_session_counts(s, &mut part.regular_counts);
                        }
                    }
                    BotSessionMode::Hidden => {
                        if !is_bot {
                            self.accumulate_session_counts(s, &mut part.regular_counts);
                        }
                    }
                }
            }

            let pane_count = s.tabs.iter().map(|t| t.panes.len()).sum();
            raw_by_group.get_mut(&group).unwrap().push(OrderedSession {
                info: s.clone(),
                skey,
                group,
                pos: 0,
                pane_count,
                is_bot,
            });
        }

        for g in GroupId::ALL {
            let list = raw_by_group.get_mut(&g).unwrap();
            self.sort_and_number_group_sessions(list);
            let part = parts.get_mut(&g).unwrap();
            for item in list.drain(..) {
                if !q.is_empty() && !session_matches_query(&item.info, &q) {
                    continue;
                }
                match mode {
                    BotSessionMode::Mixed => part.regular.push(item),
                    BotSessionMode::Grouped => {
                        if item.is_bot {
                            part.bots.push(item);
                        } else {
                            part.regular.push(item);
                        }
                    }
                    BotSessionMode::Hidden => {
                        if !item.is_bot {
                            part.regular.push(item);
                        }
                    }
                }
            }
        }

        parts
    }

    pub fn session_kind_counts(&self) -> (usize, usize) {
        let idx = BotSessionIndex::from_snapshot(&self.bots);
        let mut regular = 0usize;
        let mut bots = 0usize;
        for s in &self.all_sessions() {
            if self.is_bot_session_with_index(s, &idx) {
                bots += 1;
            } else {
                regular += 1;
            }
        }
        (regular, bots)
    }

    pub fn is_group_hidden(&self, g: GroupId, count: usize) -> bool {
        if !self.persisted.is_stage_visible(g) {
            return true;
        }
        self.persisted.hide_empty && count == 0
    }

    pub fn move_session_to(
        &mut self,
        skey: &str,
        target_group: GroupId,
        target_pos: Option<usize>,
    ) {
        let old_group = self.persisted.groups.get(skey).copied();
        let (by_group, _) = self.grouped_sessions("");
        let mut target_keys: Vec<String> = by_group
            .get(&target_group)
            .into_iter()
            .flatten()
            .filter(|s| s.skey != skey)
            .map(|s| s.skey.clone())
            .collect();

        let ins = target_pos
            .map(|p| p.saturating_sub(1).min(target_keys.len()))
            .unwrap_or(target_keys.len());
        target_keys.insert(ins, skey.to_string());

        self.persisted.groups.insert(skey.to_string(), target_group);
        self.persisted.manual_groups.insert(skey.to_string(), true);
        for (idx, key) in target_keys.iter().enumerate() {
            self.persisted.session_order.insert(key.clone(), (idx + 1) as f64);
        }

        if let Some(og) = old_group
            && og != target_group
            && let Some(old_list) = by_group.get(&og)
        {
            let mut n = 0usize;
            for s in old_list {
                if s.skey != skey {
                    n += 1;
                    self.persisted.session_order.insert(s.skey.clone(), n as f64);
                }
            }
        }

        self.save();
        self.emit_chrome_summary();
    }

    pub fn step_session(&mut self, skey: &str, delta: isize) {
        let group = self.persisted.groups.get(skey).copied().unwrap_or(GroupId::Todo);
        let (by_group, _) = self.grouped_sessions("");
        let Some(list) = by_group.get(&group) else {
            return;
        };
        if self.persisted.bot_session_mode == BotSessionMode::Mixed {
            let Some(cur_idx) = list.iter().position(|s| s.skey == skey) else {
                return;
            };
            let new_idx =
                (cur_idx as isize + delta).clamp(0, list.len().saturating_sub(1) as isize) as usize;
            if new_idx == cur_idx {
                return;
            }
            self.move_session_to(skey, group, Some(new_idx + 1));
            return;
        }
        let Some(cur_item) = list.iter().find(|s| s.skey == skey) else {
            return;
        };
        let target_is_bot = cur_item.is_bot;
        let same_kind: Vec<&OrderedSession> =
            list.iter().filter(|s| s.is_bot == target_is_bot).collect();
        let Some(cur_idx) = same_kind.iter().position(|s| s.skey == skey) else {
            return;
        };
        let new_idx = (cur_idx as isize + delta)
            .clamp(0, same_kind.len().saturating_sub(1) as isize) as usize;
        if new_idx == cur_idx {
            return;
        }
        self.move_session_to(skey, group, Some(same_kind[new_idx].pos));
    }

    pub fn reorder_tab(&mut self, session_id: u64, tab_id: u64, new_pos: u32) {
        let Some(sess) = self.snapshot.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        let Some(cur_idx) = sess.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let target_idx = (new_pos.saturating_sub(1) as usize).min(sess.tabs.len().saturating_sub(1));
        if cur_idx != target_idx {
            let tab = sess.tabs.remove(cur_idx);
            sess.tabs.insert(target_idx, tab);
            for (i, t) in sess.tabs.iter_mut().enumerate() {
                t.pos = (i + 1) as u32;
            }
            self.send(AppToBridge::OrderTab {
                tab_id,
                position: (target_idx + 1) as u32,
            });
        }
    }

    pub fn toggle_tab_mark(&mut self, tab_id: u64) {
        let k = tab_id.to_string();
        let next = !self.persisted.marked_tabs.get(&k).copied().unwrap_or(false);
        if next {
            self.persisted.marked_tabs.insert(k, true);
        } else {
            self.persisted.marked_tabs.remove(&k);
        }
        self.save();
        self.emit_chrome_summary();
    }

    pub fn all_folded(&self) -> bool {
        let parts = self.partitioned_groups("");
        let mut any = false;
        for g in GroupId::ALL {
            if parts[&g].visible_session_count() == 0 {
                continue;
            }
            any = true;
            if !self.persisted.fold_groups.get(&g).copied().unwrap_or(false) {
                return false;
            }
        }
        any
    }

    pub fn toggle_fold_all(&mut self) {
        let fold = !self.all_folded();
        for g in GroupId::ALL {
            if fold {
                self.persisted.fold_groups.insert(g, true);
            } else {
                self.persisted.fold_groups.remove(&g);
            }
        }
        if fold {
            self.persisted.expand_group_bots.clear();
        } else {
            self.persisted.fold_sessions.clear();
            self.persisted.fold_tabs.clear();
        }
        self.save();
    }

    pub fn toggle_show_bots_in_sidebar(&mut self) {
        self.set_show_bots_in_sidebar(!self.persisted.show_bots_in_sidebar);
    }

    pub fn set_show_bots_in_sidebar(&mut self, show: bool) {
        self.persisted.show_bots_in_sidebar = show;
        if !show {
            self.persisted.sidebar_tab = SidebarTab::Sessions;
            self.bot_create_open = false;
        }
        self.save();
    }

    pub fn collect_attention(&self) -> OverviewAttention {
        let idx = BotSessionIndex::from_snapshot(&self.bots);
        let mut waiting = Vec::new();
        let mut unread = Vec::new();
        let mut marked = Vec::new();

        for s in &self.snapshot.sessions {
            let skey = s.skey();
            let stage = self.persisted.groups.get(&skey).copied().unwrap_or(GroupId::Todo);
            let is_bot = self.is_bot_session_with_index(s, &idx);
            let host_name = if s.host_name.is_empty() {
                "local".to_string()
            } else {
                s.host_name.clone()
            };
            for t in &s.tabs {
                if self.persisted.marked_tabs.get(&t.id.to_string()).copied().unwrap_or(false) {
                    marked.push(AttentionItem {
                        host_id: s.host_id,
                        host_name: host_name.clone(),
                        session_id: s.id,
                        session_name: s.name.clone(),
                        stage,
                        tab_id: t.id,
                        tab_pos: t.pos,
                        tab_title: t.title.clone(),
                        pane_id: None,
                        detail: format!("đánh dấu đọc · {}", stage.label()),
                        is_plan: false,
                        is_bot,
                    });
                }
                for p in &t.panes {
                    if !p.is_agent {
                        continue;
                    }
                    match p.status {
                        ItemStatus::Waiting => waiting.push(AttentionItem {
                            host_id: s.host_id,
                            host_name: host_name.clone(),
                            session_id: s.id,
                            session_name: s.name.clone(),
                            stage,
                            tab_id: t.id,
                            tab_pos: t.pos,
                            tab_title: t.title.clone(),
                            pane_id: Some(p.id),
                            detail: if p.plan_pending {
                                "chờ duyệt plan".to_string()
                            } else {
                                "chờ trả lời".to_string()
                            },
                            is_plan: p.plan_pending,
                            is_bot,
                        }),
                        ItemStatus::Unread => unread.push(AttentionItem {
                            host_id: s.host_id,
                            host_name: host_name.clone(),
                            session_id: s.id,
                            session_name: s.name.clone(),
                            stage,
                            tab_id: t.id,
                            tab_pos: t.pos,
                            tab_title: t.title.clone(),
                            pane_id: Some(p.id),
                            detail: "làm xong · chưa xem".to_string(),
                            is_plan: false,
                            is_bot,
                        }),
                        _ => {}
                    }
                }
            }
        }

        OverviewAttention { waiting, unread, marked }
    }

    pub fn has_blinking_status(&self) -> bool {
        if (self.persisted.show_bots_in_sidebar || self.overview_open)
            && (self.bots.needs_you_total > 0 || self.bots.active_workers_total > 0)
        {
            return true;
        }
        self.snapshot.sessions.iter().any(|s| {
            s.tabs.iter().any(|t| {
                self.persisted.marked_tabs.get(&t.id.to_string()).copied().unwrap_or(false)
                    || t.panes.iter().any(|p| {
                        matches!(
                            p.status,
                            ItemStatus::Working | ItemStatus::Waiting | ItemStatus::Unread
                        )
                    })
            })
        })
    }

    pub fn emit_chrome_summary(&mut self) {
        let cur_sess = self
            .snapshot
            .sessions
            .iter()
            .find(|s| s.current || Some(s.id) == self.snapshot.focused_session);
        let cur_group = cur_sess
            .and_then(|s| self.persisted.groups.get(&s.skey()).copied())
            .unwrap_or(GroupId::Todo);

        let mut total_agents = 0u32;
        let mut working_count = 0u32;
        let mut waiting_count = 0u32;
        let mut unread_count = 0u32;
        for s in &self.snapshot.sessions {
            for t in &s.tabs {
                for p in &t.panes {
                    if p.is_agent {
                        total_agents += 1;
                        match p.status {
                            ItemStatus::Working => working_count += 1,
                            ItemStatus::Waiting => waiting_count += 1,
                            ItemStatus::Unread => unread_count += 1,
                            _ => {}
                        }
                    }
                }
            }
        }

        let att = self.collect_attention();
        let mut rows = Vec::new();
        for item in att.waiting.iter().chain(att.unread.iter()).take(24) {
            let tone = if item.detail.contains("plan") || item.detail.contains("chờ") {
                "error"
            } else {
                "ok"
            };
            rows.push(AttentionRow {
                id: format!("p_{}", item.pane_id.unwrap_or(item.tab_id)),
                label: format!("{} · {}", item.host_name, item.session_name),
                text: format!("#{} {} — {}", item.tab_pos, item.tab_title, item.detail),
                tone: tone.to_string(),
                host_id: item.host_id,
                session_id: item.session_id,
                tab_id: Some(item.tab_id),
                pane_id: item.pane_id,
            });
        }

        let fp = format!(
            "{}:{}:{}:{}:{}:{}:{}:{}",
            self.persisted.visible,
            cur_group.id_str(),
            working_count,
            waiting_count,
            unread_count,
            total_agents,
            self.bots.needs_you_total,
            serde_json::to_string(&rows).unwrap_or_default()
        );
        if fp == self.last_sent_chrome_fp {
            return;
        }
        self.last_sent_chrome_fp = fp;
        self.send(AppToBridge::ChromeSummary {
            visible: self.persisted.visible,
            current_stage_label: cur_group.label().to_string(),
            current_stage_tone: cur_group.tone().to_string(),
            working_count,
            waiting_count,
            unread_count,
            total_agents,
            attention_rows: rows,
        });
    }
}

struct BotSessionIndex {
    session_names: HashSet<(String, String)>,
    pane_ids: HashSet<u64>,
}

impl BotSessionIndex {
    fn from_snapshot(bots: &BotsSnapshot) -> Self {
        let mut session_names = HashSet::new();
        let mut pane_ids = HashSet::new();
        let mut record = |host: &str, sess: Option<&str>, pane: Option<u64>| {
            if let Some(pid) = pane {
                pane_ids.insert(pid);
            }
            if let Some(sn) = sess {
                let s_low = sn.trim().to_ascii_lowercase();
                if !s_low.is_empty() {
                    let h_low = host.trim().to_ascii_lowercase();
                    session_names.insert((h_low, s_low));
                }
            }
        };

        for b in &bots.bots {
            for c in &b.chats {
                record(&b.host_name, c.tern_session_name.as_deref(), c.tern_pane_id);
            }
            for w in &b.workers {
                record(&w.host_name, w.tern_session_name.as_deref(), w.tern_pane_id);
            }
        }
        for r in &bots.runs {
            for d in &r.dispatches {
                record(&d.target_host, d.tern_session_name.as_deref(), d.tern_pane_id);
            }
        }

        Self {
            session_names,
            pane_ids,
        }
    }

    fn matches_session(&self, s: &SessionInfo) -> bool {
        if !self.pane_ids.is_empty()
            && s.tabs
                .iter()
                .flat_map(|t| t.panes.iter())
                .any(|p| self.pane_ids.contains(&p.id))
        {
            return true;
        }
        if self.session_names.is_empty() {
            return false;
        }
        let s_name_low = s.name.trim().to_ascii_lowercase();
        let s_host_low = s.host_name.trim().to_ascii_lowercase();
        let is_local = s.host_kind == "local" || s_host_low.is_empty() || s_host_low == "local";
        self.session_names.iter().any(|(h_low, sn_low)| {
            sn_low == &s_name_low && (h_low == &s_host_low || (h_low == "local" && is_local))
        })
    }
}

fn name_has_bot_prefix(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.starts_with("bot:") || lower.starts_with("bot-work:") || lower.starts_with("orch:")
}

fn cwd_is_bot_dir(cwd: &str) -> bool {
    let norm = cwd.trim().replace('\\', "/").to_ascii_lowercase();
    norm.contains("/.tern-bots/")
        || norm.ends_with("/.tern-bots")
        || norm.starts_with(".tern-bots/")
        || norm == ".tern-bots"
}

fn best_session_cwd(s: &SessionInfo) -> Option<String> {
    let non_empty = |opt: &Option<String>| opt.as_ref().filter(|c| !c.trim().is_empty()).cloned();
    if let Some(active_tab) = s.tabs.iter().find(|t| t.active) {
        if let Some(focused_pane) = active_tab.panes.iter().find(|p| p.focused)
            && let Some(c) = non_empty(&focused_pane.cwd)
        {
            return Some(c);
        }
        if let Some(c) = non_empty(&active_tab.cwd) {
            return Some(c);
        }
        for p in &active_tab.panes {
            if let Some(c) = non_empty(&p.cwd) {
                return Some(c);
            }
        }
    }
    for t in &s.tabs {
        if let Some(c) = non_empty(&t.cwd) {
            return Some(c);
        }
        for p in &t.panes {
            if let Some(c) = non_empty(&p.cwd) {
                return Some(c);
            }
        }
    }
    None
}

fn session_matches_query(s: &SessionInfo, q: &str) -> bool {
    if s.name.to_lowercase().contains(q) || s.host_name.to_lowercase().contains(q) {
        return true;
    }
    for t in &s.tabs {
        if t.title.to_lowercase().contains(q)
            || t.cwd.as_deref().unwrap_or("").to_lowercase().contains(q)
        {
            return true;
        }
        for p in &t.panes {
            if p.title.to_lowercase().contains(q)
                || p.program.to_lowercase().contains(q)
                || p.subtitle.as_deref().unwrap_or("").to_lowercase().contains(q)
            {
                return true;
            }
        }
    }
    false
}

pub fn try_migrate_from_sidebar2_default_path() -> Option<PersistedState> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")?;
    let legacy = PathBuf::from(local_app_data)
        .join("Tern")
        .join("plugin-data")
        .join("sidebar2")
        .join("kv.json");
    migrate_from_sidebar2_kv_file(&legacy)
}

pub fn migrate_from_sidebar2_kv_file(path: &Path) -> Option<PersistedState> {
    let raw = std::fs::read_to_string(path).ok()?;
    let root: Value = serde_json::from_str(&raw).ok()?;
    let st = root.get("state")?.as_object()?;
    let mut out = PersistedState::default();

    if let Some(v) = st.get("visible").and_then(Value::as_bool) {
        out.visible = v;
    }
    if let Some(side) = st.get("side").and_then(Value::as_str) {
        out.side = if side == "right" { Side::Right } else { Side::Left };
    }
    if let Some(w) = st.get("width_px").and_then(Value::as_u64) {
        out.width_px = PersistedState::clamp_width(w as u32, 0.0);
    } else if let Some(ratio) = st.get("ratio").and_then(Value::as_f64) {
        out.width_px = PersistedState::clamp_width((ratio * 1920.0).round() as u32, 0.0);
    }
    if let Some(groups) = st.get("groups").and_then(Value::as_object) {
        for (k, v) in groups {
            if let Some(gid) = v.as_str().and_then(GroupId::from_str_id) {
                out.groups.insert(k.clone(), gid);
            }
        }
    }
    if let Some(mg) = st.get("manual_groups").and_then(Value::as_object) {
        for (k, v) in mg {
            if let Some(b) = v.as_bool() {
                out.manual_groups.insert(k.clone(), b);
            }
        }
    }
    if let Some(so) = st.get("session_order").and_then(Value::as_object) {
        for (k, v) in so {
            if let Some(n) = v.as_f64() {
                out.session_order.insert(k.clone(), n);
            }
        }
    }
    if let Some(fg) = st.get("fold_groups").and_then(Value::as_object) {
        for (k, v) in fg {
            if let (Some(gid), Some(b)) = (GroupId::from_str_id(k), v.as_bool()) {
                out.fold_groups.insert(gid, b);
            }
        }
    }
    if let Some(fs) = st.get("fold_sessions").and_then(Value::as_object) {
        for (k, v) in fs {
            if let Some(b) = v.as_bool() {
                out.fold_sessions.insert(k.clone(), b);
            }
        }
    }
    if let Some(ft) = st.get("fold_tabs").and_then(Value::as_object) {
        for (k, v) in ft {
            if let Some(b) = v.as_bool() {
                out.fold_tabs.insert(k.clone(), b);
            }
        }
    }
    if let Some(mt) = st.get("marked_tabs").and_then(Value::as_object) {
        for (k, v) in mt {
            if let Some(b) = v.as_bool() {
                out.marked_tabs.insert(k.clone(), b);
            }
        }
    }
    if let Some(bv) = st.get("badge_vis").and_then(Value::as_object) {
        if let Some(v) = bv.get("total").and_then(Value::as_bool) {
            out.badge_vis.total = v;
        }
        if let Some(v) = bv.get("running").and_then(Value::as_bool) {
            out.badge_vis.running = v;
        }
        if let Some(v) = bv.get("idle").and_then(Value::as_bool) {
            out.badge_vis.idle = v;
        }
        if let Some(v) = bv.get("waiting").and_then(Value::as_bool) {
            out.badge_vis.waiting = v;
        }
        if let Some(v) = bv.get("hide_zero").and_then(Value::as_bool) {
            out.badge_vis.hide_zero = v;
        }
    }
    if let Some(sv) = st.get("stage_vis").and_then(Value::as_object) {
        for (k, v) in sv {
            if let (Some(gid), Some(b)) = (GroupId::from_str_id(k), v.as_bool()) {
                out.stage_vis.insert(gid, b);
            }
        }
    }
    if let Some(he) = st.get("hide_empty").and_then(Value::as_bool) {
        out.hide_empty = he;
    }
    Some(out)
}

pub fn make_demo_snapshot() -> TernSnapshot {
    let hosts = vec![
        HostInfo { id: 1, name: "TT-PC-2".into(), kind: "local".into(), address: None, state: "connected".into(), current: true, rtt_ms: None },
        HostInfo { id: 2, name: "localdev2".into(), kind: "remote".into(), address: Some("dev@localdev2".into()), state: "connected".into(), current: false, rtt_ms: Some(12.0) },
        HostInfo { id: 3, name: "vpsmain".into(), kind: "remote".into(), address: Some("01aabbcc".into()), state: "connected".into(), current: false, rtt_ms: Some(38.0) },
    ];
    let sessions = vec![
        SessionInfo {
            id: 101,
            name: "KKAgent".into(),
            host_id: 1,
            host_name: "TT-PC-2".into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: true,
            locked: false,
            busy: true,
            status: ItemStatus::Working,
            tabs: vec![
                TabInfo {
                    id: 1001,
                    pos: 1,
                    title: "Refactor Auth API".into(),
                    name: None,
                    cwd: Some("D:\\Developer\\KKAgent".into()),
                    active: true,
                    busy: true,
                    icon: "app-omp".into(),
                    has_agent: true,
                    status: ItemStatus::Working,
                    panes: vec![
                        PaneInfo {
                            id: 5001,
                            title: "omp — auth refactor".into(),
                            subtitle: Some("editing auth.rs".into()),
                            program: "omp".into(),
                            kind: "agent".into(),
                            cwd: Some("D:\\Developer\\KKAgent".into()),
                            focused: true,
                            busy: true,
                            floating: false,
                            is_agent: true,
                            agent_kind: Some("omp".into()),
                            agent_state: Some("working".into()),
                            plan_pending: false,
                            unread: false,
                            alert: false,
                            icon: "app-omp".into(),
                            status: ItemStatus::Working,
                        },
                        PaneInfo {
                            id: 5002,
                            title: "cargo watch".into(),
                            subtitle: Some("cargo test".into()),
                            program: "powershell.exe".into(),
                            kind: "terminal".into(),
                            cwd: Some("D:\\Developer\\KKAgent".into()),
                            focused: false,
                            busy: true,
                            floating: false,
                            is_agent: false,
                            agent_kind: None,
                            agent_state: None,
                            plan_pending: false,
                            unread: false,
                            alert: false,
                            icon: "terminal".into(),
                            status: ItemStatus::None,
                        },
                    ],
                },
                TabInfo {
                    id: 1002,
                    pos: 2,
                    title: "claude — DB schema".into(),
                    name: None,
                    cwd: Some("D:\\Developer\\KKAgent".into()),
                    active: false,
                    busy: false,
                    icon: "app-claude".into(),
                    has_agent: true,
                    status: ItemStatus::Waiting,
                    panes: vec![PaneInfo {
                        id: 5003,
                        title: "claude — DB schema".into(),
                        subtitle: Some("propose plan".into()),
                        program: "claude".into(),
                        kind: "agent".into(),
                        cwd: Some("D:\\Developer\\KKAgent".into()),
                        focused: false,
                        busy: false,
                        floating: false,
                        is_agent: true,
                        agent_kind: Some("claude".into()),
                        agent_state: Some("waiting_input".into()),
                        plan_pending: true,
                        unread: false,
                        alert: true,
                        icon: "app-claude".into(),
                        status: ItemStatus::Waiting,
                    }],
                },
                TabInfo {
                    id: 1006,
                    pos: 3,
                    title: "powershell.exe".into(),
                    name: None,
                    cwd: Some("D:\\Developer\\KKAgent".into()),
                    active: false,
                    busy: false,
                    icon: "terminal".into(),
                    has_agent: false,
                    status: ItemStatus::None,
                    panes: vec![PaneInfo {
                        id: 5007,
                        title: "powershell.exe".into(),
                        subtitle: None,
                        program: "powershell.exe".into(),
                        kind: "terminal".into(),
                        cwd: Some("D:\\Developer\\KKAgent".into()),
                        focused: false,
                        busy: false,
                        floating: false,
                        is_agent: false,
                        agent_kind: None,
                        agent_state: None,
                        plan_pending: false,
                        unread: false,
                        alert: false,
                        icon: "terminal".into(),
                        status: ItemStatus::None,
                    }],
                },
            ],
            dormant: false,
        },
        SessionInfo {
            id: 102,
            name: "KKworkspace".into(),
            host_id: 1,
            host_name: "TT-PC-2".into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: false,
            status: ItemStatus::Unread,
            tabs: vec![TabInfo {
                id: 1003,
                pos: 1,
                title: "codex — Fix grid".into(),
                name: None,
                cwd: Some("D:\\Developer\\KKAgent4".into()),
                active: true,
                busy: false,
                icon: "app-codex".into(),
                has_agent: true,
                status: ItemStatus::Unread,
                panes: vec![PaneInfo {
                    id: 5004,
                    title: "codex — Fix grid".into(),
                    subtitle: None,
                    program: "codex".into(),
                    kind: "agent".into(),
                    cwd: Some("D:\\Developer\\KKAgent4".into()),
                    focused: false,
                    busy: false,
                    floating: false,
                    is_agent: true,
                    agent_kind: Some("codex".into()),
                    agent_state: Some("idle".into()),
                    plan_pending: false,
                    unread: true,
                    alert: true,
                    icon: "app-codex".into(),
                    status: ItemStatus::Unread,
                }],
            }],
            dormant: false,
        },
        SessionInfo {
            id: 103,
            name: "api-server".into(),
            host_id: 2,
            host_name: "localdev2".into(),
            host_kind: "remote".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: true,
            status: ItemStatus::Working,
            tabs: vec![TabInfo {
                id: 1004,
                pos: 1,
                title: "gemini — Deploy".into(),
                name: None,
                cwd: Some("/home/kkonline/host".into()),
                active: true,
                busy: true,
                icon: "mi-gemini-ai".into(),
                has_agent: true,
                status: ItemStatus::Working,
                panes: vec![PaneInfo {
                    id: 5005,
                    title: "gemini — Deploy".into(),
                    subtitle: Some("building docker".into()),
                    program: "gemini".into(),
                    kind: "agent".into(),
                    cwd: Some("/home/kkonline/host".into()),
                    focused: false,
                    busy: true,
                    floating: false,
                    is_agent: true,
                    agent_kind: Some("gemini".into()),
                    agent_state: Some("working".into()),
                    plan_pending: false,
                    unread: false,
                    alert: false,
                    icon: "mi-gemini-ai".into(),
                    status: ItemStatus::Working,
                }],
            },
            TabInfo {
                id: 1007,
                pos: 2,
                title: "bash — docker logs".into(),
                name: None,
                cwd: Some("/home/kkonline/host".into()),
                active: false,
                busy: false,
                icon: "terminal".into(),
                has_agent: false,
                status: ItemStatus::None,
                panes: vec![PaneInfo {
                    id: 5008,
                    title: "bash — docker logs".into(),
                    subtitle: None,
                    program: "bash".into(),
                    kind: "terminal".into(),
                    cwd: Some("/home/kkonline/host".into()),
                    focused: false,
                    busy: false,
                    floating: false,
                    is_agent: false,
                    agent_kind: None,
                    agent_state: None,
                    plan_pending: false,
                    unread: false,
                    alert: false,
                    icon: "terminal".into(),
                    status: ItemStatus::None,
                }],
            }],
            dormant: false,
        },
        SessionInfo {
            id: 104,
            name: "edge-proxy".into(),
            host_id: 3,
            host_name: "vpsmain".into(),
            host_kind: "remote".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: false,
            status: ItemStatus::Read,
            tabs: vec![TabInfo {
                id: 1005,
                pos: 1,
                title: "omp — Nginx config".into(),
                name: None,
                cwd: Some("/etc/nginx".into()),
                active: true,
                busy: false,
                icon: "app-omp".into(),
                has_agent: true,
                status: ItemStatus::Read,
                panes: vec![PaneInfo {
                    id: 5006,
                    title: "omp — Nginx config".into(),
                    subtitle: None,
                    program: "omp".into(),
                    kind: "agent".into(),
                    cwd: Some("/etc/nginx".into()),
                    focused: false,
                    busy: false,
                    floating: false,
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("idle".into()),
                    plan_pending: false,
                    unread: false,
                    alert: false,
                    icon: "app-omp".into(),
                    status: ItemStatus::Read,
                }],
            }],
            dormant: false,
        },
        SessionInfo {
            id: 105,
            name: "Empty-ZeroTab".into(),
            host_id: 1,
            host_name: "TT-PC-2".into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: false,
            status: ItemStatus::None,
            tabs: vec![],
            dormant: false,
        },
        SessionInfo {
            id: 106,
            name: "bot:orch".into(),
            host_id: 1,
            host_name: "TT-PC-2".into(),
            host_kind: "local".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: true,
            status: ItemStatus::Working,
            tabs: vec![TabInfo {
                id: 1101,
                pos: 1,
                title: "omp — Orch Chat".into(),
                name: None,
                cwd: Some(r"C:\Users\demo\.tern-bots\bots\orch".into()),
                active: true,
                busy: true,
                icon: "app-omp".into(),
                has_agent: true,
                status: ItemStatus::Working,
                panes: vec![PaneInfo {
                    id: 5101,
                    title: "omp — Orch Chat".into(),
                    subtitle: Some("orchestrating".into()),
                    program: "omp".into(),
                    kind: "agent".into(),
                    cwd: Some(r"C:\Users\demo\.tern-bots\bots\orch".into()),
                    focused: false,
                    busy: true,
                    floating: false,
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("working".into()),
                    plan_pending: false,
                    unread: false,
                    alert: false,
                    icon: "app-omp".into(),
                    status: ItemStatus::Working,
                }],
            }],
            dormant: false,
        },
        SessionInfo {
            id: 107,
            name: "orch:run_demo_1".into(),
            host_id: 2,
            host_name: "localdev2".into(),
            host_kind: "remote".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: true,
            status: ItemStatus::Working,
            tabs: vec![TabInfo {
                id: 1102,
                pos: 1,
                title: "claude — Linux Cargo Benchmark".into(),
                name: None,
                cwd: Some("/home/kkonline/host/.tern-bots/worktrees/d_rem_2".into()),
                active: true,
                busy: true,
                icon: "app-claude".into(),
                has_agent: true,
                status: ItemStatus::Working,
                panes: vec![PaneInfo {
                    id: 5102,
                    title: "claude — Linux Cargo Benchmark".into(),
                    subtitle: Some("Running 4/8 suites".into()),
                    program: "claude".into(),
                    kind: "agent".into(),
                    cwd: Some("/home/kkonline/host/.tern-bots/worktrees/d_rem_2".into()),
                    focused: false,
                    busy: true,
                    floating: false,
                    is_agent: true,
                    agent_kind: Some("claude".into()),
                    agent_state: Some("working".into()),
                    plan_pending: false,
                    unread: false,
                    alert: false,
                    icon: "app-claude".into(),
                    status: ItemStatus::Working,
                }],
            }],
            dormant: false,
        },
        SessionInfo {
            id: 108,
            name: "bot:ops".into(),
            host_id: 3,
            host_name: "vpsmain".into(),
            host_kind: "remote".into(),
            host_state: "connected".into(),
            current: false,
            locked: false,
            busy: false,
            status: ItemStatus::Read,
            tabs: vec![TabInfo {
                id: 1103,
                pos: 1,
                title: "omp — VPS Ops".into(),
                name: None,
                cwd: Some("/root/.tern-bots/bots/ops".into()),
                active: true,
                busy: false,
                icon: "app-omp".into(),
                has_agent: true,
                status: ItemStatus::Read,
                panes: vec![PaneInfo {
                    id: 5103,
                    title: "omp — VPS Ops".into(),
                    subtitle: None,
                    program: "omp".into(),
                    kind: "agent".into(),
                    cwd: Some("/root/.tern-bots/bots/ops".into()),
                    focused: false,
                    busy: false,
                    floating: false,
                    is_agent: true,
                    agent_kind: Some("omp".into()),
                    agent_state: Some("idle".into()),
                    plan_pending: false,
                    unread: false,
                    alert: false,
                    icon: "app-omp".into(),
                    status: ItemStatus::Read,
                }],
            }],
            dormant: false,
        },
    ];
    TernSnapshot {
        hosts,
        sessions,
        focused_pane: Some(5001),
        focused_tab: Some(1001),
        focused_session: Some(101),
        theme_dark: true,
    }
}

pub fn apply_demo_groups(state: &mut AppState) {
    state.persisted.groups.insert("TT-PC-2::Empty-ZeroTab".into(), GroupId::Todo);
    state.persisted.groups.insert("TT-PC-2::KKAgent".into(), GroupId::Doing);
    state.persisted.groups.insert("localdev2::api-server".into(), GroupId::Doing);
    state.persisted.groups.insert("TT-PC-2::bot:orch".into(), GroupId::Doing);
    state.persisted.groups.insert("localdev2::orch:run_demo_1".into(), GroupId::Doing);
    state.persisted.groups.insert("TT-PC-2::KKworkspace".into(), GroupId::Review);
    state.persisted.groups.insert("vpsmain::edge-proxy".into(), GroupId::Done);
    state.persisted.groups.insert("vpsmain::bot:ops".into(), GroupId::Done);
    state.persisted.manual_groups.insert("TT-PC-2::KKworkspace".into(), true);
    state.persisted.manual_groups.insert("vpsmain::edge-proxy".into(), true);
    state.persisted.manual_groups.insert("vpsmain::bot:ops".into(), true);
    state.persisted.marked_tabs.insert("1003".into(), true);
    let _ = HashSet::<u64>::new();
}

pub fn make_demo_bots_snapshot() -> BotsSnapshot {
    let demo_bid = "0.1.0+demo9f2a4c1b";
    let hosts = vec![
        HostBotStatus {
            host_name: "TT-PC-2".into(),
            host_kind: "local".into(),
            address: None,
            transport: HostTransportKind::Local,
            online: true,
            rtt_ms: None,
            daemon_version: Some(demo_bid.into()),
            max_concurrent_workers: 4,
            active_workers: 2,
            last_error: None,
            enabled: true,
            auto_update: true,
            install_state: RemoteInstallState::Ready,
            install_step: None,
            remote_os: Some("windows".into()),
            remote_arch: Some("x86_64".into()),
            remote_bin_path: None,
            installed_build_id: Some(demo_bid.into()),
            update_available: false,
        },
        HostBotStatus {
            host_name: "localdev2".into(),
            host_kind: "remote".into(),
            address: Some("dev@localdev2".into()),
            transport: HostTransportKind::Ssh,
            online: true,
            rtt_ms: Some(14.0),
            daemon_version: Some(demo_bid.into()),
            max_concurrent_workers: 6,
            active_workers: 1,
            last_error: None,
            enabled: true,
            auto_update: true,
            install_state: RemoteInstallState::Ready,
            install_step: None,
            remote_os: Some("linux".into()),
            remote_arch: Some("x86_64".into()),
            remote_bin_path: Some("/home/dev/.tern-bots/bin/tern-bot".into()),
            installed_build_id: Some(demo_bid.into()),
            update_available: false,
        },
        HostBotStatus {
            host_name: "vpsmain".into(),
            host_kind: "remote".into(),
            address: Some("017f9c...".into()),
            transport: HostTransportKind::TernRelay,
            online: true,
            rtt_ms: Some(38.0),
            daemon_version: Some("0.1.0+old1111aaaa".into()),
            max_concurrent_workers: 4,
            active_workers: 0,
            last_error: None,
            enabled: true,
            auto_update: true,
            install_state: RemoteInstallState::Updating,
            install_step: Some("Đang tải & cập nhật bản linux-x86_64...".into()),
            remote_os: Some("linux".into()),
            remote_arch: Some("x86_64".into()),
            remote_bin_path: Some("/root/.tern-bots/bin/tern-bot".into()),
            installed_build_id: Some("0.1.0+old1111aaaa".into()),
            update_available: true,
        },
        HostBotStatus {
            host_name: "localserver1".into(),
            host_kind: "remote".into(),
            address: Some("ops@localserver1".into()),
            transport: HostTransportKind::Ssh,
            online: false,
            rtt_ms: Some(41.0),
            daemon_version: None,
            max_concurrent_workers: 4,
            active_workers: 0,
            last_error: Some("Không tìm thấy binary khớp BUILD_ID".into()),
            enabled: true,
            auto_update: true,
            install_state: RemoteInstallState::Error,
            install_step: None,
            remote_os: Some("linux".into()),
            remote_arch: Some("x86_64".into()),
            remote_bin_path: None,
            installed_build_id: None,
            update_available: true,
        },
        HostBotStatus {
            host_name: "gpu-box".into(),
            host_kind: "remote".into(),
            address: Some("ml@gpu-box".into()),
            transport: HostTransportKind::Ssh,
            online: false,
            rtt_ms: None,
            daemon_version: None,
            max_concurrent_workers: 4,
            active_workers: 0,
            last_error: None,
            enabled: false,
            auto_update: true,
            install_state: RemoteInstallState::Disabled,
            install_step: None,
            remote_os: None,
            remote_arch: None,
            remote_bin_path: None,
            installed_build_id: None,
            update_available: false,
        },
    ];

    let bots = vec![
        BotSummary {
            id: "bot_orch".into(),
            slug: "orch".into(),
            name: "Orch".into(),
            host_name: "TT-PC-2".into(),
            agent: "omp".into(),
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            role: BotRole::Orchestrator,
            purpose: "Điều phối đa tác vụ xuyên các Tern sessions & remote hosts.".into(),
            paused: false,
            status: BotRunStatus::Working,
            avatar_color: "#58a6ff".into(),
            home_chat_id: Some("chat_orch_home".into()),
            chats: vec![BotChatSummary {
                id: "chat_orch_home".into(),
                bot_id: "bot_orch".into(),
                kind: "home".into(),
                title: "Orch Chat".into(),
                tern_session_name: Some("bot:orch".into()),
                tern_pane_id: Some(5101),
                agent: "omp".into(),
                status: "working".into(),
                last_ask: Some("Refactor API local và benchmark trên localdev2".into()),
                last_answer: None,
                updated_at: 1,
            }],
            workers: vec![
                BotWorkerSummary {
                    dispatch_id: "d_local_1".into(),
                    task_id: "t_api".into(),
                    title: "Refactor auth middleware".into(),
                    host_name: "TT-PC-2".into(),
                    agent: "omp".into(),
                    status: "running".into(),
                    tern_session_name: Some("bot-work:orch".into()),
                    tern_pane_id: Some(5101),
                    worktree_branch: Some("bot/d-local-1".into()),
                    progress_note: Some("Updating JWT verifier".into()),
                    started_at: 1,
                },
                BotWorkerSummary {
                    dispatch_id: "d_rem_2".into(),
                    task_id: "t_bench".into(),
                    title: "Run cargo bench on Linux".into(),
                    host_name: "localdev2".into(),
                    agent: "claude".into(),
                    status: "running".into(),
                    tern_session_name: Some("bot-work:orch".into()),
                    tern_pane_id: Some(5102),
                    worktree_branch: Some("bot/d-rem-2".into()),
                    progress_note: Some("Running 4/8 suites".into()),
                    started_at: 1,
                },
            ],
            needs_you_count: 1,
            open_items_count: 2,
            updated_at: 1,
        },
        BotSummary {
            id: "bot_rev".into(),
            slug: "reviewer".into(),
            name: "Reviewer".into(),
            host_name: "TT-PC-2".into(),
            agent: "agy".into(),
            model: None,
            effort: None,
            role: BotRole::WorkerBot,
            purpose: "Review PRs, kiểm tra regression & báo cáo lỗ hổng.".into(),
            paused: false,
            status: BotRunStatus::NeedsYou,
            avatar_color: "#a371f7".into(),
            home_chat_id: Some("chat_rev_home".into()),
            chats: vec![BotChatSummary {
                id: "chat_rev_home".into(),
                bot_id: "bot_rev".into(),
                kind: "home".into(),
                title: "Reviewer Chat".into(),
                tern_session_name: Some("bot:reviewer".into()),
                tern_pane_id: Some(5104),
                agent: "agy".into(),
                status: "open".into(),
                last_ask: Some("Check PR #42 security".into()),
                last_answer: None,
                updated_at: 1,
            }],
            workers: vec![],
            needs_you_count: 1,
            open_items_count: 1,
            updated_at: 1,
        },
        BotSummary {
            id: "bot_builder".into(),
            slug: "builder".into(),
            name: "Linux Builder".into(),
            host_name: "localdev2".into(),
            agent: "claude".into(),
            model: None,
            effort: None,
            role: BotRole::WorkerBot,
            purpose: "Build & chạy test suite trên server Linux x86_64.".into(),
            paused: false,
            status: BotRunStatus::Working,
            avatar_color: "#4cc9e8".into(),
            home_chat_id: Some("chat_bld_home".into()),
            chats: vec![BotChatSummary {
                id: "chat_bld_home".into(),
                bot_id: "bot_builder".into(),
                kind: "home".into(),
                title: "Builder Chat".into(),
                tern_session_name: Some("bot:builder".into()),
                tern_pane_id: Some(5102),
                agent: "claude".into(),
                status: "working".into(),
                last_ask: Some("Release build check".into()),
                last_answer: None,
                updated_at: 1,
            }],
            workers: vec![],
            needs_you_count: 0,
            open_items_count: 1,
            updated_at: 1,
        },
        BotSummary {
            id: "bot_ops".into(),
            slug: "ops".into(),
            name: "VPS Ops".into(),
            host_name: "vpsmain".into(),
            agent: "omp".into(),
            model: None,
            effort: None,
            role: BotRole::WorkerBot,
            purpose: "Theo dõi Nginx, SSL & Docker logs qua Tern Relay.".into(),
            paused: false,
            status: BotRunStatus::Idle,
            avatar_color: "#7dd387".into(),
            home_chat_id: Some("chat_ops_home".into()),
            chats: vec![BotChatSummary {
                id: "chat_ops_home".into(),
                bot_id: "bot_ops".into(),
                kind: "home".into(),
                title: "VPS Ops Chat".into(),
                tern_session_name: Some("bot:ops".into()),
                tern_pane_id: Some(5103),
                agent: "omp".into(),
                status: "open".into(),
                last_ask: None,
                last_answer: None,
                updated_at: 1,
            }],
            workers: vec![],
            needs_you_count: 0,
            open_items_count: 0,
            updated_at: 1,
        },
        BotSummary {
            id: "bot_gpu".into(),
            slug: "trainer".into(),
            name: "GPU Trainer".into(),
            host_name: "gpu-box".into(),
            agent: "codex".into(),
            model: None,
            effort: None,
            role: BotRole::WorkerBot,
            purpose: "Chạy eval & fine-tune khi GPU server online.".into(),
            paused: false,
            status: BotRunStatus::Offline,
            avatar_color: "#f6b93b".into(),
            home_chat_id: None,
            chats: vec![],
            workers: vec![],
            needs_you_count: 0,
            open_items_count: 0,
            updated_at: 1,
        },
    ];

    let items = vec![
        WorkItemSummary {
            id: 1,
            uid: "it_demo_1".into(),
            bot_ref: "TT-PC-2/orch".into(),
            bot_name: "Orch".into(),
            host_name: "TT-PC-2".into(),
            title: "Refactor Auth API + Linux Benchmark".into(),
            description: Some("Chạy song song trên TT-PC-2 và localdev2.".into()),
            done_means: Some("Test pass ở cả 2 host và benchmark không giảm throughput".into()),
            status: WorkItemStatus::NeedsYou,
            wait_note: None,
            version: 2,
            updated_at: 1,
            pending_ask: Some(NeedsYouAsk {
                comment_id: "cmt_1".into(),
                context: "Hai worker đã hoàn thành phần refactor, nhưng chuẩn token v1 còn 2 service đang dùng.".into(),
                question: "Giữ tương thích ngược JWT v1 hay cắt hẳn sang v2?".into(),
                options: vec![
                    AskOption { label: "Hỗ trợ song song v1 + v2".into(), detail: Some("An toàn deploy từng bước".into()) },
                    AskOption { label: "Chuyển thẳng sang v2".into(), detail: Some("Bỏ code cũ ngay".into()) },
                ],
                recommended: Some(1),
                multi: false,
            }),
            links: vec![WorkItemLink {
                kind: "dispatch".into(),
                ref_value: "d_local_1".into(),
                label: Some("local worktree".into()),
            }],
        },
        WorkItemSummary {
            id: 2,
            uid: "it_demo_2".into(),
            bot_ref: "TT-PC-2/reviewer".into(),
            bot_name: "Reviewer".into(),
            host_name: "TT-PC-2".into(),
            title: "PR #42 Security Audit".into(),
            description: None,
            done_means: Some("Xác nhận policy webhook HMAC".into()),
            status: WorkItemStatus::NeedsYou,
            wait_note: None,
            version: 1,
            updated_at: 1,
            pending_ask: Some(NeedsYouAsk {
                comment_id: "cmt_2".into(),
                context: "Phát hiện endpoint /webhook chưa bật verify timestamp replay.".into(),
                question: "Bắt buộc X-Timestamp lệch tối đa 5 phút trước khi merge?".into(),
                options: vec![
                    AskOption { label: "Bắt buộc 5 phút".into(), detail: Some("Chặn replay attack".into()) },
                    AskOption { label: "Để issue riêng làm sau".into(), detail: None },
                ],
                recommended: Some(1),
                multi: false,
            }),
            links: vec![],
        },
        WorkItemSummary {
            id: 3,
            uid: "it_demo_3".into(),
            bot_ref: "localdev2/builder".into(),
            bot_name: "Linux Builder".into(),
            host_name: "localdev2".into(),
            title: "Cross-compile Linux musl release".into(),
            description: None,
            done_means: None,
            status: WorkItemStatus::InProgress,
            wait_note: None,
            version: 1,
            updated_at: 1,
            pending_ask: None,
            links: vec![],
        },
    ];

    let runs = vec![RunSummary {
        id: "run_demo_1".into(),
        bot_id: "bot_orch".into(),
        bot_ref: "TT-PC-2/orch".into(),
        objective: "Refactor Auth API + Chạy Benchmark song song trên Linux".into(),
        cwd: r"D:\Developer\KKAgent".into(),
        status: "active".into(),
        created_at: 1,
        settled_at: None,
        tasks: vec![
            TaskSummary {
                id: "t_api".into(),
                run_id: "run_demo_1".into(),
                title: "Refactor Auth Middleware".into(),
                spec: "Cập nhật JWT v1/v2".into(),
                target_host: "TT-PC-2".into(),
                repo_path: Some(r"D:\Developer\KKAgent".into()),
                agent: Some("omp".into()),
                worktree_mode: "new".into(),
                status: "running".into(),
                depth: 0,
                auto_dispatch: false,
                result_summary: None,
                item_id: Some(1),
                deps: vec![],
            },
            TaskSummary {
                id: "t_bench".into(),
                run_id: "run_demo_1".into(),
                title: "Linux Cargo Benchmark".into(),
                spec: "Chạy cargo bench trên localdev2".into(),
                target_host: "localdev2".into(),
                repo_path: Some("/home/kkonline/host".into()),
                agent: Some("claude".into()),
                worktree_mode: "new".into(),
                status: "running".into(),
                depth: 0,
                auto_dispatch: false,
                result_summary: None,
                item_id: None,
                deps: vec![],
            },
            TaskSummary {
                id: "t_merge".into(),
                run_id: "run_demo_1".into(),
                title: "Tổng hợp & Merge Report".into(),
                spec: "Gom kết quả và trình Owner".into(),
                target_host: "TT-PC-2".into(),
                repo_path: None,
                agent: Some("omp".into()),
                worktree_mode: "keep".into(),
                status: "pending".into(),
                depth: 0,
                auto_dispatch: true,
                result_summary: None,
                item_id: None,
                deps: vec!["t_api".into(), "t_bench".into()],
            },
        ],
        dispatches: vec![
            DispatchSummary {
                id: "d_local_1".into(),
                run_id: "run_demo_1".into(),
                task_id: "t_api".into(),
                task_title: "Refactor Auth Middleware".into(),
                creator_dispatch_id: None,
                target_host: "TT-PC-2".into(),
                ownership: "local".into(),
                remote_dispatch_id: None,
                agent: "omp".into(),
                execution_mode: "tern_pane".into(),
                tern_session_name: Some("orch:run_demo_1".into()),
                tern_pane_id: Some(5101),
                worktree_path: Some(r"D:\Developer\KKAgent\.tern-bots\worktrees\d_local_1".into()),
                git_branch: Some("bot/d_local_1".into()),
                status: "running".into(),
                progress_note: Some("Updating JWT verifier".into()),
                started_at: 1,
                settled_at: None,
            },
            DispatchSummary {
                id: "d_rem_2".into(),
                run_id: "run_demo_1".into(),
                task_id: "t_bench".into(),
                task_title: "Linux Cargo Benchmark".into(),
                creator_dispatch_id: None,
                target_host: "localdev2".into(),
                ownership: "remote".into(),
                remote_dispatch_id: Some("d_rem_2".into()),
                agent: "claude".into(),
                execution_mode: "tern_pane".into(),
                tern_session_name: Some("orch:run_demo_1".into()),
                tern_pane_id: Some(5102),
                worktree_path: Some("/home/kkonline/host/.tern-bots/worktrees/d_rem_2".into()),
                git_branch: Some("bot/d_rem_2".into()),
                status: "running".into(),
                progress_note: Some("Running 4/8 suites".into()),
                started_at: 1,
                settled_at: None,
            },
        ],
    }];

    let automations = vec![
        AutomationSummary {
            id: "auto_1".into(),
            bot_id: "bot_orch".into(),
            bot_ref: "TT-PC-2/orch".into(),
            bot_name: "Orch".into(),
            name: "Nhìn quanh Fleet định kỳ".into(),
            enabled: true,
            trigger_kind: "look_around".into(),
            trigger_spec: serde_json::json!({ "every": "15m" }),
            target_chat_mode: "home".into(),
            prompt: "Kiểm tra worker bị kẹt và host offline".into(),
            linked_item_id: None,
            next_run_at: Some(1),
            expires_at: None,
            last_run_at: Some(1),
            last_status: Some("quiet".into()),
            last_summary: Some("NO_REPLY".into()),
        },
        AutomationSummary {
            id: "auto_2".into(),
            bot_id: "bot_orch".into(),
            bot_ref: "TT-PC-2/orch".into(),
            bot_name: "Orch".into(),
            name: "Memory Upkeep (03:15 AM)".into(),
            enabled: true,
            trigger_kind: "memory_upkeep".into(),
            trigger_spec: serde_json::json!({ "expr": "15 3 * * *" }),
            target_chat_mode: "home".into(),
            prompt: "Khử trùng lặp và lưu trữ MEMORY.md".into(),
            linked_item_id: None,
            next_run_at: Some(1),
            expires_at: None,
            last_run_at: Some(1),
            last_status: Some("succeeded".into()),
            last_summary: Some("upkeep: archived 4 lines, deduplicated 2".into()),
        },
        AutomationSummary {
            id: "auto_3".into(),
            bot_id: "bot_rev".into(),
            bot_ref: "TT-PC-2/reviewer".into(),
            bot_name: "Reviewer".into(),
            name: "CI Failure Watcher".into(),
            enabled: true,
            trigger_kind: "tern_event".into(),
            trigger_spec: serde_json::json!({ "event": "command_finished" }),
            target_chat_mode: "home".into(),
            prompt: "Phân tích lỗi build khi lệnh test fail".into(),
            linked_item_id: None,
            next_run_at: None,
            expires_at: None,
            last_run_at: None,
            last_status: None,
            last_summary: None,
        },
    ];

    let groups = vec![BotGroupSummary {
        id: "grp_release".into(),
        name: "Release Squad".into(),
        host_name: "TT-PC-2".into(),
        created_at: 1,
        members: vec![
            BotGroupMemberSummary {
                group_id: "grp_release".into(),
                host_name: "TT-PC-2".into(),
                bot_slug: "orch".into(),
                bot_name: "Orch".into(),
                is_remote: false,
                joined_after_seq: 0,
            },
            BotGroupMemberSummary {
                group_id: "grp_release".into(),
                host_name: "localdev2".into(),
                bot_slug: "builder".into(),
                bot_name: "Linux Builder".into(),
                is_remote: true,
                joined_after_seq: 0,
            },
            BotGroupMemberSummary {
                group_id: "grp_release".into(),
                host_name: "vpsmain".into(),
                bot_slug: "ops".into(),
                bot_name: "VPS Ops".into(),
                is_remote: true,
                joined_after_seq: 0,
            },
        ],
        messages: vec![
            BotGroupMessageSummary {
                id: "gm_1".into(),
                group_id: "grp_release".into(),
                seq: 1,
                author_kind: "owner".into(),
                author_ref: "owner".into(),
                text: "@localdev2/builder kiểm tra bản build musl rồi báo @vpsmain/ops nhé".into(),
                mentions: vec!["localdev2/builder".into(), "vpsmain/ops".into()],
                handoff_depth: 0,
                created_at: 1,
            },
            BotGroupMessageSummary {
                id: "gm_2".into(),
                group_id: "grp_release".into(),
                seq: 2,
                author_kind: "bot".into(),
                author_ref: "localdev2/builder".into(),
                text: "Đã xong release Linux x86_64. @vpsmain/ops sẵn sàng roll canary.".into(),
                mentions: vec!["vpsmain/ops".into()],
                handoff_depth: 1,
                created_at: 2,
            },
        ],
    }];

    let connectors = vec![
        ConnectorSummary {
            id: "con_tg".into(),
            bot_id: "bot_orch".into(),
            bot_ref: "TT-PC-2/orch".into(),
            bot_name: "Orch".into(),
            kind: "telegram".into(),
            enabled: true,
            status: "connected".into(),
            redacted_config: serde_json::json!({ "bot_token": "***redacted***" }),
            last_error: None,
            updated_at: 1,
        },
        ConnectorSummary {
            id: "con_wh".into(),
            bot_id: "bot_rev".into(),
            bot_ref: "TT-PC-2/reviewer".into(),
            bot_name: "Reviewer".into(),
            kind: "webhook".into(),
            enabled: true,
            status: "connected".into(),
            redacted_config: serde_json::json!({ "listen": "127.0.0.1:9710", "secret": "***redacted***" }),
            last_error: None,
            updated_at: 1,
        },
        ConnectorSummary {
            id: "con_gh".into(),
            bot_id: "bot_rev".into(),
            bot_ref: "TT-PC-2/reviewer".into(),
            bot_name: "Reviewer".into(),
            kind: "github".into(),
            enabled: false,
            status: "disconnected".into(),
            redacted_config: serde_json::json!({ "repo": "thuan/tern", "token": "***redacted***" }),
            last_error: None,
            updated_at: 1,
        },
    ];

    let members = vec![
        BotMemberSummary {
            id: "mem_1".into(),
            bot_id: "bot_orch".into(),
            bot_ref: "TT-PC-2/orch".into(),
            source: "telegram".into(),
            workspace_id: None,
            external_user_id: "98123456".into(),
            display_name: "thuan_admin".into(),
            allowed: true,
            created_at: 1,
        },
        BotMemberSummary {
            id: "mem_2".into(),
            bot_id: "bot_rev".into(),
            bot_ref: "TT-PC-2/reviewer".into(),
            source: "webhook".into(),
            workspace_id: Some("ci-bot".into()),
            external_user_id: "u_external_ci".into(),
            display_name: "GitHub Action Runner".into(),
            allowed: false,
            created_at: 2,
        },
    ];

    BotsSnapshot {
        hosts,
        bots,
        items,
        runs,
        automations,
        groups,
        connectors,
        members,
        needs_you_total: 2,
        active_workers_total: 2,
        daemon_connected: true,
        local_build_id: Some("0.1.0+demo9f2a4c1b".into()),
        generated_at: 1,
    }
}

pub fn default_spec_for_kind(kind: &str) -> &'static str {
    match kind {
        "cron" => "*/15 * * * *",
        "memory_upkeep" => "15 3 * * *",
        "interval" | "look_around" => "15m",
        "once" => "30m",
        _ => "agent_finished",
    }
}

pub fn trigger_spec_meta(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "cron" | "memory_upkeep" => (
            "Biểu thức Cron (5 trường)",
            "vd: */15 * * * * hoặc 15 3 * * *",
        ),
        "interval" | "look_around" => ("Chu kỳ lặp lại", "vd: 15m, 2h, 30s…"),
        "once" => (
            "Thời gian chạy một lần",
            "vd: 30m, 2h hoặc at:<unix_ms>…",
        ),
        _ => (
            "Tên sự kiện Tern",
            "vd: agent_finished, command_finished, *…",
        ),
    }
}

pub fn extract_trigger_spec_input(kind: &str, spec: &Value) -> String {
    match kind {
        "cron" | "memory_upkeep" => spec
            .get("expr")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| default_spec_for_kind(kind).to_string()),
        "interval" | "look_around" => spec
            .get("every")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| default_spec_for_kind(kind).to_string()),
        "once" => {
            if let Some(in_dur) = spec.get("in").and_then(Value::as_str) {
                in_dur.to_string()
            } else if let Some(at_ms) = spec.get("at_ms").and_then(Value::as_i64) {
                format!("at:{at_ms}")
            } else {
                default_spec_for_kind("once").to_string()
            }
        }
        _ => spec
            .get("event")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| default_spec_for_kind("tern_event").to_string()),
    }
}

pub fn build_trigger_spec(kind: &str, spec_txt: &str) -> Value {
    let t = spec_txt.trim();
    match kind {
        "cron" => serde_json::json!({
            "expr": if t.is_empty() { "0 * * * *" } else { t }
        }),
        "memory_upkeep" => serde_json::json!({
            "expr": if t.is_empty() { "15 3 * * *" } else { t }
        }),
        "interval" | "look_around" => serde_json::json!({
            "every": if t.is_empty() { "15m" } else { t }
        }),
        "once" => {
            if let Some(ms) = t
                .strip_prefix("at:")
                .and_then(|v| v.trim().parse::<i64>().ok())
                .or_else(|| t.parse::<i64>().ok().filter(|v| *v >= 1_000_000_000_000))
            {
                serde_json::json!({ "at_ms": ms })
            } else {
                serde_json::json!({
                    "in": if t.is_empty() { "30m" } else { t }
                })
            }
        }
        _ => serde_json::json!({
            "event": if t.is_empty() { "agent_finished" } else { t }
        }),
    }
}

pub fn is_cron_trigger_kind(kind: &str) -> bool {
    matches!(kind, "cron" | "memory_upkeep")
}

fn parse_cron_dow(spec: &str) -> Option<[bool; 7]> {
    let trimmed = spec.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return None;
    }
    let mut days = [false; 7];
    for part in trimmed.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return None;
        }
        if let Some((a_s, b_s)) = p.split_once('-') {
            let a: u8 = a_s.trim().parse().ok()?;
            let b: u8 = b_s.trim().parse().ok()?;
            if a > 7 || b > 7 || a > b {
                return None;
            }
            for d in a..=b {
                let idx = if d == 7 { 0 } else { d as usize };
                days[idx] = true;
            }
        } else {
            let d: u8 = p.parse().ok()?;
            if d > 7 {
                return None;
            }
            let idx = if d == 7 { 0 } else { d as usize };
            days[idx] = true;
        }
    }
    if days.iter().any(|&b| b) {
        Some(days)
    } else {
        None
    }
}

fn format_cron_dow(days: &[bool; 7]) -> String {
    if days.iter().all(|&b| b) {
        return "0-6".into();
    }
    let indices: Vec<usize> = (0..7).filter(|&i| days[i]).collect();
    if indices.is_empty() {
        return "1-5".into();
    }
    let mut parts = Vec::new();
    let mut i = 0;
    while i < indices.len() {
        let start = indices[i];
        let mut end = start;
        while i + 1 < indices.len() && indices[i + 1] == end + 1 {
            i += 1;
            end = indices[i];
        }
        if end - start >= 2 {
            parts.push(format!("{start}-{end}"));
        } else if end > start {
            parts.push(start.to_string());
            parts.push(end.to_string());
        } else {
            parts.push(start.to_string());
        }
        i += 1;
    }
    parts.join(",")
}

pub fn describe_cron_human(expr: &str) -> Option<String> {
    let p = CronPickerState::from_cron_expr(expr);
    match p.mode {
        CronMode::EveryMinutes => {
            if p.every_minutes <= 1 {
                Some("Mỗi phút".into())
            } else {
                Some(format!("Mỗi {} phút", p.every_minutes))
            }
        }
        CronMode::Hourly => {
            if p.every_hours <= 1 {
                Some(format!("Mỗi giờ vào phút :{:02}", p.minute))
            } else {
                Some(format!("Mỗi {} giờ vào phút :{:02}", p.every_hours, p.minute))
            }
        }
        CronMode::Daily => Some(format!("Hằng ngày {:02}:{:02}", p.hour, p.minute)),
        CronMode::Weekly => {
            let days_lbl = if p.weekdays == [false, true, true, true, true, true, false] {
                "Thứ 2–6".to_string()
            } else if p.weekdays == [true, false, false, false, false, false, true] {
                "Cuối tuần".to_string()
            } else if p.weekdays.iter().all(|&b| b) {
                "Cả tuần".to_string()
            } else {
                const ORDER: [(usize, &str); 7] = [
                    (1, "T2"),
                    (2, "T3"),
                    (3, "T4"),
                    (4, "T5"),
                    (5, "T6"),
                    (6, "T7"),
                    (0, "CN"),
                ];
                ORDER
                    .iter()
                    .filter(|(idx, _)| p.weekdays[*idx])
                    .map(|(_, lbl)| *lbl)
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            Some(format!("{days_lbl} {:02}:{:02}", p.hour, p.minute))
        }
        CronMode::Monthly => Some(format!(
            "Ngày {} hằng tháng {:02}:{:02}",
            p.day_of_month, p.hour, p.minute
        )),
        CronMode::Custom => None,
    }
}

pub fn raw_cron_expr(kind: &str, spec: &Value) -> Option<String> {
    if is_cron_trigger_kind(kind) {
        spec.get("expr").and_then(Value::as_str).map(ToString::to_string)
    } else {
        None
    }
}

pub fn format_trigger_spec_display(kind: &str, spec: &Value) -> String {
    match kind {
        "cron" | "memory_upkeep" => spec
            .get("expr")
            .and_then(Value::as_str)
            .map(|expr| describe_cron_human(expr).unwrap_or_else(|| expr.to_string()))
            .unwrap_or_else(|| spec.to_string()),
        "interval" | "look_around" => spec
            .get("every")
            .and_then(Value::as_str)
            .map(|e| format!("mỗi {e}"))
            .unwrap_or_else(|| spec.to_string()),
        "once" => {
            if let Some(d) = spec.get("in").and_then(Value::as_str) {
                format!("sau {d}")
            } else if let Some(ms) = spec.get("at_ms").and_then(Value::as_i64) {
                format!("lúc {ms}")
            } else {
                spec.to_string()
            }
        }
        "tern_event" => spec
            .get("event")
            .and_then(Value::as_str)
            .map(|e| format!("event: {e}"))
            .unwrap_or_else(|| spec.to_string()),
        _ => spec.to_string(),
    }
}

fn is_valid_duration_spec(spec: &str) -> bool {
    let s = spec.trim().to_ascii_lowercase();
    if s.is_empty() {
        return false;
    }
    let num_str = if let Some(n) = s.strip_suffix("ms") {
        n
    } else if let Some(n) = s.strip_suffix('s') {
        n
    } else if let Some(n) = s.strip_suffix('m') {
        n
    } else if let Some(n) = s.strip_suffix('h') {
        n
    } else if let Some(n) = s.strip_suffix('d') {
        n
    } else if let Some(n) = s.strip_suffix('w') {
        n
    } else {
        s.as_str()
    };
    num_str
        .trim()
        .parse::<i64>()
        .is_ok_and(|val| val > 0)
}

pub fn validate_automation_form(name: &str, kind: &str, spec: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("Vui lòng nhập tên Automation.".into());
    }
    let t = spec.trim();
    match kind {
        "cron" | "memory_upkeep" => {
            let fields: Vec<&str> = t.split_whitespace().collect();
            let valid_fields = fields.len() == 5
                && fields.iter().all(|f| {
                    !f.is_empty()
                        && f.chars()
                            .all(|c| c.is_ascii_digit() || matches!(c, '*' | '/' | '-' | ','))
                });
            if !valid_fields {
                return Err("Biểu thức cron cần đủ 5 trường (vd: */15 * * * *).".into());
            }
        }
        "interval" | "look_around" => {
            if !is_valid_duration_spec(t) {
                return Err("Chu kỳ phải hợp lệ (vd: 15m, 2h, 30s).".into());
            }
        }
        "once" => {
            let is_at_ms = t
                .strip_prefix("at:")
                .and_then(|v| v.trim().parse::<i64>().ok())
                .is_some_and(|ms| ms > 0)
                || t.parse::<i64>().is_ok_and(|ms| ms >= 1_000_000_000_000);
            if !is_at_ms && !is_valid_duration_spec(t) {
                return Err("Thời điểm chạy một lần phải hợp lệ (vd: 30m, 2h).".into());
            }
        }
        "tern_event" => {
            if t.is_empty() {
                return Err(
                    "Vui lòng nhập tên sự kiện (vd: agent_finished, command_finished).".into(),
                );
            }
        }
        other => {
            return Err(format!("Loại trigger không hợp lệ: '{other}'."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_promotion_only_when_not_manual() {
        let mut st = AppState::default();
        let snap = make_demo_snapshot();
        st.persisted.groups.insert("TT-PC-2::KKAgent".into(), GroupId::Todo);
        st.persisted.groups.insert("localdev2::api-server".into(), GroupId::Todo);
        st.persisted.manual_groups.insert("localdev2::api-server".into(), true);
        st.apply_snapshot(snap);
        assert_eq!(st.persisted.groups.get("TT-PC-2::KKAgent"), Some(&GroupId::Doing));
        assert_eq!(st.persisted.groups.get("localdev2::api-server"), Some(&GroupId::Todo));
    }

    #[test]
    fn move_session_updates_manual_and_order() {
        let mut st = AppState::default();
        st.apply_snapshot(make_demo_snapshot());
        st.move_session_to("TT-PC-2::Empty-ZeroTab", GroupId::Review, Some(1));
        assert_eq!(st.persisted.groups.get("TT-PC-2::Empty-ZeroTab"), Some(&GroupId::Review));
        assert_eq!(st.persisted.manual_groups.get("TT-PC-2::Empty-ZeroTab"), Some(&true));
        let (grouped, _) = st.grouped_sessions("");
        assert_eq!(grouped[&GroupId::Review][0].skey, "TT-PC-2::Empty-ZeroTab");
    }

    #[test]
    fn migrate_legacy_kv_json() {
        let dir = std::env::temp_dir().join(format!("tern_sb_mig_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("kv.json");
        std::fs::write(
            &p,
            r#"{
              "state": {
                "visible": false,
                "side": "right",
                "ratio": 0.2,
                "groups": { "TT-PC-2::KKAgent": "review", "localdev2::api": "stuck" },
                "manual_groups": { "TT-PC-2::KKAgent": true },
                "session_order": { "TT-PC-2::KKAgent": 2 },
                "marked_tabs": { "1001": true },
                "hide_empty": true
              }
            }"#,
        )
        .unwrap();
        let m = migrate_from_sidebar2_kv_file(&p).unwrap();
        assert!(!m.visible);
        assert_eq!(m.side, Side::Right);
        assert_eq!(m.width_px, 384);
        assert_eq!(m.groups.get("TT-PC-2::KKAgent"), Some(&GroupId::Review));
        assert_eq!(m.groups.get("localdev2::api"), Some(&GroupId::Stuck));
        assert_eq!(m.marked_tabs.get("1001"), Some(&true));
        assert!(m.hide_empty);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn attention_and_stage_filtering() {
        let mut st = AppState::default();
        st.apply_snapshot(make_demo_snapshot());
        apply_demo_groups(&mut st);
        let att = st.collect_attention();
        assert_eq!(att.waiting.len(), 1);
        assert!(att.waiting[0].is_plan);
        assert_eq!(att.unread.len(), 1);
        assert_eq!(att.marked.len(), 1);

        st.persisted.hide_empty = true;
        assert!(st.is_group_hidden(GroupId::Stuck, 0));
        assert!(!st.is_group_hidden(GroupId::Doing, 2));
    }

    #[test]
    fn agy_agent_panes_counted_in_groups_attention_and_chrome() {
        let mut st = AppState::default();
        let make_agy_pane = |id: u64, title: &str, status: ItemStatus| PaneInfo {
            id,
            title: title.into(),
            subtitle: if status == ItemStatus::Waiting {
                Some("chờ trả lời".into())
            } else {
                None
            },
            program: "powershell.exe".into(),
            kind: "terminal".into(),
            cwd: Some(r"D:\Dev\proj".into()),
            focused: false,
            busy: status == ItemStatus::Working,
            floating: false,
            is_agent: true,
            agent_kind: Some("agy".into()),
            agent_state: Some(match status {
                ItemStatus::Working => "working".into(),
                ItemStatus::Waiting => "waiting_input".into(),
                _ => "idle".into(),
            }),
            plan_pending: false,
            unread: status == ItemStatus::Unread,
            alert: false,
            icon: "app-agy".into(),
            status,
        };

        let snap = TernSnapshot {
            hosts: vec![HostInfo {
                id: 0,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            }],
            sessions: vec![SessionInfo {
                id: 1,
                name: "agy-work".into(),
                host_id: 0,
                host_name: "TT-PC-2".into(),
                host_kind: "local".into(),
                host_state: "connected".into(),
                current: true,
                locked: false,
                busy: true,
                status: ItemStatus::Working,
                tabs: vec![
                    TabInfo {
                        id: 10,
                        pos: 1,
                        title: "Build Feature A".into(),
                        name: None,
                        cwd: Some(r"D:\Dev\proj".into()),
                        active: true,
                        busy: true,
                        icon: "app-agy".into(),
                        has_agent: true,
                        status: ItemStatus::Working,
                        panes: vec![make_agy_pane(100, "Build Feature A", ItemStatus::Working)],
                    },
                    TabInfo {
                        id: 11,
                        pos: 2,
                        title: "Clarify Schema".into(),
                        name: None,
                        cwd: Some(r"D:\Dev\proj".into()),
                        active: false,
                        busy: false,
                        icon: "app-agy".into(),
                        has_agent: true,
                        status: ItemStatus::Waiting,
                        panes: vec![make_agy_pane(101, "Clarify Schema", ItemStatus::Waiting)],
                    },
                    TabInfo {
                        id: 12,
                        pos: 3,
                        title: "Refactor Auth".into(),
                        name: None,
                        cwd: Some(r"D:\Dev\proj".into()),
                        active: false,
                        busy: false,
                        icon: "app-agy".into(),
                        has_agent: true,
                        status: ItemStatus::Unread,
                        panes: vec![make_agy_pane(102, "Refactor Auth", ItemStatus::Unread)],
                    },
                ],
                dormant: false,
            }],
            focused_pane: Some(100),
            focused_tab: Some(10),
            focused_session: Some(1),
            theme_dark: true,
        };

        st.apply_snapshot(snap);
        let (_, counts) = st.grouped_sessions("");
        let gc = &counts[&GroupId::Doing];
        assert_eq!(gc.total, 3);
        assert_eq!(gc.running, 1);
        assert_eq!(gc.waiting, 1);
        assert_eq!(gc.unread, 1);
        assert_eq!(gc.idle, 2);

        let att = st.collect_attention();
        assert_eq!(att.waiting.len(), 1);
        assert_eq!(att.waiting[0].tab_title, "Clarify Schema");
        assert_eq!(att.waiting[0].detail, "chờ trả lời");
        assert!(!att.waiting[0].is_plan);
        assert_eq!(att.unread.len(), 1);
        assert_eq!(att.unread[0].tab_title, "Refactor Auth");

        st.emit_chrome_summary();
        assert!(st.last_sent_chrome_fp.contains("1:1:1:3"));
        assert!(st.last_sent_chrome_fp.contains("Clarify Schema"));
        assert!(st.last_sent_chrome_fp.contains("Refactor Auth"));
    }

    #[test]
    fn dormant_session_preserved_when_removed_from_snapshot_with_last_cwd() {
        let mut st = AppState::default();
        // Historical stale group entry that was never seen live should not resurrect
        st.persisted
            .groups
            .insert("TT-PC-2::NeverSeenLegacy".into(), GroupId::Review);

        let snap = TernSnapshot {
            hosts: vec![HostInfo {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            }],
            sessions: vec![SessionInfo {
                id: 77,
                name: "Work".into(),
                host_id: 1,
                host_name: "TT-PC-2".into(),
                host_kind: "local".into(),
                host_state: "connected".into(),
                current: true,
                locked: false,
                busy: false,
                status: ItemStatus::None,
                tabs: vec![TabInfo {
                    id: 700,
                    pos: 1,
                    title: "shell".into(),
                    name: None,
                    cwd: Some(r"D:\Developer\proj".into()),
                    active: true,
                    busy: false,
                    icon: "terminal".into(),
                    has_agent: false,
                    status: ItemStatus::None,
                    panes: vec![],
                }],
                dormant: false,
            }],
            focused_pane: None,
            focused_tab: Some(700),
            focused_session: Some(77),
            theme_dark: true,
        };
        st.apply_snapshot(snap);
        st.move_session_to("TT-PC-2::Work", GroupId::Review, Some(1));

        // Now Tern removes the session after its last tab closes
        let empty_snap = TernSnapshot {
            hosts: vec![HostInfo {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            }],
            sessions: vec![],
            focused_pane: None,
            focused_tab: None,
            focused_session: None,
            theme_dark: true,
        };
        st.apply_snapshot(empty_snap);

        let all = st.all_sessions();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Work");
        assert!(all[0].dormant);
        assert_eq!(all[0].id, 0);
        assert!(all[0].tabs.is_empty());
        assert_eq!(st.saved_cwd("TT-PC-2::Work").as_deref(), Some(r"D:\Developer\proj"));

        let (grouped, _) = st.grouped_sessions("");
        assert_eq!(grouped[&GroupId::Review].len(), 1);
        assert_eq!(grouped[&GroupId::Review][0].skey, "TT-PC-2::Work");
    }

    #[test]
    fn remove_saved_session_prevents_inflight_resurrection() {
        let mut st = AppState::default();
        let snap = TernSnapshot {
            hosts: vec![HostInfo {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            }],
            sessions: vec![SessionInfo {
                id: 55,
                name: "TempSess".into(),
                host_id: 1,
                host_name: "TT-PC-2".into(),
                host_kind: "local".into(),
                host_state: "connected".into(),
                current: false,
                locked: false,
                busy: false,
                status: ItemStatus::None,
                tabs: vec![],
                dormant: false,
            }],
            focused_pane: None,
            focused_tab: None,
            focused_session: None,
            theme_dark: true,
        };
        st.apply_snapshot(snap.clone());
        assert!(st.persisted.saved_sessions.contains_key("TT-PC-2::TempSess"));

        st.remove_saved_session("TT-PC-2::TempSess");
        assert!(!st.persisted.saved_sessions.contains_key("TT-PC-2::TempSess"));

        // In-flight stale snapshot still containing TempSess arrives immediately after
        st.apply_snapshot(snap);
        assert!(!st.persisted.saved_sessions.contains_key("TT-PC-2::TempSess"));

        // Follow-up clean snapshot without TempSess arrives
        st.apply_snapshot(TernSnapshot::default());
        assert!(st.all_sessions().is_empty());
        assert!(!st.persisted.saved_sessions.contains_key("TT-PC-2::TempSess"));
    }

    #[test]
    fn rename_saved_session_migrates_metadata_without_phantom() {
        let mut st = AppState::default();
        let make_snap = |id: u64, name: &str| TernSnapshot {
            hosts: vec![HostInfo {
                id: 1,
                name: "TT-PC-2".into(),
                kind: "local".into(),
                address: None,
                state: "connected".into(),
                current: true,
                rtt_ms: None,
            }],
            sessions: vec![SessionInfo {
                id,
                name: name.into(),
                host_id: 1,
                host_name: "TT-PC-2".into(),
                host_kind: "local".into(),
                host_state: "connected".into(),
                current: true,
                locked: false,
                busy: false,
                status: ItemStatus::None,
                tabs: vec![],
                dormant: false,
            }],
            focused_pane: None,
            focused_tab: None,
            focused_session: Some(id),
            theme_dark: true,
        };
        st.apply_snapshot(make_snap(10, "KKAgent"));
        st.move_session_to("TT-PC-2::KKAgent", GroupId::Review, Some(1));

        st.rename_saved_session("TT-PC-2::KKAgent", "TT-PC-2::RenamedAgent", "RenamedAgent");
        st.apply_snapshot(make_snap(10, "RenamedAgent"));

        let all = st.all_sessions();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "RenamedAgent");
        assert!(!all[0].dormant);
        assert_eq!(st.persisted.groups.get("TT-PC-2::RenamedAgent"), Some(&GroupId::Review));
        assert_eq!(st.persisted.manual_groups.get("TT-PC-2::RenamedAgent"), Some(&true));
        assert!(!st.persisted.saved_sessions.contains_key("TT-PC-2::KKAgent"));
    }

    #[test]
    fn show_bots_in_sidebar_defaults_off_and_toggles_cleanly() {
        let def = PersistedState::default();
        assert!(!def.show_bots_in_sidebar);
        assert_eq!(def.effective_sidebar_tab(), SidebarTab::Sessions);

        let parsed: PersistedState = serde_json::from_str(r#"{"sidebar_tab":"bots"}"#).unwrap();
        assert!(!parsed.show_bots_in_sidebar);
        assert_eq!(parsed.effective_sidebar_tab(), SidebarTab::Sessions);

        let mut st = AppState::default();
        st.persisted.sidebar_tab = SidebarTab::Bots;
        st.bot_create_open = true;
        assert_eq!(st.persisted.effective_sidebar_tab(), SidebarTab::Sessions);

        st.toggle_show_bots_in_sidebar();
        assert!(st.persisted.show_bots_in_sidebar);
        assert_eq!(st.persisted.effective_sidebar_tab(), SidebarTab::Bots);

        st.toggle_show_bots_in_sidebar();
        assert!(!st.persisted.show_bots_in_sidebar);
        assert_eq!(st.persisted.sidebar_tab, SidebarTab::Sessions);
        assert_eq!(st.persisted.effective_sidebar_tab(), SidebarTab::Sessions);
        assert!(!st.bot_create_open);

        st.bots.needs_you_total = 1;
        assert!(!st.has_blinking_status());
        st.persisted.show_bots_in_sidebar = true;
        assert!(st.has_blinking_status());
    }

    #[test]
    fn bot_session_auto_detection_covers_prefixes_snapshot_and_cwd() {
        let mut st = AppState::default();
        let make_sess = |id: u64, host: &str, kind: &str, name: &str, pane_id: u64, cwd: Option<&str>| {
            SessionInfo {
                id,
                name: name.into(),
                host_id: 1,
                host_name: host.into(),
                host_kind: kind.into(),
                host_state: "connected".into(),
                current: false,
                locked: false,
                busy: false,
                status: ItemStatus::None,
                tabs: vec![TabInfo {
                    id: id * 10,
                    pos: 1,
                    title: "tab".into(),
                    name: None,
                    cwd: cwd.map(ToString::to_string),
                    active: true,
                    busy: false,
                    icon: "app-omp".into(),
                    has_agent: true,
                    status: ItemStatus::Working,
                    panes: vec![PaneInfo {
                        id: pane_id,
                        title: "pane".into(),
                        subtitle: None,
                        program: "omp".into(),
                        kind: "agent".into(),
                        cwd: cwd.map(ToString::to_string),
                        focused: false,
                        busy: true,
                        floating: false,
                        is_agent: true,
                        agent_kind: Some("omp".into()),
                        agent_state: Some("working".into()),
                        plan_pending: false,
                        unread: false,
                        alert: false,
                        icon: "app-omp".into(),
                        status: ItemStatus::Working,
                    }],
                }],
                dormant: false,
            }
        };

        let s_prefix_bot = make_sess(1, "TT-PC-2", "local", "bot:kkworkspace", 9001, None);
        let s_prefix_work = make_sess(2, "TT-PC-2", "local", "bot-work:orch", 9002, None);
        let s_prefix_orch = make_sess(3, "localdev2", "remote", "orch:r_a2b7afb4", 9003, None);
        let s_cwd = make_sess(
            4,
            "TT-PC-2",
            "local",
            "CustomWorker",
            9004,
            Some(r"C:\Users\thuan\.tern-bots\bots\kkworkspace"),
        );
        let s_snap_name = make_sess(5, "TT-PC-2", "local", "linked-chat", 9005, None);
        let s_snap_pane = make_sess(6, "localdev2", "remote", "worker-pane", 7777, None);
        let s_regular = make_sess(7, "TT-PC-2", "local", "KKAgent", 9007, Some(r"D:\Developer\KKAgent"));
        let s_ds_bot = make_sess(8, "agent1", "remote", "DS-Bot", 9008, Some("/home/user/ds"));

        let mut bots = BotsSnapshot::default();
        bots.bots.push(BotSummary {
            id: "b1".into(),
            slug: "b1".into(),
            name: "B1".into(),
            host_name: "TT-PC-2".into(),
            agent: "omp".into(),
            chats: vec![BotChatSummary {
                id: "c1".into(),
                bot_id: "b1".into(),
                kind: "home".into(),
                title: "Chat".into(),
                tern_session_name: Some("linked-chat".into()),
                tern_pane_id: None,
                ..Default::default()
            }],
            workers: vec![BotWorkerSummary {
                dispatch_id: "d1".into(),
                task_id: "t1".into(),
                title: "T1".into(),
                host_name: "localdev2".into(),
                agent: "omp".into(),
                status: "running".into(),
                tern_session_name: None,
                tern_pane_id: Some(7777),
                ..Default::default()
            }],
            ..Default::default()
        });
        st.apply_bots_snapshot(bots);

        assert!(st.is_bot_session(&s_prefix_bot));
        assert!(st.is_bot_session(&s_prefix_work));
        assert!(st.is_bot_session(&s_prefix_orch));
        assert!(st.is_bot_session(&s_cwd));
        assert!(st.is_bot_session(&s_snap_name));
        assert!(st.is_bot_session(&s_snap_pane));
        assert!(!st.is_bot_session(&s_regular));
        assert!(!st.is_bot_session(&s_ds_bot));
    }

    #[test]
    fn bot_session_manual_override_and_rename_remove_lifecycle() {
        let mut st = AppState::default();
        let snap = TernSnapshot {
            hosts: vec![
                HostInfo { id: 1, name: "TT-PC-2".into(), kind: "local".into(), state: "connected".into(), current: true, ..Default::default() },
                HostInfo { id: 2, name: "agent1".into(), kind: "remote".into(), state: "connected".into(), ..Default::default() },
            ],
            sessions: vec![
                SessionInfo { id: 10, name: "DS-Bot".into(), host_id: 2, host_name: "agent1".into(), host_kind: "remote".into(), host_state: "connected".into(), ..Default::default() },
                SessionInfo { id: 11, name: "bot:orch".into(), host_id: 1, host_name: "TT-PC-2".into(), host_kind: "local".into(), host_state: "connected".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        st.apply_snapshot(snap);

        assert!(!st.is_bot_session(&st.snapshot.sessions[0]));
        assert!(st.is_bot_session(&st.snapshot.sessions[1]));

        st.set_session_bot_override("agent1::DS-Bot", true);
        assert_eq!(st.persisted.session_bot_override.get("agent1::DS-Bot"), Some(&true));
        assert!(st.is_bot_session(&st.snapshot.sessions[0]));

        // Setting back to auto value removes redundant override entry
        st.set_session_bot_override("agent1::DS-Bot", false);
        assert!(!st.persisted.session_bot_override.contains_key("agent1::DS-Bot"));
        assert!(!st.is_bot_session(&st.snapshot.sessions[0]));

        // Manual override survives rename and clears on remove
        st.set_session_bot_override("agent1::DS-Bot", true);
        st.set_session_bot_override("TT-PC-2::bot:orch", false);
        assert!(!st.is_bot_session(&st.snapshot.sessions[1]));

        st.rename_saved_session("agent1::DS-Bot", "agent1::DS-Worker", "DS-Worker");
        assert!(!st.persisted.session_bot_override.contains_key("agent1::DS-Bot"));
        assert_eq!(st.persisted.session_bot_override.get("agent1::DS-Worker"), Some(&true));

        st.remove_saved_session("agent1::DS-Worker");
        assert!(!st.persisted.session_bot_override.contains_key("agent1::DS-Worker"));
    }

    #[test]
    fn partitioned_groups_splits_counts_and_respects_modes() {
        let mut st = AppState::default();
        st.apply_snapshot(make_demo_snapshot());
        apply_demo_groups(&mut st);
        st.apply_bots_snapshot(make_demo_bots_snapshot());

        // Defaults: Grouped mode, expand_group_bots collapsed by default
        assert_eq!(st.persisted.bot_session_mode, BotSessionMode::Grouped);
        assert!(!st.persisted.is_group_bots_expanded(GroupId::Doing));

        let parts = st.partitioned_groups("");
        let doing = &parts[&GroupId::Doing];
        assert_eq!(doing.regular.len(), 2);
        assert_eq!(doing.bots.len(), 2);
        assert_eq!(doing.regular_counts.total, 3);
        assert_eq!(doing.regular_counts.running, 2);
        assert_eq!(doing.regular_counts.waiting, 1);
        assert_eq!(doing.bot_counts.total, 2);
        assert_eq!(doing.bot_counts.running, 2);
        assert_eq!(doing.bot_counts.waiting, 0);

        let done = &parts[&GroupId::Done];
        assert_eq!(done.regular.len(), 1);
        assert_eq!(done.bots.len(), 1);
        assert_eq!(done.regular_counts.total, 1);
        assert_eq!(done.bot_counts.total, 1);

        let (reg_total, bot_total) = st.session_kind_counts();
        assert_eq!(reg_total, 5);
        assert_eq!(bot_total, 3);

        // Toggle expand bots in Doing
        st.toggle_group_bots_expanded(GroupId::Doing);
        assert!(st.persisted.is_group_bots_expanded(GroupId::Doing));

        // Hidden mode omits bots completely and hides bot-only groups when hide_empty=true
        st.move_session_to("vpsmain::edge-proxy", GroupId::Paused, Some(1));
        st.set_bot_session_mode(BotSessionMode::Hidden);
        st.persisted.hide_empty = true;
        let parts_hidden = st.partitioned_groups("");
        assert_eq!(parts_hidden[&GroupId::Doing].bots.len(), 0);
        assert_eq!(parts_hidden[&GroupId::Done].regular.len(), 0);
        assert_eq!(parts_hidden[&GroupId::Done].bots.len(), 0);
        assert!(st.is_group_hidden(GroupId::Done, parts_hidden[&GroupId::Done].visible_session_count()));

        // Mixed mode combines all back into regular + regular_counts
        st.set_bot_session_mode(BotSessionMode::Mixed);
        let parts_mixed = st.partitioned_groups("");
        assert_eq!(parts_mixed[&GroupId::Doing].regular.len(), 4);
        assert_eq!(parts_mixed[&GroupId::Doing].bots.len(), 0);
        assert_eq!(parts_mixed[&GroupId::Doing].regular_counts.total, 5);
    }

    #[test]
    fn step_session_moves_within_same_partition_when_grouped() {
        let mut st = AppState::default();
        st.apply_snapshot(make_demo_snapshot());
        apply_demo_groups(&mut st);

        // Arrange interleaved order in Doing: KKAgent (reg), bot:orch (bot), api-server (reg), orch:run_demo_1 (bot)
        st.persisted.session_order.insert("TT-PC-2::KKAgent".into(), 1.0);
        st.persisted.session_order.insert("TT-PC-2::bot:orch".into(), 2.0);
        st.persisted.session_order.insert("localdev2::api-server".into(), 3.0);
        st.persisted.session_order.insert("localdev2::orch:run_demo_1".into(), 4.0);

        // Moving KKAgent down by 1 in Grouped mode should put it after api-server, not just swap with bot:orch
        st.step_session("TT-PC-2::KKAgent", 1);
        let parts = st.partitioned_groups("");
        let reg_keys: Vec<&str> = parts[&GroupId::Doing]
            .regular
            .iter()
            .map(|s| s.skey.as_str())
            .collect();
        assert_eq!(reg_keys, vec!["localdev2::api-server", "TT-PC-2::KKAgent"]);

        // Stepping api-server up moves it back before KKAgent, and stepping bot:orch down swaps with orch:run_demo_1
        st.step_session("TT-PC-2::bot:orch", 1);
        let parts2 = st.partitioned_groups("");
        let bot_keys: Vec<&str> = parts2[&GroupId::Doing]
            .bots
            .iter()
            .map(|s| s.skey.as_str())
            .collect();
        assert_eq!(bot_keys, vec!["localdev2::orch:run_demo_1", "TT-PC-2::bot:orch"]);
    }

    #[test]
    fn automation_spec_roundtrip_and_formatting() {
        let cases = [
            ("cron", serde_json::json!({ "expr": "*/10 * * * *" }), "*/10 * * * *", "Mỗi 10 phút"),
            ("memory_upkeep", serde_json::json!({ "expr": "15 3 * * *" }), "15 3 * * *", "Hằng ngày 03:15"),
            ("interval", serde_json::json!({ "every": "20m" }), "20m", "mỗi 20m"),
            ("look_around", serde_json::json!({ "every": "15m" }), "15m", "mỗi 15m"),
            ("once", serde_json::json!({ "in": "45m" }), "45m", "sau 45m"),
            ("once", serde_json::json!({ "at_ms": 1_800_000_000_000i64 }), "at:1800000000000", "lúc 1800000000000"),
            ("tern_event", serde_json::json!({ "event": "command_finished" }), "command_finished", "event: command_finished"),
        ];
        for (kind, spec, expected_input, expected_display) in cases {
            let input = extract_trigger_spec_input(kind, &spec);
            assert_eq!(input, expected_input);
            let rebuilt = build_trigger_spec(kind, &input);
            assert_eq!(rebuilt, spec);
            assert_eq!(format_trigger_spec_display(kind, &spec), expected_display);
        }
    }

    #[test]
    fn cron_picker_roundtrip_and_human_descriptions() {
        let cases: [(&str, CronMode, Option<&str>, Option<&str>); 10] = [
            ("* * * * *", CronMode::EveryMinutes, Some("* * * * *"), Some("Mỗi phút")),
            ("*/15 * * * *", CronMode::EveryMinutes, Some("*/15 * * * *"), Some("Mỗi 15 phút")),
            ("0 * * * *", CronMode::Hourly, Some("0 * * * *"), Some("Mỗi giờ vào phút :00")),
            ("30 */4 * * *", CronMode::Hourly, Some("30 */4 * * *"), Some("Mỗi 4 giờ vào phút :30")),
            ("15 3 * * *", CronMode::Daily, Some("15 3 * * *"), Some("Hằng ngày 03:15")),
            ("0 9 * * 1-5", CronMode::Weekly, Some("0 9 * * 1-5"), Some("Thứ 2–6 09:00")),
            ("0 10 * * 0,6", CronMode::Weekly, Some("0 10 * * 0,6"), Some("Cuối tuần 10:00")),
            ("30 8 * * 1,3,5", CronMode::Weekly, Some("30 8 * * 1,3,5"), Some("T2, T4, T6 08:30")),
            ("0 9 15 * *", CronMode::Monthly, Some("0 9 15 * *"), Some("Ngày 15 hằng tháng 09:00")),
            ("0 9-17 * * 1-5", CronMode::Custom, None, None),
        ];
        for (expr, expected_mode, expected_expr, expected_human) in cases {
            let parsed = CronPickerState::from_cron_expr(expr);
            assert_eq!(parsed.mode, expected_mode, "expr={expr}");
            assert_eq!(parsed.to_cron_expr().as_deref(), expected_expr, "expr={expr}");
            assert_eq!(describe_cron_human(expr).as_deref(), expected_human, "expr={expr}");
        }

        // Sunday as 7 maps cleanly to index 0 (CN)
        let sun7 = CronPickerState::from_cron_expr("0 10 * * 6,7");
        assert_eq!(sun7.mode, CronMode::Weekly);
        assert_eq!(sun7.to_cron_expr().as_deref(), Some("0 10 * * 0,6"));
        assert_eq!(describe_cron_human("0 10 * * 6,7").as_deref(), Some("Cuối tuần 10:00"));

        // AppState picker mutations keep auto_form_spec synchronized
        let mut st = AppState::default();
        st.open_create_automation(Some("TT-PC-2/orch"));
        assert_eq!(st.auto_cron_picker.mode, CronMode::EveryMinutes);
        assert_eq!(st.auto_form_spec.text, "*/15 * * * *");

        st.set_cron_mode(CronMode::Daily);
        st.apply_cron_time_preset(8, 30);
        assert_eq!(st.auto_form_spec.text, "30 8 * * *");
        st.step_cron_hour(-1);
        st.step_cron_minute(5);
        assert_eq!(st.auto_form_spec.text, "35 7 * * *");

        st.set_cron_mode(CronMode::Weekly);
        st.set_cron_weekdays([false, true, false, false, false, false, false]);
        assert_eq!(st.auto_form_spec.text, "35 7 * * 1");
        // Cannot deselect the very last selected weekday
        st.toggle_cron_weekday(1);
        assert_eq!(st.auto_form_spec.text, "35 7 * * 1");

        st.set_cron_mode(CronMode::Monthly);
        st.set_cron_day_of_month(15);
        assert_eq!(st.auto_form_spec.text, "35 7 15 * *");
    }

    #[test]
    fn automation_form_validation_rejects_bad_inputs() {
        assert!(validate_automation_form("   ", "cron", "*/15 * * * *").is_err());
        assert!(validate_automation_form("Ok", "cron", "*/15 * *").is_err());
        assert!(validate_automation_form("Ok", "cron", "bad a b c d").is_err());
        assert!(validate_automation_form("Ok", "interval", "0m").is_err());
        assert!(validate_automation_form("Ok", "interval", "-5m").is_err());
        assert!(validate_automation_form("Ok", "once", "abc").is_err());
        assert!(validate_automation_form("Ok", "tern_event", "  ").is_err());

        assert!(validate_automation_form("Cron", "cron", "0 2 * * 1-5").is_ok());
        assert!(validate_automation_form("Every", "interval", "2h").is_ok());
        assert!(validate_automation_form("Once", "once", "at:1800000000000").is_ok());
        assert!(validate_automation_form("Ev", "tern_event", "agent_finished").is_ok());
    }

    #[test]
    fn automation_create_edit_and_bot_filtering_in_demo_mode() {
        let mut st = AppState::default();
        st.demo_mode = true;
        st.apply_bots_snapshot(make_demo_bots_snapshot());

        assert_eq!(st.automations_for_bot("TT-PC-2/orch").len(), 2);
        assert_eq!(st.automations_for_bot("tt-pc-2/orch").len(), 2);
        assert_eq!(st.automations_for_bot("TT-PC-2/reviewer").len(), 1);

        // Create new automation scoped to Reviewer
        st.open_create_automation(Some("TT-PC-2/reviewer"));
        assert_eq!(st.auto_form_mode, Some(AutoFormMode::Create));
        assert_eq!(st.auto_form_bot_ref, "TT-PC-2/reviewer");

        // Validation error keeps form open
        assert!(!st.submit_automation_form());
        assert!(st.auto_form_error.is_some());
        assert!(st.auto_form_mode.is_some());

        st.set_auto_form_kind("interval");
        assert_eq!(st.auto_form_spec.text, "15m");
        st.auto_form_name = TextEdit::new("PR Check");
        st.auto_form_spec = TextEdit::new("30m");
        st.auto_form_prompt = TextEdit::new("Review open PRs\nand summarize risks");
        st.auto_form_chat_mode = "new".into();
        assert!(st.submit_automation_form());
        assert!(st.auto_form_mode.is_none());
        assert_eq!(st.automations_for_bot("TT-PC-2/reviewer").len(), 2);

        let created = st.automations_for_bot("TT-PC-2/reviewer")[0].clone();
        assert_eq!(created.name, "PR Check");
        assert_eq!(created.trigger_kind, "interval");
        assert_eq!(created.trigger_spec, serde_json::json!({ "every": "30m" }));
        assert_eq!(created.target_chat_mode, "new");

        // Edit the newly created automation
        st.open_edit_automation(&created);
        assert!(matches!(
            st.auto_form_mode,
            Some(AutoFormMode::Edit { ref automation_id, .. }) if automation_id == &created.id
        ));
        st.auto_form_name = TextEdit::new("PR Check Daily");
        st.set_auto_form_kind("cron");
        st.auto_form_spec = TextEdit::new("0 9 * * *");
        st.auto_form_chat_mode = "home".into();
        assert!(st.submit_automation_form());
        assert!(st.auto_form_mode.is_none());

        let updated = st
            .bots
            .automations
            .iter()
            .find(|a| a.id == created.id)
            .unwrap();
        assert_eq!(updated.name, "PR Check Daily");
        assert_eq!(updated.trigger_kind, "cron");
        assert_eq!(updated.trigger_spec, serde_json::json!({ "expr": "0 9 * * *" }));
        assert_eq!(updated.target_chat_mode, "home");
    }
}
