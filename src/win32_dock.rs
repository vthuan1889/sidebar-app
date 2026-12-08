use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::protocol::{DockMode, Side, StageInsets};

pub type VisibilityFn = Arc<dyn Fn(bool) + Send + Sync>;
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct DockCallbacks {
    pub on_visibility: Option<VisibilityFn>,
    pub on_ui_wake: Option<WakeFn>,
}

#[derive(Clone, Debug)]
pub struct DockConfig {
    pub visible: bool,
    pub side: Side,
    pub dock_mode: DockMode,
    pub width_px: u32,
    pub insets: StageInsets,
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
}

impl DockController {
    pub fn new(demo_standalone: bool) -> Self {
        let mut cfg = DockConfig::default();
        cfg.demo_standalone = demo_standalone;
        Self {
            cfg: Arc::new(Mutex::new(cfg)),
            callbacks: Arc::new(Mutex::new(DockCallbacks::default())),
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

    pub fn set_diag_dir(&self, dir: &Path) {
        if let Ok(mut c) = self.cfg.lock() {
            c.diag_path = Some(dir.join("dock_diag.json"));
        }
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

    pub fn update_from_state(&self, visible: bool, side: Side, dock_mode: DockMode, width_px: u32) {
        if let Ok(mut c) = self.cfg.lock() {
            if c.dock_mode != dock_mode || c.side != side || c.width_px != width_px {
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
        }
        self.request_sync();
    }

    pub fn update_insets(&self, insets: StageInsets) {
        if let Ok(mut c) = self.cfg.lock() {
            c.insets = insets;
            c.last_rect = None;
        }
        self.request_sync();
    }

    pub fn request_sync(&self) {
        #[cfg(windows)]
        win32::post_sync(&self.cfg, &self.callbacks);
    }

    pub fn attach_sidebar_hwnd(&self, sidebar_hwnd: isize) {
        #[cfg(windows)]
        win32::attach_sidebar_hwnd(&self.cfg, &self.callbacks, sidebar_hwnd);
        #[cfg(not(windows))]
        let _ = sidebar_hwnd;
    }

    pub fn sync_owner_and_zorder_on_ui_thread(&self) {
        #[cfg(windows)]
        win32::sync_owner_and_zorder_on_ui_thread(&self.cfg);
    }

    pub fn init_for_tern(&self, parent_pid: Option<u32>, active_pane: Option<u64>) {
        #[cfg(windows)]
        win32::init_for_tern(&self.cfg, &self.callbacks, parent_pid, active_pane);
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
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr;
    use std::sync::{Arc, Mutex, OnceLock};

    use serde_json::{Value, json};
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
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
        GWLP_HWNDPARENT, GetClassNameW, GetClientRect, GetMessageW, GetWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, HWND_TOP, IsIconic, IsWindow, IsWindowVisible,
        MSG, OBJID_WINDOW, PostThreadMessageW, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, TranslateMessage, WINEVENT_OUTOFCONTEXT,
        WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_USER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    use super::{DockCallbacks, DockConfig, PixelRect, compute_dock_rect_from_client};
    use crate::protocol::{DockMode, Side, StageInsets};

    const WM_SYNC_DOCK: u32 = WM_USER + 1;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    struct HookShared {
        cfg: Arc<Mutex<DockConfig>>,
        callbacks: Arc<Mutex<DockCallbacks>>,
    }

    static HOOK_SHARED: OnceLock<HookShared> = OnceLock::new();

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

    struct FindTarget {
        target_pid: Option<u32>,
        matched: isize,
        fallback: isize,
        fallback_pid: u32,
    }

    unsafe extern "system" fn enum_stencil_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam points to a valid FindTarget stack struct during EnumWindows.
        let state = unsafe { &mut *(lparam as *mut FindTarget) };
        // SAFETY: Win32 window inspection calls on an enumerated top-level HWND.
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 128];
            let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len <= 0 {
                return 1;
            }
            let cls = String::from_utf16_lossy(&buf[..len as usize]);
            if cls != "StencilWindow" {
                return 1;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if state.target_pid == Some(pid) {
                state.matched = hwnd as isize;
                return 0;
            }
            if state.fallback == 0 {
                state.fallback = hwnd as isize;
                state.fallback_pid = pid;
            }
            1
        }
    }

    pub fn find_tern_window(target_pid: Option<u32>) -> Option<(isize, u32)> {
        let mut state = FindTarget {
            target_pid,
            matched: 0,
            fallback: 0,
            fallback_pid: 0,
        };
        // SAFETY: EnumWindows synchronously invokes enum_stencil_cb with &mut state.
        unsafe {
            EnumWindows(Some(enum_stencil_cb), (&raw mut state) as LPARAM);
        }
        if state.matched != 0 {
            Some((state.matched, target_pid.unwrap_or(0)))
        } else if state.fallback != 0 {
            Some((state.fallback, state.fallback_pid))
        } else {
            None
        }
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
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
            if std::fs::write(&tmp, pretty).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn init_for_tern(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        parent_pid: Option<u32>,
        active_pane: Option<u64>,
    ) {
        let ppid = resolve_parent_pid(parent_pid);
        let found = find_tern_window(ppid);
        let insets = query_tern_insets(active_pane);
        if let Ok(mut c) = cfg.lock() {
            if let Some((hwnd, pid)) = found {
                c.tern_hwnd = hwnd;
                c.tern_pid = if pid != 0 { pid } else { ppid.unwrap_or(0) };
            } else if let Some(pid) = ppid {
                c.tern_pid = pid;
            }
            if let Some(ins) = insets {
                c.insets = ins;
            }
        }
        ensure_hook_thread(cfg, callbacks);
    }

    pub fn attach_sidebar_hwnd(
        cfg: &Arc<Mutex<DockConfig>>,
        callbacks: &Arc<Mutex<DockCallbacks>>,
        sidebar_hwnd: isize,
    ) {
        if sidebar_hwnd == 0 {
            return;
        }
        let mut snap = {
            let Ok(mut c) = cfg.lock() else {
                return;
            };
            c.sidebar_hwnd = sidebar_hwnd;
            if c.tern_hwnd == 0 && !c.demo_standalone {
                if let Some((hwnd, pid)) = find_tern_window(resolve_parent_pid(Some(c.tern_pid).filter(|&p| p > 0))) {
                    c.tern_hwnd = hwnd;
                    if c.tern_pid == 0 {
                        c.tern_pid = pid;
                    }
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
            let want_owner = if snap.dock_mode != DockMode::Floating && snap.tern_hwnd != 0 && IsWindow(tern) != 0 {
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

        let need_initial_hide = if let Ok(mut c) = cfg.lock() {
            c.last_owner = snap.last_owner;
            c.last_rect = snap.last_rect;
            c.last_shown = Some(true);
            c.needs_owner_sync = false;
            c.needs_zorder_raise = c.visible;
            !c.visible
        } else {
            false
        };
        ensure_hook_thread(cfg, callbacks);
        if need_initial_hide {
            post_sync(cfg, callbacks);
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
                if let Some((hwnd, pid)) = find_tern_window(resolve_parent_pid(Some(tern_pid).filter(|&p| p > 0))) {
                    tern_hwnd = hwnd;
                    if pid != 0 {
                        tern_pid = pid;
                    }
                } else {
                    tern_hwnd = 0;
                }
            }
            let tern = tern_hwnd as HWND;
            let want_owner = if snap.dock_mode != DockMode::Floating && tern_hwnd != 0 && IsWindow(tern) != 0 {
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

    pub fn post_sync(cfg: &Arc<Mutex<DockConfig>>, callbacks: &Arc<Mutex<DockCallbacks>>) {
        let tid = cfg.lock().ok().map(|c| c.hook_thread_id).unwrap_or(0);
        if tid != 0 {
            // SAFETY: Posting WM_SYNC_DOCK to our own WinEventHook thread.
            unsafe {
                let _ = PostThreadMessageW(tid, WM_SYNC_DOCK, 0, 0);
            }
        } else {
            apply_dock_sync(cfg, callbacks);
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

    fn apply_dock_sync(cfg: &Arc<Mutex<DockConfig>>, callbacks: &Arc<Mutex<DockCallbacks>>) {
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

        // SAFETY: Read-only Win32 checks + async SetWindowPos across threads (never calls ShowWindow/GWLP_HWNDPARENT from hook thread).
        unsafe {
            if IsWindow(sidebar) == 0 {
                return;
            }
            if tern_hwnd == 0 || IsWindow(tern_hwnd as HWND) == 0 {
                if let Some((hwnd, pid)) = find_tern_window(resolve_parent_pid(Some(tern_pid).filter(|&p| p > 0))) {
                    tern_hwnd = hwnd;
                    if pid != 0 {
                        tern_pid = pid;
                    }
                    owner_needs_sync = true;
                    wake_ui = true;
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
                if let Some((target, _, _, _)) = query_tern_target_rect(
                    tern,
                    snap.side,
                    snap.dock_mode,
                    snap.width_px,
                    &snap.insets,
                ) && next_rect != Some(target)
                {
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
            }
        }

        if let Ok(mut c) = cfg.lock() {
            c.tern_hwnd = tern_hwnd;
            c.tern_pid = tern_pid;
            c.last_rect = next_rect;
            c.last_shown = next_shown;
            c.needs_owner_sync = owner_needs_sync;
            c.needs_zorder_raise = zorder_needs_raise;
        }
        flush_diag(cfg);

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

    fn ensure_hook_thread(cfg: &Arc<Mutex<DockConfig>>, callbacks: &Arc<Mutex<DockCallbacks>>) {
        let already = cfg.lock().ok().map(|c| c.hook_thread_id != 0).unwrap_or(true);
        if already {
            return;
        }
        if HOOK_SHARED
            .set(HookShared {
                cfg: cfg.clone(),
                callbacks: callbacks.clone(),
            })
            .is_err()
        {
            return;
        }
        let cfg_clone = cfg.clone();
        let cb_clone = callbacks.clone();
        std::thread::Builder::new()
            .name("win32-dock-hook".into())
            .spawn(move || {
                // SAFETY: Dedicated thread pumping a Win32 message loop for WINEVENT_OUTOFCONTEXT.
                unsafe {
                    let tid = GetCurrentThreadId();
                    let tern_pid = {
                        let Ok(mut c) = cfg_clone.lock() else {
                            return;
                        };
                        c.hook_thread_id = tid;
                        c.tern_pid
                    };
                    let hook_sys: HWINEVENTHOOK = SetWinEventHook(
                        EVENT_SYSTEM_MOVESIZEEND,
                        EVENT_SYSTEM_MINIMIZEEND,
                        ptr::null_mut(),
                        Some(win_event_cb),
                        tern_pid,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    );
                    let hook_obj: HWINEVENTHOOK = SetWinEventHook(
                        EVENT_OBJECT_DESTROY,
                        EVENT_OBJECT_LOCATIONCHANGE,
                        ptr::null_mut(),
                        Some(win_event_cb),
                        tern_pid,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    );

                    apply_dock_sync(&cfg_clone, &cb_clone);

                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                        if msg.message == WM_SYNC_DOCK {
                            apply_dock_sync(&cfg_clone, &cb_clone);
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
        if tern_hwnd == 0 || hwnd as isize != tern_hwnd {
            return;
        }
        match event {
            EVENT_OBJECT_LOCATIONCHANGE
            | EVENT_SYSTEM_MOVESIZEEND
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MINIMIZEEND
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_HIDE => {
                apply_dock_sync(&shared.cfg, &shared.callbacks);
            }
            EVENT_OBJECT_DESTROY => {
                std::process::exit(0);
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

    pub fn query_tern_insets(active_pane: Option<u64>) -> Option<StageInsets> {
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
        if std::env::var_os("TERN_PANE_SOCKET").is_none() {
            cmd.env("TERN_PANE_SOCKET", format!(r"\\.\pipe\tern-{user}"));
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
                insets.rail_left = x + w;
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
}
