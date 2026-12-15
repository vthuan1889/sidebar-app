#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bots_ui;
mod icons;
mod overview;
mod protocol;
mod state;
mod theme;
mod ui;
mod win32_dock;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rune::raw_window_handle::RawWindowHandle;
use rune::{
    App, AppHandle, AppSpec, CpuFirst, Cx, El, Tx, Waker, WindowHandle, WindowOptions,
    WindowsWindowOptions,
};

use protocol::{AppToBridge, BridgeToApp, GroupId};
use state::{
    AppState, AutoGroupsSubTab, BotDetailTab, DEFAULT_WIDTH_PX, OverviewTab, PersistedState,
    SidebarTab, apply_demo_groups, make_demo_bots_snapshot, make_demo_snapshot,
};
use win32_dock::{DockController, init_dpi_awareness, spawn_parent_watchdog};

static DEMO_OVERVIEW: AtomicBool = AtomicBool::new(false);

struct CliArgs {
    window_key: String,
    data_dir: Option<PathBuf>,
    parent_pid: Option<u32>,
    demo: bool,
    overview_view: bool,
    bots_demo: bool,
    overview_tab_demo: Option<OverviewTab>,
    bot_detail_tab_demo: Option<BotDetailTab>,
    auto_edit_demo: bool,
    auto_cron_demo: bool,
    auto_subtab_demo: Option<AutoGroupsSubTab>,
    is_headless: bool,
    rune_args: Vec<String>,
}

fn parse_cli() -> CliArgs {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut out = CliArgs {
        window_key: String::new(),
        data_dir: None,
        parent_pid: None,
        demo: false,
        overview_view: false,
        bots_demo: false,
        overview_tab_demo: None,
        bot_detail_tab_demo: None,
        auto_edit_demo: false,
        auto_cron_demo: false,
        auto_subtab_demo: None,
        is_headless: false,
        rune_args: Vec::new(),
    };
    let mut i = 0;
    while i < raw.len() {
        let a = &raw[i];
        if a == "--window-key" && i + 1 < raw.len() {
            out.window_key = raw[i + 1].clone();
            i += 2;
        } else if a == "--data-dir" && i + 1 < raw.len() {
            out.data_dir = Some(PathBuf::from(&raw[i + 1]));
            i += 2;
        } else if a == "--parent-pid" && i + 1 < raw.len() {
            out.parent_pid = raw[i + 1].parse().ok();
            i += 2;
        } else if a == "--demo" {
            out.demo = true;
            i += 1;
        } else if a == "--bots-demo" {
            out.demo = true;
            out.bots_demo = true;
            i += 1;
        } else if a == "--overview-demo" {
            out.demo = true;
            out.overview_view = true;
            i += 1;
        } else if a == "--overview-bots-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::Bots);
            i += 1;
        } else if a == "--overview-bot-auto-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::Bots);
            out.bot_detail_tab_demo = Some(BotDetailTab::Automations);
            i += 1;
        } else if a == "--overview-bot-auto-edit-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::Bots);
            out.bot_detail_tab_demo = Some(BotDetailTab::Automations);
            out.auto_edit_demo = true;
            i += 1;
        } else if a == "--overview-bot-auto-cron-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::Bots);
            out.bot_detail_tab_demo = Some(BotDetailTab::Automations);
            out.auto_cron_demo = true;
            i += 1;
        } else if a == "--overview-needs-you-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::NeedsYou);
            i += 1;
        } else if a == "--overview-auto-groups-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::AutomationsGroups);
            out.auto_subtab_demo = Some(AutoGroupsSubTab::Automations);
            i += 1;
        } else if a == "--overview-groups-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::AutomationsGroups);
            out.auto_subtab_demo = Some(AutoGroupsSubTab::Groups);
            i += 1;
        } else if a == "--overview-connectors-demo" {
            out.demo = true;
            out.overview_view = true;
            out.overview_tab_demo = Some(OverviewTab::AutomationsGroups);
            out.auto_subtab_demo = Some(AutoGroupsSubTab::Connectors);
            i += 1;
        } else {
            if a == "--snap" || a == "--tree" || a == "--dump" {
                out.is_headless = true;
            }
            out.rune_args.push(a.clone());
            i += 1;
        }
    }
    out
}

fn root_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    if DEMO_OVERVIEW.load(Ordering::Relaxed) {
        overview::view(s, cx)
    } else {
        ui::view(s, cx)
    }
}

fn main() {
    init_dpi_awareness();
    let cli = parse_cli();
    DEMO_OVERVIEW.store(cli.overview_view, Ordering::Relaxed);

    let dock = DockController::new(cli.demo);
    let init_data_dir = cli.data_dir.clone();
    let init_wkey = cli.window_key.clone();
    let init_demo = cli.demo;
    let init_bots_demo = cli.bots_demo;
    let init_overview_tab = cli.overview_tab_demo;
    let init_bot_detail_tab = cli.bot_detail_tab_demo;
    let init_auto_edit_demo = cli.auto_edit_demo;
    let init_auto_cron_demo = cli.auto_cron_demo;
    let init_auto_subtab = cli.auto_subtab_demo;
    let init_headless = cli.is_headless;
    let init_ppid = cli.parent_pid;

    let mut initial_persisted = PersistedState::default();
    let mut initial_rect = None;
    let mut init_size = if cli.overview_view {
        (1460.0, 820.0)
    } else {
        (DEFAULT_WIDTH_PX as f32, 900.0)
    };
    if !cli.demo && !cli.is_headless {
        dock.set_window_key(&cli.window_key);
        if let Some(dir) = &cli.data_dir {
            dock.set_diag_dir(dir);
        }
        initial_persisted = AppState::load_initial_persisted(cli.data_dir.as_deref());
        dock.init_for_tern(cli.parent_pid, None);
        let vp_w = dock.cfg.lock().ok().map(|c| c.insets.viewport_w).unwrap_or(1920.0);
        let clamped_w = PersistedState::clamp_width(initial_persisted.width_px, vp_w);
        dock.update_from_state(
            initial_persisted.visible,
            initial_persisted.side,
            initial_persisted.dock_mode,
            clamped_w,
        );
        initial_rect = dock.compute_initial_rect();
        if let Some((rect, scale)) = initial_rect {
            let sc = if scale > 0.25 { scale } else { 1.0 };
            init_size = (rect.w as f32 / sc, rect.h as f32 / sc);
        } else {
            init_size = (clamped_w as f32, 900.0);
        }
    }

    let stdout_writer: Arc<Mutex<std::io::BufWriter<std::io::Stdout>>> =
        Arc::new(Mutex::new(std::io::BufWriter::new(std::io::stdout())));
    let (ipc_tx, ipc_rx) = mpsc::channel::<BridgeToApp>();
    let ipc_rx_holder: Arc<Mutex<Option<mpsc::Receiver<BridgeToApp>>>> =
        Arc::new(Mutex::new(Some(ipc_rx)));

    let app_title = if cli.overview_view {
        "Kanban Tổng quan"
    } else {
        "Tern Kanban Sidebar"
    };

    let spec = AppSpec {
        setup: Some(|_s: &mut AppState, _waker: Waker| {}),
        poll: Some(poll_state),
        on_key: None,
        ..AppSpec::new(
            app_title,
            init_size,
            || AppState::default(),
            root_view,
        )
    };

    let mut app = App::new(spec)
        .args(cli.rune_args)
        .cpu_first(CpuFirst::Only)
        .keep_running()
        .on_focus(|s: &mut AppState, focused: bool, _tx: &mut Tx| {
            if !focused && (s.search_open || s.bot_create_open) {
                s.search_open = false;
                s.bot_create_open = false;
                if let Some(f) = &s.focus_tern {
                    f(false);
                }
            }
        })
        .on_close(|s: &mut AppState, tx: &mut Tx| {
            if s.demo_mode {
                tx.quit();
            }
        });

    let win_opts = WindowOptions {
        borderless: !cli.demo,
        transparent: false,
        always_on_top: false,
        visible: true,
        position: initial_rect.map(|(r, _)| (r.x, r.y)),
        physical_size: initial_rect.map(|(r, _)| (r.w.max(1) as u32, r.h.max(1) as u32)),
        min_size: Some((220.0, 200.0)),
        resizable: cli.demo,
        ..Default::default()
    };
    app = app.window_options(win_opts);

    if !cli.demo && !cli.is_headless {
        app = app
            .open_inactive()
            .windows_window(
                WindowsWindowOptions::default()
                    .no_activate(true)
                    .tool_window(true)
                    .skip_taskbar(true)
                    .undecorated_shadow(false),
            );
    }

    let ipc_tx_insets = ipc_tx.clone();
    let handle: AppHandle<AppState> = app.handle();
    if !cli.demo && !cli.is_headless {
        let h_vis = handle.clone();
        dock.set_visibility_callback(Arc::new(move |show: bool| {
            if show {
                h_vis.show();
            } else {
                h_vis.hide();
            }
            h_vis.wake();
        }));
        let h_wake = handle.clone();
        dock.set_ui_wake_callback(Arc::new(move || {
            h_wake.wake();
        }));
        let h_insets = handle.clone();
        dock.set_insets_callback(Arc::new(move |ins| {
            let _ = ipc_tx_insets.send(BridgeToApp::StageInsets(ins));
            h_insets.wake();
        }));
    }

    let dock_for_win = dock.clone();
    if !cli.demo && !cli.is_headless {
        app = app.on_window(move |win: &WindowHandle| {
            let _ = win.with_raw_handle(|raw| {
                if let RawWindowHandle::Win32(w32) = raw.as_raw() {
                    dock_for_win.attach_sidebar_hwnd(w32.hwnd.get());
                }
            });
        });
    }

    let writer_clone = stdout_writer.clone();
    let dock_for_state = dock.clone();
    let dock_for_focus = dock.clone();
    let dock_for_origin = dock.clone();
    let dock_for_ui = dock.clone();
    let dock_for_snap = dock.clone();
    let dock_for_resizing = dock.clone();
    let dock_for_ctrl = dock.clone();
    let dock_for_init = dock.clone();
    let rx_cell = ipc_rx_holder.clone();
    let _ = init_ppid;
    let _ = initial_persisted;

    app = app.init(move || {
        let mut st = AppState::default();
        st.demo_mode = init_demo;
        st.window_key = init_wkey.clone();
        st.ipc_rx = rx_cell.lock().ok().and_then(|mut g| g.take());

        if !init_demo {
            let w = writer_clone.clone();
            st.outbound = Some(Box::new(move |cmd: AppToBridge| {
                if let Ok(line) = serde_json::to_string(&cmd)
                    && let Ok(mut out) = w.lock()
                {
                    let _ = out.write_all(line.as_bytes());
                    let _ = out.write_all(b"\n");
                    let _ = out.flush();
                }
            }));
            let d_ref = dock_for_state.clone();
            st.dock_refresh = Some(Box::new(move |visible, side, mode, width_px, insets| {
                d_ref.update_dock_state(visible, side, mode, width_px, insets);
            }));
            let d_foc = dock_for_focus.clone();
            st.focus_tern = Some(Box::new(move |search_mode: bool| {
                if search_mode {
                    d_foc.set_search_active(true);
                } else {
                    d_foc.set_search_active(false);
                    d_foc.return_focus_to_tern();
                }
            }));
            let d_orig = dock_for_origin.clone();
            st.screen_origin = Some(Box::new(move || d_orig.tern_screen_origin()));
            let d_ui = dock_for_ui.clone();
            st.dock_ui_sync = Some(Box::new(move || d_ui.sync_owner_and_zorder_on_ui_thread()));
            let d_sn = dock_for_snap.clone();
            st.on_snapshot_diag = Some(Box::new(move |count: usize| {
                d_sn.note_snapshot_sessions(count);
            }));
            let d_res = dock_for_resizing.clone();
            st.set_resizing = Some(Box::new(move |active: bool| {
                d_res.set_resizing_active(active);
            }));
            st.dock_ctrl = Some(dock_for_ctrl.clone());
        }

        if let Some(dir) = &init_data_dir {
            st.init_storage(dir);
        }

        if init_demo {
            st.apply_snapshot(make_demo_snapshot());
            apply_demo_groups(&mut st);
            st.apply_bots_snapshot(make_demo_bots_snapshot());
            if init_bots_demo {
                st.persisted.show_bots_in_sidebar = true;
                st.persisted.sidebar_tab = SidebarTab::Bots;
            }
            if let Some(ov_tab) = init_overview_tab {
                st.overview_tab = ov_tab;
            }
            if let Some(dt_tab) = init_bot_detail_tab {
                st.bot_detail_tab = dt_tab;
            }
            if init_auto_cron_demo
                && let Some(sel) = st.selected_bot.clone()
                && let Some(cron_auto) = st
                    .automations_for_bot(&sel)
                    .into_iter()
                    .find(|a| matches!(a.trigger_kind.as_str(), "cron" | "memory_upkeep"))
                    .cloned()
            {
                st.open_edit_automation(&cron_auto);
            } else if init_auto_edit_demo
                && let Some(sel) = st.selected_bot.clone()
                && let Some(first_auto) = st.automations_for_bot(&sel).first().copied().cloned()
            {
                st.open_edit_automation(&first_auto);
            }
            if let Some(subtab) = init_auto_subtab {
                st.auto_groups_subtab = subtab;
            }
        } else if !init_headless {
            if let Ok(c) = dock_for_init.cfg.lock() {
                st.insets = c.insets.clone();
            }
            dock_for_init.update_from_state(
                st.persisted.visible,
                st.persisted.side,
                st.persisted.dock_mode,
                st.effective_width_px(),
            );
            st.send(AppToBridge::Ready);
            st.sync_dock_css_and_window();
            st.emit_chrome_summary();
        }
        st
    });

    if !cli.demo && !cli.is_headless {
        let wake_stdin = handle.clone();
        let tx_stdin = ipc_tx.clone();
        let dock_stdin = dock.clone();
        std::thread::Builder::new()
            .name("ipc-stdin-reader".into())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(l) = line else { break };
                    let trimmed = l.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<BridgeToApp>(trimmed) {
                        Ok(msg) => {
                            let is_shutdown = matches!(msg, BridgeToApp::Shutdown);
                            let _ = tx_stdin.send(msg);
                            wake_stdin.wake();
                            if is_shutdown {
                                return;
                            }
                        }
                        Err(err) => {
                            let msg = format!("stdin decode error: {err}");
                            eprintln!("sidebar-app {msg}");
                            dock_stdin.note_error(msg);
                        }
                    }
                }
                let _ = tx_stdin.send(BridgeToApp::Shutdown);
                wake_stdin.wake();
            })
            .ok();

        let wake_wd = handle.clone();
        let tx_wd = ipc_tx;
        spawn_parent_watchdog(
            cli.parent_pid,
            Box::new(move || {
                let _ = tx_wd.send(BridgeToApp::Shutdown);
                wake_wd.quit();
            }),
        );
    }

    app.run();
}

fn poll_state(s: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    let mut dirty = false;

    if let Some(rx) = &s.ipc_rx {
        let msgs: Vec<BridgeToApp> = rx.try_iter().collect();
        for msg in msgs {
            dirty = true;
            match msg {
                BridgeToApp::Init {
                    window_key,
                    parent_pid: _,
                    data_dir,
                    theme_dark,
                    active_pane,
                    insets,
                    window_title,
                } => {
                    s.window_key = window_key;
                    s.snapshot.theme_dark = theme_dark;
                    if !data_dir.is_empty() && s.state_path.is_none() {
                        s.init_storage(&PathBuf::from(data_dir));
                    }
                    let had_insets = insets.is_some();
                    if let Some(ins) = insets {
                        s.insets = ins;
                    }
                    if let Some(dock) = &s.dock_ctrl {
                        dock.set_window_hints(
                            Some(&s.window_key),
                            active_pane,
                            window_title.as_deref(),
                        );
                        if !had_insets && !dock.has_measured_insets() {
                            dock.trigger_insets_refresh_async(true);
                        }
                    }
                    s.send(AppToBridge::Ready);
                    s.sync_dock_css_and_window();
                    s.emit_chrome_summary();
                }
                BridgeToApp::Snapshot(snap) => {
                    let cur_title = snap
                        .sessions
                        .iter()
                        .find(|x| x.current)
                        .map(|x| x.name.clone());
                    s.apply_snapshot(snap);
                    let needs_bind = if let Some(dock) = &s.dock_ctrl {
                        dock.set_window_hints(None, None, cur_title.as_deref());
                        dock.needs_tern_bind()
                    } else {
                        false
                    };
                    if s.persisted.visible {
                        s.sync_dock_if_needed(needs_bind);
                    }
                }
                BridgeToApp::ToggleVisibility { visible } => {
                    let next = visible.unwrap_or(!s.persisted.visible);
                    s.persisted.visible = next;
                    if !next {
                        s.search_open = false;
                    }
                    s.save();
                    s.sync_dock_css_and_window();
                    s.emit_chrome_summary();
                }
                BridgeToApp::FlipSide => {
                    s.persisted.side = s.persisted.side.flipped();
                    s.save();
                    s.sync_dock_css_and_window();
                }
                BridgeToApp::OpenOverview => {
                    s.pending_open_overview = true;
                }
                BridgeToApp::OpenMovePicker => {
                    s.persisted.visible = true;
                    s.move_picker_open = !s.move_picker_open;
                    s.save();
                    s.sync_dock_css_and_window();
                }
                BridgeToApp::SetDockMode { mode } => {
                    s.persisted.dock_mode = mode;
                    s.save();
                    s.sync_dock_css_and_window();
                }
                BridgeToApp::StageInsets(ins) => {
                    if !win32_dock::insets_approx_eq(&s.insets, &ins) {
                        s.insets = ins;
                        s.sync_dock_css_and_window();
                    }
                }
                BridgeToApp::AssignSessionStage { skey, stage } => {
                    s.clear_closing(&skey);
                    s.persisted.groups.insert(skey.clone(), stage);
                    s.persisted.manual_groups.insert(skey, true);
                    s.save();
                    s.emit_chrome_summary();
                }
                BridgeToApp::SessionRenamed {
                    old_skey,
                    new_skey,
                    new_name,
                } => {
                    s.rename_saved_session(&old_skey, &new_skey, &new_name);
                }
                BridgeToApp::BotsSnapshot { snapshot } => {
                    s.apply_bots_snapshot(snapshot);
                }
                BridgeToApp::BotHomeFiles {
                    bot_ref,
                    soul,
                    memory,
                } => {
                    s.bot_home_files
                        .insert(bot_ref.clone(), (soul.clone(), memory.clone()));
                    if s.selected_bot.as_deref() == Some(bot_ref.as_str())
                        || s.home_edit_bot_ref.as_deref() == Some(bot_ref.as_str())
                    {
                        s.home_edit_bot_ref = Some(bot_ref);
                        s.soul_edit = rune::TextEdit::new(&soul);
                        s.memory_edit = rune::TextEdit::new(&memory);
                    }
                }
                BridgeToApp::Shutdown => {
                    s.quit_requested = true;
                    tx.quit();
                    return false;
                }
            }
        }
    }

    if s.pending_open_overview {
        s.pending_open_overview = false;
        overview::open_or_focus(s, tx);
        dirty = true;
    }

    if !s.demo_mode {
        if let Some(f) = &s.dock_ui_sync {
            f();
        }
    }

    if s.persisted.visible && !s.demo_mode && s.has_blinking_status() {
        let phase = ((t / 0.65).floor() as u64) % 2 == 0;
        if phase != s.pulse_on {
            s.pulse_on = phase;
            dirty = true;
        }
        tx.wake_after(Duration::from_millis(650));
    }

    dirty
}

impl Drop for AppState {
    fn drop(&mut self) {
        let _ = GroupId::Todo;
    }
}
