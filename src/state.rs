use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rune::TextEdit;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
}

#[derive(Clone, Debug)]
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
    pub ipc_rx: Option<std::sync::mpsc::Receiver<crate::protocol::BridgeToApp>>,
    pub outbound: Option<OutboundFn>,
    pub dock_refresh: Option<DockRefreshFn>,
    pub focus_tern: Option<FocusTernFn>,
    pub screen_origin: Option<ScreenOriginFn>,
    pub dock_ui_sync: Option<DockUiSyncFn>,
    pub on_snapshot_diag: Option<SnapshotDiagFn>,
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
            ipc_rx: None,
            outbound: None,
            dock_refresh: None,
            focus_tern: None,
            screen_origin: None,
            dock_ui_sync: None,
            on_snapshot_diag: None,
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
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(json) = serde_json::to_string_pretty(&self.persisted) else {
            return;
        };
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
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
        self.emit_chrome_summary();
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

    pub fn grouped_sessions(
        &self,
        query: &str,
    ) -> (HashMap<GroupId, Vec<OrderedSession>>, HashMap<GroupId, GroupCounts>) {
        let q = query.trim().to_lowercase();
        let mut by_group: HashMap<GroupId, Vec<OrderedSession>> = HashMap::new();
        let mut counts: HashMap<GroupId, GroupCounts> = HashMap::new();
        for g in GroupId::ALL {
            by_group.insert(g, Vec::new());
            counts.insert(
                g,
                GroupCounts {
                    total: 0,
                    running: 0,
                    idle: 0,
                    unread: 0,
                    waiting: 0,
                    marked: 0,
                },
            );
        }

        for s in &self.all_sessions() {
            let skey = s.skey();
            let group = self.persisted.groups.get(&skey).copied().unwrap_or(GroupId::Todo);
            if let Some(gc) = counts.get_mut(&group) {
                for t in &s.tabs {
                    if self.persisted.marked_tabs.get(&t.id.to_string()).copied().unwrap_or(false) {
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

            if !q.is_empty() && !session_matches_query(s, &q) {
                continue;
            }

            let pane_count = s.tabs.iter().map(|t| t.panes.len()).sum();
            by_group.get_mut(&group).unwrap().push(OrderedSession {
                info: s.clone(),
                skey,
                group,
                pos: 0,
                pane_count,
            });
        }

        for g in GroupId::ALL {
            let list = by_group.get_mut(&g).unwrap();
            list.sort_by(|a, b| {
                let oa = self.persisted.session_order.get(&a.skey).copied().unwrap_or(f64::MAX);
                let ob = self.persisted.session_order.get(&b.skey).copied().unwrap_or(f64::MAX);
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

        (by_group, counts)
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
        let Some(cur_idx) = list.iter().position(|s| s.skey == skey) else {
            return;
        };
        let new_idx = (cur_idx as isize + delta).clamp(0, list.len().saturating_sub(1) as isize) as usize;
        if new_idx == cur_idx {
            return;
        }
        self.move_session_to(skey, group, Some(new_idx + 1));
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
        let (by_group, _) = self.grouped_sessions("");
        let mut any = false;
        for g in GroupId::ALL {
            let list = &by_group[&g];
            if list.is_empty() {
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
        if !fold {
            self.persisted.fold_sessions.clear();
            self.persisted.fold_tabs.clear();
        }
        self.save();
    }

    pub fn collect_attention(&self) -> OverviewAttention {
        let mut waiting = Vec::new();
        let mut unread = Vec::new();
        let mut marked = Vec::new();

        for s in &self.snapshot.sessions {
            let skey = s.skey();
            let stage = self.persisted.groups.get(&skey).copied().unwrap_or(GroupId::Todo);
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
                        }),
                        _ => {}
                    }
                }
            }
        }

        OverviewAttention { waiting, unread, marked }
    }

    pub fn has_blinking_status(&self) -> bool {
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
            "{}:{}:{}:{}:{}:{}:{}",
            self.persisted.visible,
            cur_group.id_str(),
            working_count,
            waiting_count,
            unread_count,
            total_agents,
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
        HostInfo { id: 1, name: "TT-PC-2".into(), kind: "local".into(), state: "connected".into(), current: true, rtt_ms: None },
        HostInfo { id: 2, name: "localdev2".into(), kind: "remote".into(), state: "connected".into(), current: false, rtt_ms: Some(12.0) },
        HostInfo { id: 3, name: "vpsmain".into(), kind: "remote".into(), state: "connected".into(), current: false, rtt_ms: Some(38.0) },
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
    state.persisted.groups.insert("TT-PC-2::KKworkspace".into(), GroupId::Review);
    state.persisted.groups.insert("vpsmain::edge-proxy".into(), GroupId::Done);
    state.persisted.manual_groups.insert("TT-PC-2::KKworkspace".into(), true);
    state.persisted.manual_groups.insert("vpsmain::edge-proxy".into(), true);
    state.persisted.marked_tabs.insert("1003".into(), true);
    let _ = HashSet::<u64>::new();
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
}
