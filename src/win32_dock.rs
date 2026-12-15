use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::protocol::{DockMode, Side, StageInsets};

pub type VisibilityFn = Arc<dyn Fn(bool) + Send + Sync>;
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;
pub type InsetsFn = Arc<dyn Fn(StageInsets) + Send + Sync>;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct DockCallbacks {
    pub on_visibility: Option<VisibilityFn>,
    pub on_ui_wake: Option<WakeFn>,
    pub on_insets: Option<InsetsFn>,
}

#[derive(Clone, Debug)]
pub struct DockConfig {
    pub visible: bool,
    pub side: Side,
    pub dock_mode: DockMode,
    pub width_px: u32,
    pub insets: StageInsets,
    pub window_key: String,
    pub expected_title: Option<String>,
    pub active_pane: Option<u64>,
    pub insets_measured: bool,
    pub resizing_active: bool,
    pub last_insets_client: Option<(i32, i32, u32)>,
    pub resize_guard_trips: u64,
    pub tern_hwnd: isize,
    pub sidebar_hwnd: isize,
    pub tern_pid: u32,
    pub hook_thread_id: u32,
    pub search_active: bool,
    pub demo_standalone: bool,
    pub last_rect: Option<PixelRect>,
    pub last_owner: Option<isize>,
    pub last_shown: Option<bool>,
    pub needs_owner_sync: bool,
    pub needs_zorder_raise: bool,
    pub diag_dir: Option<PathBuf>,
    pub diag_path: Option<PathBuf>,
    pub last_diag_json: String,
    pub snapshot_sessions: usize,
    pub last_error: Option<String>,
}

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            visible: true,
            side: Side::Left,
            dock_mode: DockMode::Inside,
            width_px: 340,
            insets: StageInsets {
                top: 44.0,
                bottom: 34.0,
                gap: 4.0,
                rail_left: 0.0,
                scale: 1.0,
                viewport_w: 1920.0,
                viewport_h: 1080.0,
            },
            window_key: String::new(),
            expected_title: None,
            active_pane: None,
            insets_measured: false,
            resizing_active: false,
            last_insets_client: None,
            resize_guard_trips: 0,
            tern_hwnd: 0,
            sidebar_hwnd: 0,
            tern_pid: 0,
            hook_thread_id: 0,
            search_active: false,
            demo_standalone: false,
            last_rect: None,
            last_owner: None,
            last_shown: None,
            needs_owner_sync: false,
            needs_zorder_raise: false,
            diag_dir: None,
            diag_path: None,
            last_diag_json: String::new(),
            snapshot_sessions: 0,
            last_error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub fn insets_approx_eq(a: &StageInsets, b: &StageInsets) -> bool {
    (a.top - b.top).abs() <= 0.5
        && (a.bottom - b.bottom).abs() <= 0.5
        && (a.gap - b.gap).abs() <= 0.5
        && (a.rail_left - b.rail_left).abs() <= 0.5
        && (a.viewport_w - b.viewport_w).abs() <= 0.5
        && (a.viewport_h - b.viewport_h).abs() <= 0.5
        && (a.scale - b.scale).abs() <= 0.005
}

pub fn sanitize_window_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn diag_filename_for_window(window_key: &str) -> String {
    let san = sanitize_window_key(window_key);
    if san.is_empty() {
        "dock_diag.json".to_string()
    } else {
        format!("dock_diag_{san}.json")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeDecision {
    Allow,
    Cooldown(Duration),
}

#[derive(Debug, Default)]
pub struct ResizeGuard {
    history: VecDeque<(Instant, PixelRect)>,
    cooldown_until: Option<Instant>,
    pub trips: u64,
}

impl ResizeGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_and_record(&mut self, now: Instant, target: PixelRect) -> ResizeDecision {
        if let Some(until) = self.cooldown_until {
            if now < until {
                return ResizeDecision::Cooldown(until.saturating_duration_since(now));
            }
            self.cooldown_until = None;
        }
        while let Some((ts, _)) = self.history.front() {
            if now.saturating_duration_since(*ts) > Duration::from_millis(300) {
                self.history.pop_front();
            } else {
                break;
            }
        }
        if self.history.back().is_some_and(|(_, r)| *r == target) {
            return ResizeDecision::Allow;
        }
        if self.history.len() >= 16 {
            self.history.pop_front();
        }
        self.history.push_back((now, target));

        if self.history.len() >= 4 {
            let tail_start = self.history.len().saturating_sub(5);
            let mut distinct: Vec<PixelRect> = Vec::with_capacity(3);
            for (_, r) in self.history.iter().skip(tail_start) {
                if !distinct.contains(r) {
                    distinct.push(*r);
                    if distinct.len() > 2 {
                        break;
                    }
                }
            }
            if distinct.len() == 2 {
                let cooldown = Duration::from_millis(150);
                self.cooldown_until = Some(now + cooldown);
                self.trips += 1;
                self.history.clear();
                return ResizeDecision::Cooldown(cooldown);
            }
        }
        ResizeDecision::Allow
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StencilCandidate {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub client_w: i32,
    pub client_h: i32,
}

pub fn select_tern_window(
    candidates: &[StencilCandidate],
    target_pid: Option<u32>,
    claimed_hwnds: &HashSet<isize>,
    window_key: &str,
    expected_title: Option<&str>,
    expected_client: Option<(i32, i32)>,
) -> Option<(isize, u32)> {
    let pid_matches: Vec<&StencilCandidate> = match target_pid.filter(|&p| p > 0) {
        Some(pid) => candidates.iter().filter(|c| c.pid == pid).collect(),
        None => Vec::new(),
    };
    let pool: Vec<&StencilCandidate> = if !pid_matches.is_empty() {
        pid_matches
    } else {
        candidates.iter().collect()
    };
    if pool.is_empty() {
        return None;
    }
    let unclaimed: Vec<&StencilCandidate> = pool
        .iter()
        .copied()
        .filter(|c| !claimed_hwnds.contains(&c.hwnd))
        .collect();
    let chosen = if !unclaimed.is_empty() {
        unclaimed
    } else if !window_key.is_empty() {
        return None;
    } else {
        pool
    };
    let exp_title = expected_title.map(str::trim).filter(|t| !t.is_empty());
    let mut best = chosen[0];
    let mut best_score = i32::MIN;
    for cand in chosen {
        let mut score = 0i32;
        if let Some(t) = exp_title {
            if cand.title == t {
                score += 4;
            } else if !cand.title.is_empty()
                && (cand.title.contains(t) || t.contains(&cand.title))
            {
                score += 2;
            }
        }
        if let Some((ew, eh)) = expected_client
            && ew > 0
            && eh > 0
            && (cand.client_w - ew).abs() <= 6
            && (cand.client_h - eh).abs() <= 6
        {
            score += 3;
        }
        if score > best_score {
            best_score = score;
            best = cand;
        }
    }
    Some((best.hwnd, best.pid))
}

pub fn atomic_replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_ext = match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{ext}.tmp.{}.{seq}", std::process::id()),
        _ => format!("tmp.{}.{seq}", std::process::id()),
    };
    let tmp = path.with_extension(tmp_ext);
    if let Err(err) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    #[cfg(windows)]
    {
        if let Err(err) = win32::move_file_replace(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

pub fn cursor_screen_x() -> Option<i32> {
    #[cfg(windows)]
    {
        win32::cursor_screen_x()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn compute_dock_rect_from_client(
    client_x: i32,
    client_y: i32,
    client_w: i32,
    client_h: i32,
    work_area: Option<PixelRect>,
    side: Side,
    mode: DockMode,
    width_px: u32,
    insets: &StageInsets,
    scale_override: Option<f32>,
) -> Option<PixelRect> {
    if client_w <= 0 || client_h <= 0 || mode == DockMode::Floating {
        return None;
    }
    let scale = scale_override
        .filter(|s| s.is_finite() && *s > 0.25)
        .unwrap_or_else(|| if insets.scale > 0.25 { insets.scale } else { 1.0 });

    let top = (insets.top * scale).round() as i32;
    let bottom = (insets.bottom * scale).round() as i32;
    let gap = (insets.gap.max(0.0) * scale).round() as i32;
    let rail_left = (insets.rail_left.max(0.0) * scale).round() as i32;
    let w_total = (width_px as f32 * scale).round() as i32;

    match mode {
        DockMode::Inside => {
            let h = (client_h - top - bottom).max(120);
            let w = (w_total - gap).max(120);
            let x = match side {
                Side::Left => client_x + rail_left + gap,
                Side::Right => client_x + client_w - w_total,
            };
            let y = client_y + top;
            Some(PixelRect { x, y, w, h })
        }
        DockMode::Beside => {
            let mut x = match side {
                Side::Left => client_x - w_total,
                Side::Right => client_x + client_w,
            };
            let mut y = client_y;
            let mut h = client_h.max(160);
            let w = w_total.max(180);
            if let Some(wa) = work_area {
                x = x.clamp(wa.x, (wa.x + wa.w - w).max(wa.x));
                y = y.clamp(wa.y, (wa.y + wa.h - h).max(wa.y));
                h = h.min(wa.h);
            }
            Some(PixelRect { x, y, w, h })
        }
        DockMode::Floating => None,
    }
}

#[derive(Clone)]
pub struct DockController {
    pub cfg: Arc<Mutex<DockConfig>>,
    callbacks: Arc<Mutex<DockCallbacks>>,
    sync_pending: Arc<AtomicBool>,
    insets_refresh_inflight: Arc<AtomicBool>,
    last_insets_refresh: Arc<Mutex<Option<Instant>>>,
}

impl DockController {
    pub fn new(demo_standalone: bool) -> Self {
        let mut cfg = DockConfig::default();
        cfg.demo_standalone = demo_standalone;
        Self {
            cfg: Arc::new(Mutex::new(cfg)),
            callbacks: Arc::new(Mutex::new(DockCallbacks::default())),
            sync_pending: Arc::new(AtomicBool::new(false)),
            insets_refresh_inflight: Arc::new(AtomicBool::new(false)),
            last_insets_refresh: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_visibility_callback(&self, cb: VisibilityFn) {
        if let Ok(mut cbs) = self.callbacks.lock() {
            cbs.on_visibility = Some(cb);
        }
    }

    pub fn set_ui_wake_callback(&self, cb: WakeFn) {
        if let Ok(mut cbs) = self.callbacks.lock() {
            cbs.on_ui_wake = Some(cb);
        }
    }

    pub fn set_insets_callback(&self, cb: InsetsFn) {
        if let Ok(mut cbs) = self.callbacks.lock() {
            cbs.on_insets = Some(cb);
        }
    }

    pub fn set_window_key(&self, key: &str) {
        if let Ok(mut c) = self.cfg.lock() {
            c.window_key = key.to_string();
            if let Some(dir) = &c.diag_dir {
                c.diag_path = Some(dir.join(diag_filename_for_window(&c.window_key)));
            }
        }
    }

    pub fn set_diag_dir(&self, dir: &Path) {
        if let Ok(mut c) = self.cfg.lock() {
            c.diag_dir = Some(dir.to_path_buf());
            c.diag_path = Some(dir.join(diag_filename_for_window(&c.window_key)));
        }
    }

    pub fn set_window_hints(
        &self,
        window_key: Option<&str>,
        active_pane: Option<u64>,
        title: Option<&str>,
    ) {
        let mut should_sync = false;
        if let Ok(mut c) = self.cfg.lock() {
            if let Some(k) = window_key
                && c.window_key != k
            {
                c.window_key = k.to_string();
                if let Some(dir) = &c.diag_dir {
                    c.diag_path = Some(dir.join(diag_filename_for_window(&c.window_key)));
                }
            }
            if let Some(p) = active_pane {
                c.active_pane = Some(p);
            }
            if let Some(t) = title {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    c.expected_title = Some(trimmed.to_string());
                }
            }
            if c.tern_hwnd == 0 && !c.demo_standalone {
                should_sync = true;
            }
        }
        if should_sync {
            self.request_sync();
        }
    }

    pub fn set_resizing_active(&self, active: bool) {
        if let Ok(mut c) = self.cfg.lock() {
            c.resizing_active = active;
        }
    }

    pub fn has_measured_insets(&self) -> bool {
        self.cfg.lock().ok().is_some_and(|c| c.insets_measured)
    }

    pub fn needs_tern_bind(&self) -> bool {
        self.cfg
            .lock()
            .ok()
            .is_some_and(|c| !c.demo_standalone && c.tern_hwnd == 0)
    }

    pub fn trigger_insets_refresh_async(&self, force: bool) {
        #[cfg(windows)]
        win32::trigger_insets_refresh_async(
            &self.cfg,
            &self.callbacks,
            &self.insets_refresh_inflight,
            &self.last_insets_refresh,
            force,
        );
        #[cfg(not(windows))]
        let _ = force;
    }

    pub fn note_snapshot_sessions(&self, count: usize) {
        if let Ok(mut c) = self.cfg.lock() {
            c.snapshot_sessions = count;
        }
        #[cfg(windows)]
        win32::flush_diag(&self.cfg);
    }

    pub fn note_error(&self, err: impl Into<String>) {
        if let Ok(mut c) = self.cfg.lock() {
            c.last_error = Some(err.into());
        }
        #[cfg(windows)]
        win32::flush_diag(&self.cfg);
    }

    pub fn compute_initial_rect(&self) -> Option<(PixelRect, f32)> {
        #[cfg(windows)]
        {
            win32::compute_initial_rect(&self.cfg)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn update_dock_state(
        &self,
        visible: bool,
        side: Side,
        dock_mode: DockMode,
        width_px: u32,
        insets: StageInsets,
    ) {
        let should_sync = if let Ok(mut c) = self.cfg.lock() {
            let insets_changed = !insets_approx_eq(&c.insets, &insets);
            let geom_changed = c.dock_mode != dock_mode
                || c.side != side
                || c.width_px != width_px
                || insets_changed;
            let vis_changed = c.visible != visible;
            if geom_changed {
                c.last_rect = None;
            }
            if c.dock_mode != dock_mode {
                c.needs_owner_sync = true;
            }
            if visible && !c.visible {
                c.needs_zorder_raise = true;
            }
            c.visible = visible;
            c.side = side;
            c.dock_mode = dock_mode;
            c.width_px = width_px;
            if insets_changed {
                c.insets = insets;
            }
            geom_changed
                || vis_changed
                || c.last_rect.is_none()
                || c.last_shown.is_none()
                || c.tern_hwnd == 0
        } else {
            false
        };
        if should_sync {
            self.request_sync();
        }
    }

    pub fn update_from_state(&self, visible: bool, side: Side, dock_mode: DockMode, width_px: u32) {
        let should_sync = if let Ok(mut c) = self.cfg.lock() {
            let geom_changed = c.dock_mode != dock_mode || c.side != side || c.width_px != width_px;
            let vis_changed = c.visible != visible;
            if geom_changed {
                c.last_rect = None;
            }
            if c.dock_mode != dock_mode {
                c.needs_owner_sync = true;
            }
            if visible && !c.visible {
                c.needs_zorder_raise = true;
            }
            c.visible = visible;
            c.side = side;
            c.dock_mode = dock_mode;
            c.width_px = width_px;
            geom_changed || vis_changed || c.last_rect.is_none() || c.last_shown.is_none()
        } else {
            false
        };
        if should_sync {
            self.request_sync();
        }
    }

    pub fn request_sync(&self) {
        #[cfg(windows)]
        win32::post_sync(&self.cfg, &self.callbacks, &self.sync_pending);
    }

    pub fn attach_sidebar_hwnd(&self, sidebar_hwnd: isize) {
        #[cfg(windows)]
        win32::attach_sidebar_hwnd(
            &self.cfg,
            &self.callbacks,
            &self.sync_pending,
            &self.insets_refresh_inflight,
            &self.last_insets_refresh,
            sidebar_hwnd,
        );
        #[cfg(not(windows))]
        let _ = sidebar_hwnd;
    }

    pub fn sync_owner_and_zorder_on_ui_thread(&self) {
        #[cfg(windows)]
        win32::sync_owner_and_zorder_on_ui_thread(&self.cfg);
    }

    pub fn init_for_tern(&self, parent_pid: Option<u32>, active_pane: Option<u64>) {
        #[cfg(windows)]
        win32::init_for_tern(
            &self.cfg,
            &self.callbacks,
            &self.sync_pending,
            &self.insets_refresh_inflight,
            &self.last_insets_refresh,
            parent_pid,
            active_pane,
        );
        #[cfg(not(windows))]
        let _ = (parent_pid, active_pane);
    }

    pub fn set_search_active(&self, active: bool) {
        #[cfg(windows)]
        win32::set_search_active(&self.cfg, active);
        #[cfg(not(windows))]
        let _ = active;
    }

    pub fn return_focus_to_tern(&self) {
        #[cfg(windows)]
        win32::return_focus_to_tern(&self.cfg);
    }

    pub fn tern_screen_origin(&self) -> Option<(i32, i32, f32)> {
        #[cfg(windows)]
        return win32::tern_screen_origin(&self.cfg);
        #[cfg(not(windows))]
        None
    }
}

pub fn init_dpi_awareness() {
    #[cfg(windows)]
    win32::init_dpi_awareness();
}

pub fn spawn_parent_watchdog(parent_pid: Option<u32>, on_exit: Box<dyn FnOnce() + Send>) {
    #[cfg(windows)]
    win32::spawn_parent_watchdog(parent_pid, on_exit);
    #[cfg(not(windows))]
    let _ = (parent_pid, on_exit);
}

#[cfg(windows)]
mod win32 {
    use std::collections::HashSet;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE,
        WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
        EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_MINIMIZEEND,
        EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EnumWindows, GW_OWNER, GWL_EXSTYLE,
        GWLP_HWNDPARENT, GetClassNameW, GetClientRect, GetCursorPos, GetMessageW, GetWindow,
        GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, HWND_TOP,
        IsIconic, IsWindow, IsWindowVisible, MSG, OBJID_WINDOW, PostThreadMessageW,
        SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, TranslateMessage,
        WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_USER, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::BOOL;

    use super::{
        DockCallbacks, DockConfig, PixelRect, ResizeDecision, ResizeGuard, StencilCandidate,
        atomic_replace_file, compute_dock_rect_from_client, select_tern_window,
    };
    use crate::protocol::{DockMode, Side, StageInsets};

    const WM_SYNC_DOCK: u32 = WM_USER + 1;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    const SIDEBAR_WINDOW_TITLE: &str = "Tern Kanban Sidebar";
    const INSETS_REFRESH_MIN_INTERVAL: Duration = Duration::from_millis(400);

    struct HookShared {
        cfg: Arc<Mutex<DockConfig>>,
        callbacks: Arc<Mutex<DockCallbacks>>,
        sync_pending: Arc<AtomicBool>,
        resize_guard: Mutex<ResizeGuard>,
        cooldown_timer_active: AtomicBool,
        insets_refresh_inflight: Arc<AtomicBool>,
        last_insets_refresh: Arc<Mutex<Option<Instant>>>,
    }

    static HOOK_SHARED: OnceLock<HookShared> = OnceLock::new();

    pub fn move_file_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
        let mut src_w: Vec<u16> = src.as_os_str().encode_wide().collect();
        src_w.push(0);
        let mut dst_w: Vec<u16> = dst.as_os_str().encode_wide().collect();
        dst_w.push(0);
        // SAFETY: Both buffers are null-terminated UTF-16 paths valid across MoveFileExW.
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    pub fn cursor_screen_x() -> Option<i32> {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: Stack-allocated POINT passed to GetCursorPos.
        let ok = unsafe { GetCursorPos(&mut pt) };
        if ok != 0 { Some(pt.x) } else { None }
    }

    pub fn init_dpi_awareness() {
        // SAFETY: Process-wide DPI awareness setup; failure is harmless if already set by runtime.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
    }

    pub fn resolve_parent_pid(explicit: Option<u32>) -> Option<u32> {
        if explicit.is_some_and(|p| p > 0) {
            return explicit;
        }
        // SAFETY: Snapshot current processes to discover parent PID.
        unsafe {
            let cur = GetCurrentProcessId();
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap == -1isize as _ {
                return None;
            }
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut found = None;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    if pe.th32ProcessID == cur {
                        if pe.th32ParentProcessID > 0 {
                            found = Some(pe.th32ParentProcessID);
                        }
                        break;
                    }
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            found
        }
    }

    struct EnumWindowsState {
        exclude_sidebar_hwnd: isize,
        candidates: Vec<StencilCandidate>,
        claimed_hwnds: HashSet<isize>,
    }

    fn read_window_class(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        // SAFETY: Stack buffer passed to GetClassNameW for a live top-level HWND.
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..len as usize])
        }
    }

    fn read_window_text(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        // SAFETY: Stack buffer passed to GetWindowTextW for a live top-level HWND.
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..len as usize])
        }
    }

    fn is_stencil_window(hwnd: HWND) -> bool {
        // SAFETY: Checking live window visibility and class name.
        unsafe { IsWindowVisible(hwnd) != 0 && read_window_class(hwnd) == "StencilWindow" }
    }

    unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam points to a valid EnumWindowsState struct on the caller's stack.
        let state = unsafe { &mut *(lparam as *mut EnumWindowsState) };
        // SAFETY: Inspecting enumerated top-level HWND properties.
        unsafe {
            let hwnd_val = hwnd as isize;
            if IsWindow(hwnd) == 0 {
                return 1;
            }
            let cls = read_window_class(hwnd);
            if cls == "StencilWindow" {
                if IsWindowVisible(hwnd) == 0 {
                    return 1;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                let mut cr: RECT = std::mem::zeroed();
                let (cw, ch) = if GetClientRect(hwnd, &mut cr) != 0 {
                    (cr.right - cr.left, cr.bottom - cr.top)
                } else {
                    (0, 0)
                };
                state.candidates.push(StencilCandidate {
                    hwnd: hwnd_val,
                    pid,
                    title: read_window_text(hwnd),
                    client_w: cw,
                    client_h: ch,
                });
            } else if hwnd_val != state.exclude_sidebar_hwnd
                && read_window_text(hwnd) == SIDEBAR_WINDOW_TITLE
            {
                let owner = GetWindow(hwnd, GW_OWNER) as isize;
                if owner != 0 {
                    state.claimed_hwnds.insert(owner);
                }
            }
            1
        }
    }

    fn enumerate_stencil_and_claimed(
        exclude_sidebar_hwnd: isize,
    ) -> (Vec<StencilCandidate>, HashSet<isize>) {
        let mut state = EnumWindowsState {
            exclude_sidebar_hwnd,
            candidates: Vec::new(),
            claimed_hwnds: HashSet::new(),
        };
        // SAFETY: EnumWindows synchronously invokes enum_windows_cb with &mut state.
        unsafe {
            EnumWindows(Some(enum_windows_cb), (&raw mut state) as LPARAM);
        }
        (state.candidates, state.claimed_hwnds)
    }

    fn find_tern_window_for_cfg(snap: &DockConfig) -> Option<(isize, u32)> {
        let target_pid = resolve_parent_pid(Some(snap.tern_pid).filter(|&p| p > 0));
        let (candidates, claimed) = enumerate_stencil_and_claimed(snap.sidebar_hwnd);
        let expected_client = if snap.insets_measured && snap.insets.viewport_w > 0.0 {
            let sc = if snap.insets.scale > 0.25 {
                snap.insets.scale
            } else {
                1.0
            };
            Some((
                (snap.insets.viewport_w * sc).round() as i32,
                (snap.insets.viewport_h * sc).round() as i32,
            ))
        } else {
            None
        };
        select_tern_window(
            &candidates,
            target_pid,
            &claimed,
            &snap.window_key,
            snap.expected_title.as_deref(),
            expected_client,
        )
    }

    fn query_tern_target_rect(
        tern: HWND,
        side: Side,
        mode: DockMode,
        width_px: u32,
        insets: &StageInsets,
    ) -> Option<(PixelRect, POINT, RECT, f32)> {
        if tern.is_null() {
            return None;
        }
        // SAFETY: Querying client geometry, screen origin, DPI, and monitor work area of Tern's HWND.
        unsafe {
            if IsWindow(tern) == 0 {
                return None;
            }
            let mut cr: RECT = std::mem::zeroed();
            let mut pt = POINT { x: 0, y: 0 };
            if GetClientRect(tern, &mut cr) == 0 || ClientToScreen(tern, &mut pt) == 0 {
                return None;
            }
            let dpi = GetDpiForWindow(tern);
            let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            let hmon = MonitorFromWindow(tern, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let wa = if GetMonitorInfoW(hmon, &mut mi) != 0 {
                Some(PixelRect {
                    x: mi.rcWork.left,
                    y: mi.rcWork.top,
                    w: mi.rcWork.right - mi.rcWork.left,
                    h: mi.rcWork.bottom - mi.rcWork.top,
                })
            } else {
                None
            };
            let target = compute_dock_rect_from_client(
                pt.x,
                pt.y,
                cr.right - cr.left,
                cr.bottom - cr.top,
                wa,
                side,
                mode,
                width_px,
                insets,
                Some(scale),
            )?;
            Some((target, pt, cr, scale))
        }
    }

    pub fn compute_initial_rect(cfg: &Arc<Mutex<DockConfig>>) -> Option<(PixelRect, f32)> {
        let snap = cfg.lock().ok()?.clone();
        let tern = snap.tern_hwnd as HWND;
        let (target, _, _, scale) = query_tern_target_rect(
            tern,
            snap.side,
            snap.dock_mode,
            snap.width_px,
            &snap.insets,
        )?;
        Some((target, scale))
    }

    pub fn flush_diag(cfg: &Arc<Mutex<DockConfig>>) {
        let snap = {
            let Ok(c) = cfg.lock() else {
                return;
            };
            if c.diag_path.is_none() || c.demo_standalone {
                return;
            }
            c.clone()
        };
        let Some(path) = snap.diag_path else {
            return;
        };
        let sidebar = snap.sidebar_hwnd as HWND;
        let tern = snap.tern_hwnd as HWND;
        // SAFETY: Querying live read-only window state for diagnostics JSON.
        let (is_visible, owner_hwnd, actual_rect, tern_visible, tern_client, dpi_scale) = unsafe {
            let vis = !sidebar.is_null() && IsWindow(sidebar) != 0 && IsWindowVisible(sidebar) != 0;
            let owner = if !sidebar.is_null() && IsWindow(sidebar) != 0 {
                GetWindow(sidebar, GW_OWNER) as isize
            } else {
                0
            };
            let mut wr: RECT = std::mem::zeroed();
            let actual = if !sidebar.is_null() && IsWindow(sidebar) != 0 && GetWindowRect(sidebar, &mut wr) != 0 {
                Some([wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top])
            } else {
                None
            };
            let t_vis = !tern.is_null()
                && IsWindow(tern) != 0
                && IsWindowVisible(tern) != 0
                && IsIconic(tern) == 0;
            let mut t_cr: RECT = std::mem::zeroed();
            let mut t_pt = POINT { x: 0, y: 0 };
            let t_client = if !tern.is_null()
                && IsWindow(tern) != 0
                && GetClientRect(tern, &mut t_cr) != 0
                && ClientToScreen(tern, &mut t_pt) != 0
            {
                Some([t_pt.x, t_pt.y, t_cr.right - t_cr.left, t_cr.bottom - t_cr.top])
            } else {
                None
            };
            let dpi = if !tern.is_null() && IsWindow(tern) != 0 {
                GetDpiForWindow(tern)
            } else {
                96
            };
            let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            (vis, owner, actual, t_vis, t_client, scale)
        };

        let target_arr = snap.last_rect.map(|r| [r.x, r.y, r.w, r.h]);
        let val = json!({
            "window_key": snap.window_key,
            "tern_hwnd": format!("0x{:x}", snap.tern_hwnd),
            "sidebar_hwnd": format!("0x{:x}", snap.sidebar_hwnd),
            "owner_hwnd": format!("0x{:x}", owner_hwnd),
            "tern_pid": snap.tern_pid,
            "is_visible": is_visible,
            "tern_visible": tern_visible,
            "visible_wanted": snap.visible,
            "dock_mode": format!("{:?}", snap.dock_mode),
            "side": format!("{:?}", snap.side),
            "width_px": snap.width_px,
            "dpi_scale": dpi_scale,
            "insets_measured": snap.insets_measured,
            "resize_guard_trips": snap.resize_guard_trips,
            "tern_client": tern_client,
            "target_rect": target_arr,
            "actual_rect": actual_rect,
            "snapshot_sessions": snap.snapshot_sessions,
            "last_error": snap.last_error,
        });
        let Ok(pretty) = serde_json::to_string_pretty(&val) else {
            return;
        };
        let changed = if let Ok(mut c) = cfg.lock() {
            if c.last_diag_json == pretty {
                false
            } else {
                c.last_diag_json = pretty.clone();
                true
            }
        } else {
            false
        };
        if changed {
            let _ = atomic_replace_file(&path, pretty.as_bytes());
        }
    }

    pub fn init_for_tern(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        sync_pending: &Arc<AtomicBool>,
        insets_refresh_inflight: &Arc<AtomicBool>,
        last_insets_refresh: &Arc<Mutex<Option<Instant>>>,
        parent_pid: Option<u32>,
        active_pane: Option<u64>,
    ) {
        let ppid = resolve_parent_pid(parent_pid);
        let (window_key, eff_active_pane) = if let Ok(mut c) = cfg.lock() {
            if let Some(pid) = ppid
                && c.tern_pid == 0
            {
                c.tern_pid = pid;
            }
            if active_pane.is_some() {
                c.active_pane = active_pane;
            }
            (c.window_key.clone(), c.active_pane)
        } else {
            (String::new(), active_pane)
        };
        let insets = query_tern_insets(eff_active_pane, &window_key);
        let snap_for_find = if let Ok(mut c) = cfg.lock() {
            if let Some(ref ins) = insets {
                c.insets = ins.clone();
                c.insets_measured = true;
                let sc = if ins.scale > 0.25 { ins.scale } else { 1.0 };
                c.last_insets_client = Some((
                    (ins.viewport_w * sc).round() as i32,
                    (ins.viewport_h * sc).round() as i32,
                    (sc * 100.0).round() as u32,
                ));
            }
            c.clone()
        } else {
            return;
        };
        let found = find_tern_window_for_cfg(&snap_for_find);
        if let Ok(mut c) = cfg.lock() {
            if let Some((hwnd, pid)) = found {
                c.tern_hwnd = hwnd;
                c.tern_pid = if pid != 0 { pid } else { ppid.unwrap_or(0) };
            } else if let Some(pid) = ppid {
                c.tern_pid = pid;
            }
        }
        ensure_hook_thread(
            cfg,
            callbacks,
            sync_pending,
            insets_refresh_inflight,
            last_insets_refresh,
        );
    }

    pub fn attach_sidebar_hwnd(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        sync_pending: &Arc<AtomicBool>,
        insets_refresh_inflight: &Arc<AtomicBool>,
        last_insets_refresh: &Arc<Mutex<Option<Instant>>>,
        sidebar_hwnd: isize,
    ) {
        if sidebar_hwnd == 0 {
            return;
        }
        let pre_snap = {
            let Ok(mut c) = cfg.lock() else {
                return;
            };
            c.sidebar_hwnd = sidebar_hwnd;
            c.clone()
        };
        let found = if pre_snap.tern_hwnd == 0 && !pre_snap.demo_standalone {
            find_tern_window_for_cfg(&pre_snap)
        } else {
            None
        };
        let mut snap = {
            let Ok(mut c) = cfg.lock() else {
                return;
            };
            if let Some((hwnd, pid)) = found {
                c.tern_hwnd = hwnd;
                if c.tern_pid == 0 && pid != 0 {
                    c.tern_pid = pid;
                }
            }
            c.clone()
        };

        // Apply Win11 rounded corners so the island matches Tern's card radius.
        // SAFETY: sidebar_hwnd is a valid live window handle owned by the calling UI thread.
        unsafe {
            let corner_pref: u32 = DWMWCP_ROUND as u32;
            let _ = DwmSetWindowAttribute(
                sidebar_hwnd as HWND,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&raw const corner_pref).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }

        if snap.demo_standalone {
            return;
        }

        let sidebar = sidebar_hwnd as HWND;
        let tern = snap.tern_hwnd as HWND;
        // SAFETY: Runs on the Rune UI thread during `on_window` right before `open_on_cpu()` shows the window.
        unsafe {
            let want_owner =
                if snap.dock_mode != DockMode::Floating && snap.tern_hwnd != 0 && IsWindow(tern) != 0 {
                    snap.tern_hwnd
                } else {
                    0
                };
            SetWindowLongPtrW(sidebar, GWLP_HWNDPARENT, want_owner);
            snap.last_owner = Some(want_owner);

            if snap.dock_mode != DockMode::Floating && !tern.is_null() && IsWindow(tern) != 0 {
                if let Some((target, _, _, _)) = query_tern_target_rect(
                    tern,
                    snap.side,
                    snap.dock_mode,
                    snap.width_px,
                    &snap.insets,
                ) {
                    SetWindowPos(
                        sidebar,
                        HWND_TOP,
                        target.x,
                        target.y,
                        target.w,
                        target.h,
                        SWP_NOACTIVATE,
                    );
                    snap.last_rect = Some(target);
                }
            }
        }

        let need_post_sync = if let Ok(mut c) = cfg.lock() {
            c.last_owner = snap.last_owner;
            c.last_rect = snap.last_rect;
            c.last_shown = Some(true);
            c.needs_owner_sync = false;
            c.needs_zorder_raise = c.visible;
            !c.visible || c.tern_hwnd == 0
        } else {
            false
        };
        ensure_hook_thread(
            cfg,
            callbacks,
            sync_pending,
            insets_refresh_inflight,
            last_insets_refresh,
        );
        if need_post_sync {
            post_sync(cfg, callbacks, sync_pending);
        }
        flush_diag(cfg);
    }

    pub fn sync_owner_and_zorder_on_ui_thread(cfg: &Arc<Mutex<DockConfig>>) {
        let snap = {
            let Ok(c) = cfg.lock() else {
                return;
            };
            if c.demo_standalone || c.sidebar_hwnd == 0 {
                return;
            }
            c.clone()
        };
        let sidebar = snap.sidebar_hwnd as HWND;
        // SAFETY: Inspects window validity and applies owner/Z-order solely from the owning UI thread.
        unsafe {
            if IsWindow(sidebar) == 0 {
                return;
            }
            let mut tern_hwnd = snap.tern_hwnd;
            let mut tern_pid = snap.tern_pid;
            if tern_hwnd == 0 || IsWindow(tern_hwnd as HWND) == 0 {
                if let Some((hwnd, pid)) = find_tern_window_for_cfg(&snap) {
                    tern_hwnd = hwnd;
                    if pid != 0 {
                        tern_pid = pid;
                    }
                } else {
                    tern_hwnd = 0;
                }
            }
            let tern = tern_hwnd as HWND;
            let want_owner =
                if snap.dock_mode != DockMode::Floating && tern_hwnd != 0 && IsWindow(tern) != 0 {
                    tern_hwnd
                } else {
                    0
                };

            let mut new_last_owner = snap.last_owner;
            let mut raise_z = snap.needs_zorder_raise;
            if snap.needs_owner_sync || snap.last_owner != Some(want_owner) {
                SetWindowLongPtrW(sidebar, GWLP_HWNDPARENT, want_owner);
                new_last_owner = Some(want_owner);
                raise_z = true;
            }
            if raise_z && IsWindowVisible(sidebar) != 0 {
                SetWindowPos(
                    sidebar,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
                raise_z = false;
            }

            if let Ok(mut c) = cfg.lock() {
                c.tern_hwnd = tern_hwnd;
                c.tern_pid = tern_pid;
                c.last_owner = new_last_owner;
                c.needs_owner_sync = false;
                c.needs_zorder_raise = raise_z;
            }
        }
        flush_diag(cfg);
    }

    pub fn post_sync(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        sync_pending: &Arc<AtomicBool>,
    ) {
        let tid = cfg.lock().ok().map(|c| c.hook_thread_id).unwrap_or(0);
        if tid != 0 {
            if !sync_pending.swap(true, Ordering::AcqRel) {
                // SAFETY: Posting coalesced WM_SYNC_DOCK to our own WinEventHook thread.
                let ok = unsafe { PostThreadMessageW(tid, WM_SYNC_DOCK, 0, 0) };
                if ok == 0 {
                    sync_pending.store(false, Ordering::Release);
                }
            }
        } else {
            apply_dock_sync(cfg, callbacks, sync_pending);
        }
    }

    pub fn set_search_active(cfg: &Arc<Mutex<DockConfig>>, active: bool) {
        let (sidebar_hwnd, tern_hwnd) = {
            let Ok(mut c) = cfg.lock() else {
                return;
            };
            if c.demo_standalone {
                return;
            }
            c.search_active = active;
            (c.sidebar_hwnd, c.tern_hwnd)
        };
        if sidebar_hwnd == 0 {
            return;
        }
        // SAFETY: Toggle WS_EX_NOACTIVATE on our own sidebar HWND so search typing receives focus.
        unsafe {
            let hwnd = sidebar_hwnd as HWND;
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let next = if active {
                (ex & !WS_EX_NOACTIVATE) | WS_EX_TOOLWINDOW
            } else {
                ex | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
            };
            if next != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next as isize);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            if active {
                let _ = SetForegroundWindow(hwnd);
            } else if tern_hwnd != 0 && IsWindow(tern_hwnd as HWND) != 0 {
                let _ = SetForegroundWindow(tern_hwnd as HWND);
            }
        }
    }

    pub fn return_focus_to_tern(cfg: &Arc<Mutex<DockConfig>>) {
        let (tern_hwnd, demo, search) = cfg
            .lock()
            .ok()
            .map(|c| (c.tern_hwnd, c.demo_standalone, c.search_active))
            .unwrap_or((0, false, false));
        if demo || search || tern_hwnd == 0 {
            return;
        }
        // SAFETY: Returns foreground focus to Tern's HWND so typing always lands in the terminal.
        unsafe {
            if IsWindow(tern_hwnd as HWND) != 0 {
                let _ = SetForegroundWindow(tern_hwnd as HWND);
            }
        }
    }

    pub fn tern_screen_origin(cfg: &Arc<Mutex<DockConfig>>) -> Option<(i32, i32, f32)> {
        let tern_hwnd = cfg.lock().ok()?.tern_hwnd;
        if tern_hwnd == 0 {
            return None;
        }
        // SAFETY: Query client origin and DPI of Tern's live window.
        unsafe {
            let hwnd = tern_hwnd as HWND;
            if IsWindow(hwnd) == 0 {
                return None;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if ClientToScreen(hwnd, &mut pt) == 0 {
                return None;
            }
            let dpi = GetDpiForWindow(hwnd);
            let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            Some((pt.x, pt.y, scale))
        }
    }

    pub fn trigger_insets_refresh_async(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        inflight: &Arc<AtomicBool>,
        last_refresh: &Arc<Mutex<Option<Instant>>>,
        force: bool,
    ) {
        let (active_pane, window_key, skip) = {
            let Ok(c) = cfg.lock() else {
                return;
            };
            (
                c.active_pane,
                c.window_key.clone(),
                c.demo_standalone || c.resizing_active,
            )
        };
        if skip {
            return;
        }
        if !force
            && let Ok(last) = last_refresh.lock()
            && last.is_some_and(|ts| ts.elapsed() < INSETS_REFRESH_MIN_INTERVAL)
        {
            return;
        }
        if inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Ok(mut last) = last_refresh.lock() {
            *last = Some(Instant::now());
        }
        let cfg_c = cfg.clone();
        let cb_c = callbacks.clone();
        let inf_c = inflight.clone();
        std::thread::Builder::new()
            .name("tern-insets-query".into())
            .spawn(move || {
                let res = query_tern_insets(active_pane, &window_key);
                if let Some(ins) = res {
                    if let Ok(mut c) = cfg_c.lock() {
                        c.insets_measured = true;
                        let sc = if ins.scale > 0.25 { ins.scale } else { 1.0 };
                        c.last_insets_client = Some((
                            (ins.viewport_w * sc).round() as i32,
                            (ins.viewport_h * sc).round() as i32,
                            (sc * 100.0).round() as u32,
                        ));
                    }
                    flush_diag(&cfg_c);
                    let cb = cb_c.lock().ok().and_then(|cbs| cbs.on_insets.clone());
                    if let Some(f) = cb {
                        f(ins);
                    }
                }
                inf_c.store(false, Ordering::Release);
            })
            .ok();
    }

    fn apply_dock_sync(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        sync_pending: &Arc<AtomicBool>,
    ) {
        sync_pending.store(false, Ordering::Release);
        let snap = {
            let Ok(c) = cfg.lock() else {
                return;
            };
            if c.demo_standalone || c.sidebar_hwnd == 0 {
                return;
            }
            c.clone()
        };
        let sidebar = snap.sidebar_hwnd as HWND;
        let mut tern_hwnd = snap.tern_hwnd;
        let mut tern_pid = snap.tern_pid;

        let mut vis_event: Option<bool> = None;
        let mut wake_ui = false;
        let mut owner_needs_sync = snap.needs_owner_sync;
        let mut zorder_needs_raise = snap.needs_zorder_raise;
        let mut next_rect = snap.last_rect;
        let mut next_shown = snap.last_shown;
        let mut next_insets_client = snap.last_insets_client;
        let mut next_guard_trips = snap.resize_guard_trips;
        let mut need_insets_refresh = false;
        let mut cooldown_wait: Option<Duration> = None;

        // SAFETY: Read-only Win32 checks + async SetWindowPos across threads (never calls ShowWindow/GWLP_HWNDPARENT from hook thread).
        unsafe {
            if IsWindow(sidebar) == 0 {
                return;
            }
            if tern_hwnd == 0 || IsWindow(tern_hwnd as HWND) == 0 {
                if let Some((hwnd, pid)) = find_tern_window_for_cfg(&snap) {
                    tern_hwnd = hwnd;
                    if pid != 0 {
                        tern_pid = pid;
                    }
                    owner_needs_sync = true;
                    wake_ui = true;
                } else {
                    tern_hwnd = 0;
                }
            }

            let tern = tern_hwnd as HWND;
            let tern_ok = tern_hwnd != 0 && IsWindow(tern) != 0;
            let want_owner = if snap.dock_mode != DockMode::Floating && tern_ok {
                tern_hwnd
            } else {
                0
            };
            if snap.last_owner != Some(want_owner) {
                owner_needs_sync = true;
                wake_ui = true;
            }

            let tern_visible = tern_ok && IsWindowVisible(tern) != 0 && IsIconic(tern) == 0;
            let should_show = snap.visible && (snap.dock_mode == DockMode::Floating || tern_visible);

            if next_shown != Some(should_show) {
                next_shown = Some(should_show);
                vis_event = Some(should_show);
                if should_show {
                    zorder_needs_raise = true;
                }
            }

            if should_show && snap.dock_mode != DockMode::Floating && tern_ok {
                if let Some((target, _, cr, scale)) = query_tern_target_rect(
                    tern,
                    snap.side,
                    snap.dock_mode,
                    snap.width_px,
                    &snap.insets,
                ) {
                    let client_key = (
                        cr.right - cr.left,
                        cr.bottom - cr.top,
                        (scale * 100.0).round() as u32,
                    );
                    if next_insets_client != Some(client_key) && !snap.resizing_active {
                        next_insets_client = Some(client_key);
                        need_insets_refresh = true;
                    }
                    let mut cur_wr: RECT = std::mem::zeroed();
                    let actual = if GetWindowRect(sidebar, &mut cur_wr) != 0 {
                        Some(PixelRect {
                            x: cur_wr.left,
                            y: cur_wr.top,
                            w: cur_wr.right - cur_wr.left,
                            h: cur_wr.bottom - cur_wr.top,
                        })
                    } else {
                        None
                    };
                    if actual == Some(target) {
                        next_rect = Some(target);
                    } else if next_rect != Some(target) || vis_event == Some(true) {
                        let decision = if let Some(shared) = HOOK_SHARED.get() {
                            if let Ok(mut guard) = shared.resize_guard.lock() {
                                let d = guard.check_and_record(Instant::now(), target);
                                next_guard_trips = guard.trips;
                                d
                            } else {
                                ResizeDecision::Allow
                            }
                        } else {
                            ResizeDecision::Allow
                        };
                        match decision {
                            ResizeDecision::Allow => {
                                SetWindowPos(
                                    sidebar,
                                    ptr::null_mut(),
                                    target.x,
                                    target.y,
                                    target.w,
                                    target.h,
                                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS,
                                );
                                next_rect = Some(target);
                            }
                            ResizeDecision::Cooldown(wait) => {
                                cooldown_wait = Some(wait);
                            }
                        }
                    }
                }
            }
        }

        if let Ok(mut c) = cfg.lock() {
            c.tern_hwnd = tern_hwnd;
            c.tern_pid = tern_pid;
            c.last_rect = next_rect;
            c.last_shown = next_shown;
            c.needs_owner_sync = owner_needs_sync;
            c.needs_zorder_raise = zorder_needs_raise;
            c.last_insets_client = next_insets_client;
            c.resize_guard_trips = next_guard_trips;
        }
        flush_diag(cfg);

        if need_insets_refresh && let Some(shared) = HOOK_SHARED.get() {
            trigger_insets_refresh_async(
                &shared.cfg,
                &shared.callbacks,
                &shared.insets_refresh_inflight,
                &shared.last_insets_refresh,
                false,
            );
        }

        if let Some(wait) = cooldown_wait
            && let Some(shared) = HOOK_SHARED.get()
            && !shared.cooldown_timer_active.swap(true, Ordering::AcqRel)
        {
            std::thread::Builder::new()
                .name("win32-dock-cooldown".into())
                .spawn(move || {
                    std::thread::sleep(wait);
                    if let Some(sh) = HOOK_SHARED.get() {
                        sh.cooldown_timer_active.store(false, Ordering::Release);
                        post_sync(&sh.cfg, &sh.callbacks, &sh.sync_pending);
                    }
                })
                .ok();
        }

        if let Some(show) = vis_event {
            let cb = callbacks.lock().ok().and_then(|cbs| cbs.on_visibility.clone());
            if let Some(f) = cb {
                f(show);
            }
        } else if wake_ui {
            let cb = callbacks.lock().ok().and_then(|cbs| cbs.on_ui_wake.clone());
            if let Some(f) = cb {
                f();
            }
        }
    }

    unsafe fn sync_hooks(
        want_pid: u32,
        hooked_pid: &mut u32,
        hook_sys: &mut HWINEVENTHOOK,
        hook_obj: &mut HWINEVENTHOOK,
    ) {
        if want_pid == 0 || want_pid == *hooked_pid {
            return;
        }
        if !(*hook_sys).is_null() {
            // SAFETY: Unhooking previously registered WinEvent hook on this hook thread.
            unsafe {
                UnhookWinEvent(*hook_sys);
            }
            *hook_sys = ptr::null_mut();
        }
        if !(*hook_obj).is_null() {
            // SAFETY: Unhooking previously registered WinEvent hook on this hook thread.
            unsafe {
                UnhookWinEvent(*hook_obj);
            }
            *hook_obj = ptr::null_mut();
        }
        // SAFETY: Registering out-of-context WinEvent hooks scoped strictly to non-zero want_pid.
        unsafe {
            *hook_sys = SetWinEventHook(
                EVENT_SYSTEM_MOVESIZEEND,
                EVENT_SYSTEM_MINIMIZEEND,
                ptr::null_mut(),
                Some(win_event_cb),
                want_pid,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            *hook_obj = SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_LOCATIONCHANGE,
                ptr::null_mut(),
                Some(win_event_cb),
                want_pid,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
        }
        *hooked_pid = want_pid;
    }

    fn ensure_hook_thread(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        sync_pending: &Arc<AtomicBool>,
        insets_refresh_inflight: &Arc<AtomicBool>,
        last_insets_refresh: &Arc<Mutex<Option<Instant>>>,
    ) {
        let already = cfg.lock().ok().map(|c| c.hook_thread_id != 0).unwrap_or(true);
        if already {
            return;
        }
        if HOOK_SHARED
            .set(HookShared {
                cfg: cfg.clone(),
                callbacks: callbacks.clone(),
                sync_pending: sync_pending.clone(),
                resize_guard: Mutex::new(ResizeGuard::new()),
                cooldown_timer_active: AtomicBool::new(false),
                insets_refresh_inflight: insets_refresh_inflight.clone(),
                last_insets_refresh: last_insets_refresh.clone(),
            })
            .is_err()
        {
            return;
        }
        let cfg_clone = cfg.clone();
        let cb_clone = callbacks.clone();
        let pending_clone = sync_pending.clone();
        std::thread::Builder::new()
            .name("win32-dock-hook".into())
            .spawn(move || {
                // SAFETY: Dedicated thread pumping a Win32 message loop for WINEVENT_OUTOFCONTEXT.
                unsafe {
                    let tid = GetCurrentThreadId();
                    let initial_pid = {
                        let Ok(mut c) = cfg_clone.lock() else {
                            return;
                        };
                        c.hook_thread_id = tid;
                        c.tern_pid
                    };
                    let mut hooked_pid = 0u32;
                    let mut hook_sys: HWINEVENTHOOK = ptr::null_mut();
                    let mut hook_obj: HWINEVENTHOOK = ptr::null_mut();

                    sync_hooks(initial_pid, &mut hooked_pid, &mut hook_sys, &mut hook_obj);
                    apply_dock_sync(&cfg_clone, &cb_clone, &pending_clone);
                    let post_init_pid = cfg_clone.lock().ok().map(|c| c.tern_pid).unwrap_or(0);
                    sync_hooks(post_init_pid, &mut hooked_pid, &mut hook_sys, &mut hook_obj);

                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                        if msg.message == WM_SYNC_DOCK {
                            apply_dock_sync(&cfg_clone, &cb_clone, &pending_clone);
                            let want_pid = cfg_clone.lock().ok().map(|c| c.tern_pid).unwrap_or(0);
                            sync_hooks(want_pid, &mut hooked_pid, &mut hook_sys, &mut hook_obj);
                        } else if msg.message == WM_QUIT {
                            break;
                        }
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    if !hook_sys.is_null() {
                        UnhookWinEvent(hook_sys);
                    }
                    if !hook_obj.is_null() {
                        UnhookWinEvent(hook_obj);
                    }
                }
            })
            .ok();
    }

    unsafe extern "system" fn win_event_cb(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        id_child: i32,
        _event_thread: u32,
        _event_ms: u32,
    ) {
        if id_object != OBJID_WINDOW || id_child != CHILDID_SELF as i32 {
            return;
        }
        let Some(shared) = HOOK_SHARED.get() else {
            return;
        };
        let tern_hwnd = shared.cfg.lock().ok().map(|c| c.tern_hwnd).unwrap_or(0);
        if tern_hwnd == 0 {
            if matches!(
                event,
                EVENT_OBJECT_SHOW | EVENT_OBJECT_LOCATIONCHANGE | EVENT_SYSTEM_MOVESIZEEND
            ) && is_stencil_window(hwnd)
            {
                post_sync(&shared.cfg, &shared.callbacks, &shared.sync_pending);
            }
            return;
        }
        if hwnd as isize != tern_hwnd {
            return;
        }
        match event {
            EVENT_OBJECT_LOCATIONCHANGE
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MINIMIZEEND
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_HIDE => {
                post_sync(&shared.cfg, &shared.callbacks, &shared.sync_pending);
            }
            EVENT_SYSTEM_MOVESIZEEND => {
                post_sync(&shared.cfg, &shared.callbacks, &shared.sync_pending);
                // SAFETY: Inspecting client rect and DPI of live Tern HWND.
                let cur_client = unsafe {
                    let mut cr: RECT = std::mem::zeroed();
                    if IsWindow(hwnd) != 0 && GetClientRect(hwnd, &mut cr) != 0 {
                        let dpi = GetDpiForWindow(hwnd);
                        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
                        Some((
                            cr.right - cr.left,
                            cr.bottom - cr.top,
                            (scale * 100.0).round() as u32,
                        ))
                    } else {
                        None
                    }
                };
                let changed = if let (Some(cur), Ok(mut c)) = (cur_client, shared.cfg.lock()) {
                    if c.last_insets_client != Some(cur) && !c.resizing_active {
                        c.last_insets_client = Some(cur);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    trigger_insets_refresh_async(
                        &shared.cfg,
                        &shared.callbacks,
                        &shared.insets_refresh_inflight,
                        &shared.last_insets_refresh,
                        false,
                    );
                }
            }
            EVENT_OBJECT_DESTROY => {
                // SAFETY: Verify the tracked HWND was actually destroyed before clearing dock binding.
                let destroyed = unsafe { IsWindow(hwnd) == 0 };
                if !destroyed {
                    return;
                }
                let mut hide_cb = false;
                if let Ok(mut c) = shared.cfg.lock()
                    && c.tern_hwnd == hwnd as isize
                {
                    c.tern_hwnd = 0;
                    c.last_rect = None;
                    c.last_owner = None;
                    c.last_shown = Some(false);
                    c.needs_owner_sync = true;
                    hide_cb = true;
                }
                if hide_cb {
                    flush_diag(&shared.cfg);
                    let cb = shared
                        .callbacks
                        .lock()
                        .ok()
                        .and_then(|cbs| cbs.on_visibility.clone());
                    if let Some(f) = cb {
                        f(false);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn spawn_parent_watchdog(parent_pid: Option<u32>, on_exit: Box<dyn FnOnce() + Send>) {
        let Some(pid) = resolve_parent_pid(parent_pid) else {
            return;
        };
        std::thread::Builder::new()
            .name("tern-parent-watchdog".into())
            .spawn(move || {
                // SAFETY: OpenProcess(SYNCHRONIZE) + WaitForSingleObject waits cleanly with 0% CPU.
                unsafe {
                    let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
                    if handle.is_null() {
                        return;
                    }
                    WaitForSingleObject(handle, INFINITE);
                    CloseHandle(handle);
                }
                on_exit();
                std::thread::sleep(std::time::Duration::from_millis(400));
                std::process::exit(0);
            })
            .ok();
    }

    pub fn query_tern_insets(active_pane: Option<u64>, window_key: &str) -> Option<StageInsets> {
        let tern_bin = std::env::var("TERN_EXE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| {
            let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
            let cand = format!("{local}\\Programs\\Tern\\tern.com");
            if std::path::Path::new(&cand).exists() {
                cand
            } else {
                "tern.com".to_string()
            }
        });
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        let mut cmd = Command::new(&tern_bin);
        cmd.args([
            "ctl",
            "dump",
            "main#panel > div.tn-stage, nav#tabbar, footer#widgetbar, aside#sidebar",
        ])
        .creation_flags(CREATE_NO_WINDOW);
        let pane_sock = super::resolve_pane_socket(
            std::env::var("TERN_PANE_SOCKET").ok().as_deref(),
            std::env::var("TERN_DAEMON_SOCKET").ok().as_deref(),
            &user,
        );
        cmd.env("TERN_PANE_SOCKET", pane_sock);
        if !window_key.is_empty() {
            cmd.env("TERN_WINDOW_KEY", window_key);
        }
        if let Some(p) = active_pane {
            cmd.env("TERN_PANE", p.to_string());
        }
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let val: Value = serde_json::from_slice(&out.stdout).ok()?;
        super::parse_tern_insets_json(&val)
    }
}

/// Resolves the Tern IPC pipe/socket path, treating empty `TERN_PANE_SOCKET` values
/// (such as `""` injected by `tern.process.spawn`) as unset.
pub fn resolve_pane_socket(
    pane_sock: Option<&str>,
    daemon_sock: Option<&str>,
    user: &str,
) -> String {
    pane_sock
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| daemon_sock.map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| format!(r"\\.\pipe\tern-{user}"))
}

pub fn parse_tern_insets_json(val: &serde_json::Value) -> Option<StageInsets> {
    let vp = val.get("header")?.get("viewport")?;
    let vw = vp.get("width")?.as_f64()? as f32;
    let vh = vp.get("height")?.as_f64()? as f32;
    let scale = vp
        .get("deviceScaleFactor")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(1.0) as f32;

    let mut insets = StageInsets {
        top: 44.0,
        bottom: 34.0,
        gap: 4.0,
        rail_left: 0.0,
        scale,
        viewport_w: vw,
        viewport_h: vh,
    };
    let mut saw_footer = false;
    let mut stage_bottom: Option<f32> = None;
    if let Some(elems) = val.get("elements").and_then(serde_json::Value::as_array) {
        for el in elems {
            let path = el.get("path").and_then(serde_json::Value::as_str).unwrap_or("");
            let vis = el.get("visible").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let Some(rect) = el.get("rect").and_then(serde_json::Value::as_array) else {
                continue;
            };
            if rect.len() != 4 {
                continue;
            }
            let x = rect[0].as_f64().unwrap_or(0.0) as f32;
            let y = rect[1].as_f64().unwrap_or(0.0) as f32;
            let w = rect[2].as_f64().unwrap_or(0.0) as f32;
            let h = rect[3].as_f64().unwrap_or(0.0) as f32;
            if path.contains("div.tn-stage") && vis {
                // Match Tern's native island header top (div.tn-stage.y + 4px outer card padding).
                insets.top = y.max(0.0) + 4.0;
                // Ignore large x offsets when `dock_space` CSS has already shifted div.tn-stage.
                insets.gap = if (0.0..=16.0).contains(&x) { x } else { 4.0 };
                stage_bottom = Some((vh - (y + h)).max(0.0));
            } else if path.contains("footer#widgetbar") && vis && h > 0.0 {
                saw_footer = true;
                insets.bottom = (vh - y).max(0.0);
            } else if path.contains("aside#sidebar") && vis && w > 0.0 {
                insets.rail_left = insets.rail_left.max(x + w);
            } else if path.contains("nav#tabbar")
                && vis
                && x <= 4.0
                && w > 0.0
                && w < vw * 0.5
                && h > vh * 0.5
            {
                insets.rail_left = insets.rail_left.max(x + w);
            }
        }
    }
    if !saw_footer && let Some(b) = stage_bottom {
        insets.bottom = b;
    }
    Some(insets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_left_and_right_geometry_matches_tern_2560x1392() {
        let insets = StageInsets {
            top: 40.0,
            bottom: 30.0,
            gap: 4.0,
            rail_left: 0.0,
            scale: 1.0,
            viewport_w: 2560.0,
            viewport_h: 1392.0,
        };
        let left = compute_dock_rect_from_client(
            0,
            0,
            2560,
            1392,
            None,
            Side::Left,
            DockMode::Inside,
            340,
            &insets,
            Some(1.0),
        )
        .unwrap();
        assert_eq!(left, PixelRect { x: 4, y: 40, w: 336, h: 1322 });

        let right = compute_dock_rect_from_client(
            0,
            0,
            2560,
            1392,
            None,
            Side::Right,
            DockMode::Inside,
            340,
            &insets,
            Some(1.0),
        )
        .unwrap();
        assert_eq!(right, PixelRect { x: 2220, y: 40, w: 336, h: 1322 });
    }

    #[test]
    fn inside_hidpi_scaling_computes_physical_pixels() {
        let insets = StageInsets {
            top: 40.0,
            bottom: 30.0,
            gap: 4.0,
            rail_left: 0.0,
            scale: 1.5,
            viewport_w: 1920.0,
            viewport_h: 1080.0,
        };
        let r = compute_dock_rect_from_client(
            100,
            50,
            2880,
            1620,
            None,
            Side::Left,
            DockMode::Inside,
            300,
            &insets,
            Some(1.5),
        )
        .unwrap();
        assert_eq!(r, PixelRect { x: 106, y: 110, w: 444, h: 1515 });
    }

    #[test]
    fn beside_clamps_to_work_area_and_floating_returns_none() {
        let insets = StageInsets::default();
        let wa = PixelRect { x: 0, y: 0, w: 1920, h: 1040 };
        let r = compute_dock_rect_from_client(
            0,
            0,
            1200,
            900,
            Some(wa),
            Side::Left,
            DockMode::Beside,
            340,
            &insets,
            Some(1.0),
        )
        .unwrap();
        assert_eq!(r.x, 0);
        assert_eq!(r.w, 340);

        let f = compute_dock_rect_from_client(
            0,
            0,
            1200,
            900,
            Some(wa),
            Side::Left,
            DockMode::Floating,
            340,
            &insets,
            Some(1.0),
        );
        assert!(f.is_none());
    }

    #[test]
    fn parse_insets_keeps_4px_gap_when_stage_is_already_shifted() {
        let unshifted = serde_json::json!({
            "header": { "viewport": { "width": 2560.0, "height": 1392.0, "deviceScaleFactor": 1.0 } },
            "elements": [
                { "path": "main#panel>div.tn-stage", "visible": true, "rect": [4.0, 40.0, 2552.0, 1322.0] },
                { "path": "footer#widgetbar", "visible": true, "rect": [0.0, 1358.0, 2560.0, 34.0] }
            ]
        });
        let ins_u = parse_tern_insets_json(&unshifted).unwrap();
        assert_eq!(ins_u.gap, 4.0);
        assert_eq!(ins_u.top, 44.0);
        assert_eq!(ins_u.bottom, 34.0);

        let rect_u = compute_dock_rect_from_client(
            0, 0, 2560, 1392, None, Side::Left, DockMode::Inside, 297, &ins_u, Some(1.0),
        ).unwrap();
        assert_eq!(rect_u, PixelRect { x: 4, y: 44, w: 293, h: 1314 });

        let shifted = serde_json::json!({
            "header": { "viewport": { "width": 2560.0, "height": 1392.0, "deviceScaleFactor": 1.0 } },
            "elements": [
                { "path": "main#panel>div.tn-stage", "visible": true, "rect": [301.0, 40.0, 2255.0, 1322.0] },
                { "path": "footer#widgetbar", "visible": true, "rect": [0.0, 1358.0, 2560.0, 34.0] }
            ]
        });
        let ins_s = parse_tern_insets_json(&shifted).unwrap();
        assert_eq!(ins_s.gap, 4.0);
        assert_eq!(ins_s.top, 44.0);
        assert_eq!(ins_s.bottom, 34.0);
    }

    #[test]
    fn insets_approx_eq_ignores_subpixel_jitter() {
        let a = StageInsets {
            top: 44.0,
            bottom: 34.0,
            gap: 4.0,
            rail_left: 0.0,
            scale: 1.0,
            viewport_w: 2560.0,
            viewport_h: 1392.0,
        };
        let b = StageInsets {
            top: 44.3,
            bottom: 33.7,
            gap: 4.2,
            rail_left: 0.0,
            scale: 1.002,
            viewport_w: 2560.2,
            viewport_h: 1391.8,
        };
        assert!(insets_approx_eq(&a, &b));

        let c = StageInsets {
            viewport_w: 2558.0,
            ..a.clone()
        };
        assert!(!insets_approx_eq(&a, &c));

        let d = StageInsets {
            scale: 1.25,
            ..a
        };
        assert!(!insets_approx_eq(&b, &d));
    }

    #[test]
    fn resize_guard_detects_ab_oscillation_and_allows_monotonic_drag() {
        let t0 = Instant::now();
        let mut guard = ResizeGuard::new();
        // Monotonic drag resizing (many distinct widths inside 300ms) must never trigger cooldown.
        for i in 0..8 {
            let r = PixelRect {
                x: 4,
                y: 44,
                w: 320 + i * 8,
                h: 1314,
            };
            assert_eq!(
                guard.check_and_record(t0 + Duration::from_millis(i as u64 * 20), r),
                ResizeDecision::Allow
            );
        }
        assert_eq!(guard.trips, 0);

        // Alternating A <-> B oscillation inside 300ms triggers cooldown and recovers after cooldown.
        let mut osc_guard = ResizeGuard::new();
        let rect_a = PixelRect { x: 4, y: 44, w: 340, h: 1314 };
        let rect_b = PixelRect { x: 4, y: 44, w: 420, h: 1314 };
        assert_eq!(osc_guard.check_and_record(t0, rect_a), ResizeDecision::Allow);
        assert_eq!(
            osc_guard.check_and_record(t0 + Duration::from_millis(20), rect_b),
            ResizeDecision::Allow
        );
        assert_eq!(
            osc_guard.check_and_record(t0 + Duration::from_millis(40), rect_a),
            ResizeDecision::Allow
        );
        assert!(matches!(
            osc_guard.check_and_record(t0 + Duration::from_millis(60), rect_b),
            ResizeDecision::Cooldown(_)
        ));
        assert_eq!(osc_guard.trips, 1);

        // Inside cooldown remains blocked
        assert!(matches!(
            osc_guard.check_and_record(t0 + Duration::from_millis(120), rect_a),
            ResizeDecision::Cooldown(_)
        ));
        // After cooldown expires (> 60ms + 150ms = 210ms)
        assert_eq!(
            osc_guard.check_and_record(t0 + Duration::from_millis(220), rect_a),
            ResizeDecision::Allow
        );
    }

    #[test]
    fn select_tern_window_prefers_unclaimed_and_matching_title_and_size() {
        let cands = vec![
            StencilCandidate {
                hwnd: 101,
                pid: 25616,
                title: "KKAgent".into(),
                client_w: 2560,
                client_h: 1392,
            },
            StencilCandidate {
                hwnd: 202,
                pid: 25616,
                title: "KKVideo".into(),
                client_w: 1280,
                client_h: 800,
            },
        ];

        // Primary window matches title/size
        let picked1 = select_tern_window(
            &cands,
            Some(25616),
            &HashSet::new(),
            "",
            Some("KKAgent"),
            Some((2560, 1392)),
        );
        assert_eq!(picked1, Some((101, 25616)));

        // Secondary window skips already-claimed primary HWND 101 and picks 202
        let claimed = HashSet::from([101isize]);
        let picked2 = select_tern_window(
            &cands,
            Some(25616),
            &claimed,
            "2",
            Some("KKVideo"),
            Some((1280, 800)),
        );
        assert_eq!(picked2, Some((202, 25616)));

        // Secondary window must NOT steal claimed windows when none are unclaimed
        let all_claimed = HashSet::from([101isize, 202isize]);
        let wait_none = select_tern_window(
            &cands,
            Some(25616),
            &all_claimed,
            "3",
            Some("Default"),
            None,
        );
        assert_eq!(wait_none, None);
    }

    #[test]
    fn parse_insets_reads_vertical_rail_tabbar() {
        let rail = serde_json::json!({
            "header": { "viewport": { "width": 2560.0, "height": 1392.0, "deviceScaleFactor": 1.0 } },
            "elements": [
                { "path": "nav#tabbar", "visible": true, "rect": [0.0, 0.0, 212.0, 1392.0] },
                { "path": "main#panel>div.tn-stage", "visible": true, "rect": [4.0, 8.0, 2340.0, 1348.0] },
                { "path": "footer#widgetbar", "visible": true, "rect": [212.0, 1358.0, 2348.0, 34.0] }
            ]
        });
        let ins_rail = parse_tern_insets_json(&rail).unwrap();
        assert_eq!(ins_rail.rail_left, 212.0);

        let horiz = serde_json::json!({
            "header": { "viewport": { "width": 2560.0, "height": 1392.0, "deviceScaleFactor": 1.0 } },
            "elements": [
                { "path": "nav#tabbar", "visible": true, "rect": [0.0, 0.0, 2560.0, 44.0] },
                { "path": "main#panel>div.tn-stage", "visible": true, "rect": [4.0, 40.0, 2552.0, 1322.0] },
                { "path": "footer#widgetbar", "visible": true, "rect": [0.0, 1358.0, 2560.0, 34.0] }
            ]
        });
        let ins_horiz = parse_tern_insets_json(&horiz).unwrap();
        assert_eq!(ins_horiz.rail_left, 0.0);
    }

    #[test]
    fn diag_filename_sanitizes_window_key() {
        assert_eq!(diag_filename_for_window(""), "dock_diag.json");
        assert_eq!(diag_filename_for_window("   "), "dock_diag.json");
        assert_eq!(diag_filename_for_window("2"), "dock_diag_2.json");
        assert_eq!(diag_filename_for_window("win/2:main"), "dock_diag_win_2_main.json");
    }

    #[test]
    fn resolve_pane_socket_handles_empty_env_var() {
        assert_eq!(
            resolve_pane_socket(Some(""), None, "alice"),
            r"\\.\pipe\tern-alice"
        );
        assert_eq!(
            resolve_pane_socket(None, None, "alice"),
            r"\\.\pipe\tern-alice"
        );
        assert_eq!(
            resolve_pane_socket(Some("   "), Some(r"\\.\pipe\custom-daemon"), "alice"),
            r"\\.\pipe\custom-daemon"
        );
        assert_eq!(
            resolve_pane_socket(Some(r"\\.\pipe\explicit"), Some(r"\\.\pipe\custom-daemon"), "alice"),
            r"\\.\pipe\explicit"
        );
    }
}
