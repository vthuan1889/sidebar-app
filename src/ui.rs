use rune::tok::TextStyle;
use rune::{
    Color, Cursor, Cx, Drag, El, HelpLook, Key, KeyEvent, Phase, Picked, PointerPress, PopupItem,
    PopupMenu, ScrollSpec, Tx, col, el, row, spacer, text, text_input,
};

use crate::bots_ui;
use crate::icons;
use crate::overview;
use crate::protocol::{AppToBridge, DockMode, GroupId, ItemStatus, PaneInfo, Side, TabInfo};
use crate::state::{
    ActiveDrag, AppState, BotSessionMode, DragKind, DropTarget, FilterDrawer, GroupCounts,
    GroupPartition, MAX_WIDTH_PX, MIN_WIDTH_PX, OrderedSession, PersistedState, SidebarTab,
};
use crate::theme::ThemeColors;

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = ThemeColors::resolve(s.snapshot.theme_dark);
    cx.help_look(tooltip_look(t));
    let query = if s.search_open {
        s.search_edit.text.trim().to_string()
    } else {
        String::new()
    };
    let parts = s.partitioned_groups(&query);

    let toolbar = build_toolbar(s, t);
    let mut board = col()
        .key("sb-board")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(6.0)
        .py(6.0)
        .gap(7.0)
        .scroll(ScrollSpec { stick_bottom: false });

    for g in GroupId::ALL {
        let part = &parts[&g];
        if s.is_group_hidden(g, part.visible_session_count()) {
            continue;
        }
        board = board.child(build_group(s, g, part, !query.is_empty(), t));
    }

    let active_tab = s.persisted.effective_sidebar_tab();

    let mut root_col = col()
        .key("sb-content")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(toolbar);

    if s.persisted.show_bots_in_sidebar {
        root_col = root_col.child(build_sidebar_tabs(s, t));
    }

    if let Some(att_strip) = build_attention_strip(s, t) {
        root_col = root_col.child(att_strip);
    }
    if s.search_open {
        root_col = root_col.child(build_search_bar(s, t));
    }
    if active_tab == SidebarTab::Bots {
        root_col = root_col.child(bots_ui::build_sidebar_bots_board(s, &query, t));
    } else {
        if s.move_picker_open {
            root_col = root_col.child(build_move_drawer(s, t));
        }
        root_col = root_col.child(board);
        if let Some(drawer) = s.filter_drawer {
            root_col = root_col.child(build_filter_drawer(s, drawer, t));
        }
    }
    root_col = root_col.child(build_dock(s, t));

    let resize_strip = build_resize_handle(s, t);

    let main_row = match (s.persisted.dock_mode, s.persisted.side) {
        (DockMode::Floating, _) => row().w_full().h_full().child(root_col.grow(1.0).min_w(0.0)),
        (_, Side::Left) => row()
            .w_full()
            .h_full()
            .child(root_col.grow(1.0).min_w(0.0))
            .child(resize_strip),
        (_, Side::Right) => row()
            .w_full()
            .h_full()
            .child(resize_strip)
            .child(root_col.grow(1.0).min_w(0.0)),
    };

    col()
        .key("sb-root")
        .w_full()
        .h_full()
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(t.bg)
        .border_gradient(1.0, t.rim_top, t.rim_bottom)
        .child(main_row)
}

fn build_sidebar_tabs(s: &AppState, t: ThemeColors) -> El {
    let active_tab = s.persisted.effective_sidebar_tab();
    let is_sess = active_tab == SidebarTab::Sessions;
    let is_bots = active_tab == SidebarTab::Bots;
    let bots_n = s.bots.bots.len();
    let ny_n = s.bots.needs_you_total;

    let sess_tab = row()
        .key("sb-tab-sessions")
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .gap(5.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if is_sess { t.surface } else { Color::TRANSPARENT })
        .border(1.0, if is_sess { t.border } else { Color::TRANSPARENT })
        .hover_fill(if is_sess { t.surface } else { t.surface_hover })
        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
            s.persisted.sidebar_tab = SidebarTab::Sessions;
            if s.bot_create_open {
                s.bot_create_open = false;
                tx.blur();
            }
            s.save();
            s.return_focus();
        })
        .child(icons::svg(
            &icons::KANBAN,
            11.5,
            if is_sess { t.accent } else { t.text_muted },
        ))
        .child(
            text("Sessions")
                .font(TextStyle::new(11.0, if is_sess { 600.0 } else { 500.0 }))
                .color(if is_sess { t.text } else { t.text_secondary }),
        );

    let mut bots_tab = row()
        .key("sb-tab-bots")
        .grow(1.0)
        .min_w(0.0)
        .h(24.0)
        .gap(5.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if is_bots { t.surface } else { Color::TRANSPARENT })
        .border(1.0, if is_bots { t.border } else { Color::TRANSPARENT })
        .hover_fill(if is_bots { t.surface } else { t.surface_hover })
        .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
            s.persisted.sidebar_tab = SidebarTab::Bots;
            s.save();
            s.return_focus();
        })
        .child(icons::svg(
            &icons::BOT,
            12.0,
            if is_bots { t.accent } else { t.text_muted },
        ))
        .child(
            text(if bots_n > 0 {
                format!("Bots ({bots_n})")
            } else {
                "Bots".into()
            })
            .font(TextStyle::new(11.0, if is_bots { 600.0 } else { 500.0 }))
            .color(if is_bots { t.text } else { t.text_secondary }),
        );

    if ny_n > 0 {
        bots_tab = bots_tab.child(
            row()
                .px(4.5)
                .py(1.0)
                .radius(999.0)
                .fill(t.waiting_bg)
                .child(
                    text(ny_n.to_string())
                        .font(TextStyle::new(9.0, 700.0).features("'tnum' 1"))
                        .color(t.waiting_fg),
                ),
        );
    }

    row()
        .key("sb-mode-tabs")
        .w_full()
        .px(8.0)
        .py(5.0)
        .gap(4.0)
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(sess_tab)
        .child(bots_tab)
}

fn build_toolbar(s: &AppState, t: ThemeColors) -> El {
    let (reg_count, bot_count) = s.session_kind_counts();
    let (sess_count, sess_tip) = if s.persisted.bot_session_mode == BotSessionMode::Mixed {
        let total = reg_count + bot_count;
        (total, format!("Tổng {total} session"))
    } else if bot_count > 0 {
        (
            reg_count,
            format!("Tổng {reg_count} session (+ {bot_count} bot)"),
        )
    } else {
        (reg_count, format!("Tổng {reg_count} session"))
    };
    let dock_icon = match s.persisted.dock_mode {
        DockMode::Inside => &icons::DOCK_INSIDE,
        DockMode::Beside => &icons::DOCK_BESIDE,
        DockMode::Floating => &icons::DOCK_FLOAT,
    };
    let side_icon = match s.persisted.side {
        Side::Left => &icons::PANEL_LEFT,
        Side::Right => &icons::PANEL_RIGHT,
    };
    let fold_icon = if s.all_folded() {
        &icons::CHEVRONS_EXPAND
    } else {
        &icons::CHEVRONS_COLLAPSE
    };
    let show_bots = s.persisted.show_bots_in_sidebar;
    let bots_tip = if show_bots {
        "Ẩn Bots trong sidebar".to_string()
    } else if s.bots.needs_you_total > 0 {
        format!("Hiện Bots trong sidebar ({} chờ)", s.bots.needs_you_total)
    } else {
        "Hiện Bots trong sidebar".to_string()
    };

    row()
        .key("sb-toolbar")
        .w_full()
        .h(34.0)
        .px(9.0)
        .gap(3.0)
        .center_y()
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(icons::svg(&icons::KANBAN, 14.0, t.accent))
                .child(
                    text("Kanban")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(t.text),
                )
                .child(
                    pill_chip(
                        sess_count.to_string(),
                        t.text_secondary,
                        t.chip_muted_bg,
                    )
                    .help(sess_tip),
                ),
        )
        .child(spacer())
        .child(
            toolbar_icon_btn("btn-search", "Tìm kiếm session / tab", &icons::SEARCH, s.search_open, t)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.search_open = !s.search_open;
                    if s.search_open {
                        if let Some(f) = &s.focus_tern {
                            f(true);
                        }
                        tx.focus("search-input", false);
                    } else {
                        s.search_edit.clear();
                        tx.blur();
                        if let Some(f) = &s.focus_tern {
                            f(false);
                        }
                    }
                }),
        )
        .child(
            toolbar_icon_btn("btn-toggle-bots", &bots_tip, &icons::BOT, show_bots, t)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    let was_create_open = s.bot_create_open;
                    s.toggle_show_bots_in_sidebar();
                    if was_create_open && !s.bot_create_open {
                        tx.blur();
                    }
                    s.return_focus();
                }),
        )
        .child(
            toolbar_icon_btn("btn-overview", "Mở Kanban Tổng quan", &icons::LAYOUT_GRID, s.overview_open, t)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    overview::open_or_focus(s, tx);
                }),
        )
        .child(
            toolbar_icon_btn(
                "btn-dock-mode",
                &format!("Chế độ dock: {} (bấm để đổi)", s.persisted.dock_mode.label()),
                dock_icon,
                s.persisted.dock_mode != DockMode::Inside,
                t,
            )
            .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                s.persisted.dock_mode = s.persisted.dock_mode.next();
                s.save();
                s.sync_dock_css_and_window();
                s.return_focus();
            }),
        )
        .child(
            toolbar_icon_btn("btn-flip", "Đổi bên Trái / Phải", side_icon, false, t)
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    s.persisted.side = s.persisted.side.flipped();
                    s.save();
                    s.sync_dock_css_and_window();
                    s.return_focus();
                }),
        )
        .child(
            toolbar_icon_btn("btn-fold", "Thu gọn / Mở tất cả", fold_icon, false, t)
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    s.toggle_fold_all();
                    s.return_focus();
                }),
        )
        .child(
            toolbar_icon_btn("btn-refresh", "Làm mới dữ liệu", &icons::REFRESH, false, t)
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    if s.persisted.effective_sidebar_tab() == SidebarTab::Bots {
                        if !s.demo_mode {
                            s.send(AppToBridge::BotRefresh);
                        }
                    } else {
                        s.send(AppToBridge::RequestRefresh);
                    }
                    s.return_focus();
                }),
        )
        .child(
            toolbar_icon_btn("btn-hide", "Ẩn sidebar (Ctrl+Alt+K)", &icons::CLOSE, false, t)
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    s.persisted.visible = false;
                    s.search_open = false;
                    s.save();
                    s.sync_dock_css_and_window();
                    s.emit_chrome_summary();
                    s.return_focus();
                }),
        )
}

fn toolbar_icon_btn(
    key: &'static str,
    tip: &str,
    icon: &'static rune::Icon,
    active: bool,
    t: ThemeColors,
) -> El {
    row()
        .key(key)
        .size(23.0, 23.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .press_offset(0.0, 1.0)
        .help(tip)
        .fill(if active { t.accent.alpha(0.18) } else { Color::TRANSPARENT })
        .border(1.0, if active { t.accent.alpha(0.45) } else { Color::TRANSPARENT })
        .hover_fill(if active { t.accent.alpha(0.25) } else { t.surface_hover })
        .child(icons::svg(
            icon,
            13.5,
            if active { t.accent } else { t.text_secondary },
        ))
}

fn dock_action_btn(
    key: &'static str,
    tip: &str,
    icon: &'static rune::Icon,
    label: &str,
    active: bool,
    primary: bool,
    t: ThemeColors,
) -> El {
    let (bg, bd, hover_bg, fg) = if primary {
        (
            t.accent.alpha(0.16),
            t.accent.alpha(0.38),
            t.accent.alpha(0.26),
            t.accent,
        )
    } else if active {
        (
            t.accent.alpha(0.16),
            t.accent.alpha(0.42),
            t.accent.alpha(0.24),
            t.accent,
        )
    } else {
        (Color::TRANSPARENT, Color::TRANSPARENT, t.surface_hover, t.text_secondary)
    };

    row()
        .key(key)
        .h(24.0)
        .px(7.0)
        .gap(4.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .press_offset(0.0, 1.0)
        .help(tip)
        .fill(bg)
        .border(1.0, bd)
        .hover_fill(hover_bg)
        .child(icons::svg(icon, 12.0, fg))
        .child(text(label.to_string()).font(TextStyle::new(11.0, 600.0)).color(fg))
}

fn build_attention_strip(s: &AppState, t: ThemeColors) -> Option<El> {
    let att = s.collect_attention();
    let hide_bots = s.persisted.bot_session_mode == BotSessionMode::Hidden;
    let show_bot_icon = s.persisted.bot_session_mode != BotSessionMode::Mixed;

    #[derive(Clone, Copy)]
    enum AttKind {
        Waiting,
        Unread,
        Marked,
    }

    let mut items = Vec::new();
    for it in &att.waiting {
        if !hide_bots || !it.is_bot {
            items.push((AttKind::Waiting, it));
        }
    }
    for it in &att.unread {
        if !hide_bots || !it.is_bot {
            items.push((AttKind::Unread, it));
        }
    }
    for it in &att.marked {
        if !hide_bots || !it.is_bot {
            items.push((AttKind::Marked, it));
        }
    }
    if items.is_empty() {
        return None;
    }

    let max_chips = 4usize;
    let shown_len = items.len().min(max_chips);
    let extra = items.len().saturating_sub(max_chips);

    let mut chips = row().w_full().flex_wrap().gap(4.0).center_y();
    for (idx, (kind, it)) in items.into_iter().take(shown_len).enumerate() {
        let hid = it.host_id;
        let sid = it.session_id;
        let tid = it.tab_id;
        let pid = it.pane_id;
        let (fg, bg, tag) = match kind {
            AttKind::Waiting => (
                t.waiting_fg,
                t.waiting_bg,
                if it.is_plan { "plan" } else { "chờ" },
            ),
            AttKind::Unread => (t.unread_fg, t.unread_bg, "xong"),
            AttKind::Marked => (t.mark_fg, t.mark_bg, ""),
        };
        let pulse_alpha = match kind {
            AttKind::Waiting | AttKind::Unread if !s.pulse_on => 0.72,
            _ => 1.0,
        };
        let mut chip = row()
            .key(format!("att-chip-{idx}-{tid}"))
            .h(20.0)
            .max_w(160.0)
            .px(6.0)
            .gap(4.0)
            .radius(5.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .opacity(pulse_alpha)
            .fill(bg)
            .border(1.0, fg.alpha(0.32))
            .hover_fill(fg.alpha(0.26))
            .help(format!("{} · {} · #{} — {}", it.host_name, it.session_name, it.tab_pos, it.detail))
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                s.send(AppToBridge::FocusTab {
                    host_id: hid,
                    session_id: sid,
                    tab_id: tid,
                    pane_id: pid,
                });
                s.return_focus();
            });

        chip = match kind {
            AttKind::Marked => chip.child(icons::svg(&icons::FLAG_FILLED, 10.0, fg)),
            _ => chip.child(el().size(6.0, 6.0).radius(999.0).fill(fg)),
        };

        if show_bot_icon && it.is_bot {
            chip = chip.child(icons::svg(&icons::BOT, 9.5, t.accent));
        }

        chip = chip.child(
            text(format!("{} #{}", it.session_name, it.tab_pos))
                .font(TextStyle::new(10.5, 600.0).features("'tnum' 1"))
                .color(t.text)
                .truncate()
                .min_w(0.0),
        );
        if !tag.is_empty() {
            chip = chip.child(
                text(tag.to_string())
                    .font(TextStyle::new(9.5, 700.0))
                    .color(fg),
            );
        }
        chips = chips.child(chip);
    }

    if extra > 0 {
        chips = chips.child(
            row()
                .key("att-chip-more")
                .h(20.0)
                .px(6.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(t.chip_muted_bg)
                .border(1.0, t.border_subtle)
                .hover_fill(t.surface_hover)
                .help("Mở Tổng quan để xem tất cả")
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    overview::open_or_focus(s, tx);
                })
                .child(
                    text(format!("+{extra}"))
                        .font(TextStyle::new(10.0, 700.0).features("'tnum' 1"))
                        .color(t.text_secondary),
                ),
        );
    }

    Some(
        col()
            .key("sb-attention-strip")
            .w_full()
            .px(8.0)
            .py(5.0)
            .fill(t.header_bg)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
            .child(chips),
    )
}

fn build_search_bar(s: &AppState, t: ThemeColors) -> El {
    let field = text_input(&s.search_edit, TextStyle::new(12.0, 400.0).lh(20.0))
        .key("search-input")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(t.text)
        .placeholder(
            if s.persisted.effective_sidebar_tab() == SidebarTab::Bots {
                "Lọc bot, host, worker…"
            } else {
                "Lọc session, tab, pane…"
            },
            t.text_muted,
        )
        .on_edit(|s: &mut AppState| &mut s.search_edit)
        .on_input_key(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                s.search_open = false;
                s.search_edit.clear();
                tx.blur();
                if let Some(f) = &s.focus_tern {
                    f(false);
                }
                return true;
            }
            false
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            let q = s.search_edit.text.trim().to_string();
            let parts = s.partitioned_groups(&q);
            let mut found = None;
            for g in GroupId::ALL {
                if let Some(first) = parts[&g].regular.iter().find(|x| !x.info.dormant) {
                    found = Some((first.info.host_id, first.info.id));
                    break;
                }
            }
            if found.is_none() {
                for g in GroupId::ALL {
                    if let Some(first) = parts[&g].bots.iter().find(|x| !x.info.dormant) {
                        found = Some((first.info.host_id, first.info.id));
                        break;
                    }
                }
            }
            if let Some((host_id, session_id)) = found {
                s.send(AppToBridge::FocusSession { host_id, session_id });
            }
            tx.blur();
            if let Some(f) = &s.focus_tern {
                f(false);
            }
        });

    let pill = row()
        .w_full()
        .h(26.0)
        .px(7.0)
        .gap(6.0)
        .radius(7.0)
        .center_y()
        .fill(t.bg)
        .border(1.0, t.accent.alpha(0.50))
        .child(icons::svg(&icons::SEARCH, 12.5, t.text_muted))
        .child(field)
        .child(
            row()
                .px(4.0)
                .py(1.0)
                .radius(3.0)
                .fill(t.chip_muted_bg)
                .child(
                    text("ESC")
                        .font(TextStyle::new(9.0, 600.0).tracking(0.4))
                        .color(t.text_muted),
                ),
        )
        .child(
            row()
                .key("search-clear")
                .size(18.0, 18.0)
                .radius(4.0)
                .center()
                .cursor(Cursor::Pointer)
                .hover_fill(t.surface_hover)
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.search_open = false;
                    s.search_edit.clear();
                    tx.blur();
                    if let Some(f) = &s.focus_tern {
                        f(false);
                    }
                })
                .child(icons::svg(&icons::CLOSE, 11.0, t.text_muted)),
        );

    row()
        .key("sb-search-bar")
        .w_full()
        .px(8.0)
        .py(5.0)
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(pill)
}

fn append_group_count_badges(
    mut head: El,
    s: &AppState,
    gc: &GroupCounts,
    t: ThemeColors,
) -> El {
    let bv = &s.persisted.badge_vis;
    if bv.total && (!bv.hide_zero || gc.total > 0) {
        let (fg, bg) = if gc.total > 0 {
            (t.info, t.info_bg)
        } else {
            (t.text_muted, t.chip_muted_bg)
        };
        head = head.child(count_badge(
            gc.total,
            fg,
            bg,
            format!("Tổng số Agent: {}", gc.total),
            1.0,
        ));
    }
    if bv.running && (!bv.hide_zero || gc.running > 0) {
        let (fg, bg, alpha) = if gc.running > 0 {
            (t.working_fg, t.working_bg, if s.pulse_on { 1.0 } else { 0.62 })
        } else {
            (t.text_muted, t.chip_muted_bg, 1.0)
        };
        head = head.child(count_badge(
            gc.running,
            fg,
            bg,
            format!("Agent đang chạy: {}", gc.running),
            alpha,
        ));
    }
    if bv.waiting && (!bv.hide_zero || gc.waiting > 0) {
        let (fg, bg, alpha) = if gc.waiting > 0 {
            (t.waiting_fg, t.waiting_bg, if s.pulse_on { 1.0 } else { 0.58 })
        } else {
            (t.text_muted, t.chip_muted_bg, 1.0)
        };
        head = head.child(count_badge(
            gc.waiting,
            fg,
            bg,
            format!("Agent chờ phản hồi / duyệt plan: {}", gc.waiting),
            alpha,
        ));
    }
    if bv.idle && (!bv.hide_zero || gc.idle > 0) {
        let (fg, bg, alpha) = if gc.idle > 0 {
            let a = if gc.unread > 0 && !s.pulse_on { 0.62 } else { 1.0 };
            (t.unread_fg, t.read_bg, a)
        } else {
            (t.text_muted, t.chip_muted_bg, 1.0)
        };
        let tip = if gc.unread > 0 {
            format!("Agent đang idle: {} ({} xong chưa xem)", gc.idle, gc.unread)
        } else {
            format!("Agent đang idle: {}", gc.idle)
        };
        head = head.child(count_badge(gc.idle, fg, bg, tip, alpha));
    }
    if gc.marked > 0 {
        head = head.child(
            row()
                .h(16.0)
                .px(5.0)
                .gap(3.0)
                .radius(999.0)
                .center()
                .fill(t.mark_bg)
                .hover_fill(t.mark_fg.alpha(0.28))
                .help(format!("Tab đánh dấu đọc: {}", gc.marked))
                .child(icons::svg(&icons::FLAG_FILLED, 9.0, t.mark_fg))
                .child(
                    text(gc.marked.to_string())
                        .font(TextStyle::new(9.5, 700.0).features("'tnum' 1"))
                        .color(t.mark_fg),
                ),
        );
    }
    head
}

fn build_group(
    s: &AppState,
    g: GroupId,
    part: &GroupPartition,
    force_expand_bots: bool,
    t: ThemeColors,
) -> El {
    let stage_c = t.stage_color(g);
    let folded = s.persisted.fold_groups.get(&g).copied().unwrap_or(false);
    let is_drop_head = matches!(
        &s.active_drag,
        Some(ActiveDrag {
            kind: DragKind::Session { .. },
            target: Some(DropTarget::GroupHeader(tg)),
        }) if *tg == g
    );

    let reg_len = part.regular.len();
    let bot_len = part.bots.len();
    let count_tip = if bot_len > 0 {
        format!("{reg_len} session trong {} (+ {bot_len} bot)", g.label())
    } else {
        format!("{reg_len} session trong {}", g.label())
    };

    let mut head = row()
        .key(format!("drag-grp|{}", g.id_str()))
        .w_full()
        .h(26.0)
        .px(5.0)
        .gap(5.0)
        .radius(6.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(if is_drop_head { t.accent.alpha(0.18) } else { Color::TRANSPARENT })
        .border(if is_drop_head { 1.0 } else { 0.0 }, t.accent)
        .hover_fill(t.surface_hover.alpha(0.55))
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            let cur = s.persisted.fold_groups.get(&g).copied().unwrap_or(false);
            if cur {
                s.persisted.fold_groups.remove(&g);
            } else {
                s.persisted.fold_groups.insert(g, true);
            }
            s.save();
            s.return_focus();
        })
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            let is_folded = s.persisted.fold_groups.get(&g).copied().unwrap_or(false);
            let menu = PopupMenu::new()
                .item(PopupItem::new("new_sess", format!("New session in {}", g.label())))
                .item(PopupItem::new(
                    "fold",
                    if is_folded { "Expand column" } else { "Collapse column" },
                ));
            tx.popup_menu(menu, press, move |s: &mut AppState, picked, _| {
                if let Some(act) = picked {
                    if act == "new_sess" {
                        s.send(AppToBridge::NewSession {
                            stage: g,
                            prompt_name: true,
                            name: None,
                        });
                    } else if act == "fold" {
                        if is_folded {
                            s.persisted.fold_groups.remove(&g);
                        } else {
                            s.persisted.fold_groups.insert(g, true);
                        }
                        s.save();
                    }
                }
                s.return_focus();
            });
        })
        .child(icons::svg(
            if folded { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN },
            11.0,
            t.text_muted,
        ))
        .child(el().size(6.0, 6.0).radius(999.0).fill(stage_c))
        .child(
            text(g.label())
                .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                .color(stage_c),
        )
        .child(
            text(reg_len.to_string())
                .font(TextStyle::new(10.5, 600.0).features("'tnum' 1"))
                .color(t.text_muted)
                .help(count_tip),
        )
        .child(spacer());

    head = append_group_count_badges(head, s, &part.regular_counts, t);

    let mut box_col = col()
        .key(format!("grp-box-{}", g.id_str()))
        .w_full()
        .padding(5.0)
        .gap(3.0)
        .radius(9.0)
        .fill(t.group_bg)
        .border(1.0, t.border_subtle)
        .child(head);

    if !folded {
        if part.regular.is_empty() && part.bots.is_empty() {
            box_col = box_col.child(
                row()
                    .w_full()
                    .h(20.0)
                    .px(12.0)
                    .center_y()
                    .child(
                        text("Không có session")
                            .font(TextStyle::new(10.5, 400.0))
                            .color(t.text_muted.alpha(0.65)),
                    ),
            );
        } else {
            for sess in &part.regular {
                box_col = box_col.child(build_session_block(s, sess, stage_c, t));
            }
            if !part.bots.is_empty() {
                box_col = box_col.child(build_group_bots_section(
                    s,
                    g,
                    &part.bots,
                    &part.bot_counts,
                    stage_c,
                    force_expand_bots,
                    t,
                ));
            }
        }
    }

    box_col
}

fn build_group_bots_section(
    s: &AppState,
    g: GroupId,
    bots: &[OrderedSession],
    bot_counts: &GroupCounts,
    stage_c: Color,
    force_expand: bool,
    t: ThemeColors,
) -> El {
    let expanded = force_expand || s.persisted.is_group_bots_expanded(g);
    let mut sub_head = row()
        .key(format!("drag-grp-bots|{}", g.id_str()))
        .w_full()
        .h(22.0)
        .px(5.0)
        .gap(4.5)
        .radius(5.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(t.surface_hover.alpha(0.55))
        .help(if expanded {
            format!("Thu gọn {} bot trong {}", bots.len(), g.label())
        } else {
            format!("Mở rộng {} bot trong {}", bots.len(), g.label())
        })
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.toggle_group_bots_expanded(g);
            s.return_focus();
        })
        .child(icons::svg(
            if expanded {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            10.0,
            t.text_muted,
        ))
        .child(icons::svg(&icons::BOT, 11.0, t.accent.alpha(0.85)))
        .child(
            text("BOTS")
                .font(TextStyle::new(9.5, 700.0).tracking(0.6))
                .color(t.text_secondary),
        )
        .child(
            text(bots.len().to_string())
                .font(TextStyle::new(10.0, 600.0).features("'tnum' 1"))
                .color(t.text_muted),
        )
        .child(spacer());

    sub_head = append_group_count_badges(sub_head, s, bot_counts, t);

    let mut box_col = col()
        .key(format!("grp-bots-box-{}", g.id_str()))
        .w_full()
        .mt(2.0)
        .padding(4.0)
        .gap(2.5)
        .radius(7.0)
        .fill(t.bg.alpha(0.55))
        .border(1.0, t.border_subtle)
        .child(sub_head);

    if expanded {
        for sess in bots {
            box_col = box_col.child(build_session_block(s, sess, stage_c, t));
        }
    }

    box_col
}

fn build_session_block(
    s: &AppState,
    sess: &OrderedSession,
    stage_c: Color,
    t: ThemeColors,
) -> El {
    let sid = sess.info.id;
    let hid = sess.info.host_id;
    let skey = sess.skey.clone();
    let is_cur = sess.info.current;
    let is_remote = sess.info.host_kind == "remote";
    let is_empty = sess.info.tabs.is_empty();
    let is_dormant = sess.info.dormant;
    let host_name_opt = Some(if sess.info.host_name.is_empty() {
        "local".to_string()
    } else {
        sess.info.host_name.clone()
    });
    let sess_name = sess.info.name.clone();
    let saved_cwd = s.saved_cwd(&skey);
    let sess_folded = s.persisted.fold_sessions.get(&skey).copied().unwrap_or(false);

    let is_picked = matches!(
        &s.active_drag,
        Some(ActiveDrag { kind: DragKind::Session { skey: ps }, .. }) if ps == &skey
    );
    let drop_line = match &s.active_drag {
        Some(ActiveDrag {
            kind: DragKind::Session { .. },
            target: Some(DropTarget::SessionSlot { skey: ts, after, .. }),
        }) if ts == &skey => Some(*after),
        _ => None,
    };

    let (drop_sides, drop_c) = match drop_line {
        Some(false) => ([2.0, 0.0, 0.0, 0.0], t.accent),
        Some(true) => ([0.0, 0.0, 2.0, 0.0], t.accent),
        None if is_cur => ([1.0, 1.0, 1.0, 1.0], stage_c.alpha(0.35)),
        None if is_empty => ([1.0, 1.0, 1.0, 1.0], t.empty_sess_border),
        None => ([1.0, 1.0, 1.0, 1.0], Color::TRANSPARENT),
    };

    let row_fill = if is_empty {
        if is_cur { stage_c.alpha(0.11) } else { t.empty_sess_bg }
    } else if is_cur {
        stage_c.alpha(0.14)
    } else {
        t.surface.alpha(0.72)
    };
    let row_hover_fill = if is_empty {
        if is_cur { stage_c.alpha(0.17) } else { t.empty_sess_hover }
    } else if is_cur {
        stage_c.alpha(0.20)
    } else {
        t.surface_hover
    };

    let add_tab_btn = {
        let h_btn = host_name_opt.clone();
        let n_btn = sess_name.clone();
        let c_btn = saved_cwd.clone();
        let base = row()
            .key(format!("add-tab-{skey}"))
            .size(18.0, 18.0)
            .radius(4.0)
            .center()
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                s.send(AppToBridge::NewTab {
                    host_id: hid,
                    session_id: sid,
                    host_name: h_btn.clone(),
                    session_name: Some(n_btn.clone()),
                    cwd: c_btn.clone(),
                    omp: false,
                });
                s.return_focus();
            });
        if is_empty {
            base.fill(t.accent.alpha(0.12))
                .border(1.0, t.accent.alpha(0.28))
                .hover_fill(t.accent.alpha(0.24))
                .help("Mở tab mới")
                .child(icons::svg(&icons::PLUS, 11.0, t.accent))
        } else {
            base.group_opacity(0.0, 1.0)
                .hover_fill(t.surface_active)
                .help("New tab")
                .child(icons::svg(&icons::PLUS, 11.0, t.text_secondary))
        }
    };

    let mut l1 = row()
        .key(format!("drag-sess|{}|{}|{}", sess.group.id_str(), sess.pos, skey))
        .w_full()
        .h(28.0)
        .px(5.0)
        .gap(5.0)
        .radius(6.0)
        .center_y()
        .hover_group()
        .cursor(Cursor::Pointer)
        .opacity(if is_picked { 0.50 } else { 1.0 })
        .fill(row_fill)
        .border_sides(drop_sides, drop_c)
        .hover_fill(row_hover_fill)
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            if !is_dormant {
                s.send(AppToBridge::FocusSession { host_id: hid, session_id: sid });
            }
            s.return_focus();
        })
        .drag_threshold(5.0)
        .on_drag({
            let sk = skey.clone();
            move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
                handle_session_drag(s, &sk, drag, tx);
            }
        })
        .on_secondary_press({
            let sk = skey.clone();
            let cur_grp = sess.group;
            let locked = sess.info.locked;
            let is_bot = sess.is_bot;
            let host_opt = host_name_opt.clone();
            let sname = sess_name.clone();
            let scwd = saved_cwd.clone();
            move |_s: &mut AppState, press: PointerPress, tx: &mut Tx| {
                let mut menu = PopupMenu::new()
                    .item(PopupItem::new("new_tab", "New tab here"))
                    .item(PopupItem::new("new_omp", "New tab omp"));
                if !is_dormant {
                    menu = menu.item(PopupItem::new("focus", "Focus"));
                }
                menu = menu
                    .item(PopupItem::new("rename", "Rename"))
                    .item(PopupItem::new(
                        "toggle_bot",
                        if is_bot {
                            "Bỏ phân loại Bot"
                        } else {
                            "Đánh dấu là Bot"
                        },
                    ))
                    .separator();
                for g in GroupId::ALL {
                    menu = menu.item(
                        PopupItem::new(format!("mv:{}", g.id_str()), format!("Move to {}", g.label()))
                            .checked(g == cur_grp),
                    );
                }
                menu = menu
                    .separator()
                    .item(PopupItem::new("up", "Move up"))
                    .item(PopupItem::new("down", "Move down"));
                if is_dormant {
                    menu = menu.separator().item(PopupItem::new("close", "Xóa session"));
                } else if !locked {
                    menu = menu.separator().item(PopupItem::new("close", "Close session"));
                }
                let sk_act = sk.clone();
                let h_act = host_opt.clone();
                let n_act = sname.clone();
                let c_act = scwd.clone();
                tx.popup_menu(menu, press, move |s: &mut AppState, picked, _| {
                    if let Some(act) = picked {
                        if act == "new_tab" {
                            s.send(AppToBridge::NewTab {
                                host_id: hid,
                                session_id: sid,
                                host_name: h_act.clone(),
                                session_name: Some(n_act.clone()),
                                cwd: c_act.clone(),
                                omp: false,
                            });
                        } else if act == "new_omp" {
                            s.send(AppToBridge::NewTab {
                                host_id: hid,
                                session_id: sid,
                                host_name: h_act.clone(),
                                session_name: Some(n_act.clone()),
                                cwd: c_act.clone(),
                                omp: true,
                            });
                        } else if act == "focus" && !is_dormant {
                            s.send(AppToBridge::FocusSession { host_id: hid, session_id: sid });
                        } else if act == "rename" {
                            s.send(AppToBridge::RenameSession {
                                session_id: sid,
                                old_skey: Some(sk_act.clone()),
                                old_name: Some(n_act.clone()),
                            });
                        } else if act == "toggle_bot" {
                            s.set_session_bot_override(&sk_act, !is_bot);
                        } else if act == "up" {
                            s.step_session(&sk_act, -1);
                        } else if act == "down" {
                            s.step_session(&sk_act, 1);
                        } else if act == "close" {
                            s.remove_saved_session(&sk_act);
                            if !is_dormant {
                                s.send(AppToBridge::CloseSession { session_id: sid });
                            }
                        } else if let Some(gid) = act.strip_prefix("mv:").and_then(GroupId::from_str_id) {
                            s.move_session_to(&sk_act, gid, None);
                        }
                    }
                    s.return_focus();
                });
            }
        })
        .child(
            el()
                .w(2.5)
                .h(14.0)
                .radius(999.0)
                .fill(if is_empty {
                    if is_cur { stage_c.alpha(0.75) } else { t.empty_sess_bar }
                } else if is_cur {
                    stage_c
                } else {
                    stage_c.alpha(0.55)
                }),
        )
        .child(
            row()
                .size(12.0, 16.0)
                .center()
                .cursor(Cursor::Grab)
                .group_opacity(0.22, 0.88)
                .child(icons::svg(&icons::GRIP, 11.0, t.text_muted)),
        )
        .child(
            row()
                .px(5.0)
                .py(1.5)
                .radius(4.0)
                .center()
                .opacity(if is_empty { 0.72 } else { 1.0 })
                .fill(if is_remote { t.host_remote_bg } else { t.host_local_bg })
                .child(
                    text(if sess.info.host_name.is_empty() {
                        "local".into()
                    } else {
                        sess.info.host_name.clone()
                    })
                    .font(TextStyle::new(9.5, 600.0))
                    .color(if is_remote { t.host_remote_fg } else { t.host_local_fg }),
                ),
        );

    if sess.is_bot {
        l1 = l1.child(icons::svg(&icons::BOT, 10.5, t.accent.alpha(0.85)));
    }

    l1 = l1
        .child(
            text(sess.info.name.clone())
                .font(if is_empty { TextStyle::new(11.5, 500.0) } else { TextStyle::new(12.0, 600.0) })
                .color(if is_empty { t.empty_sess_text } else { t.text })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(add_tab_btn);

    if !is_empty {
        l1 = l1.child(
            text(format!("{}t", sess.info.tabs.len()))
                .font(TextStyle::new(10.0, 500.0).features("'tnum' 1"))
                .color(t.text_muted),
        );
    }

    if let Some(st) = status_pill(sess.info.status, s.pulse_on, t) {
        l1 = l1.child(st);
    }

    if !is_empty {
        let sk_fold = skey.clone();
        l1 = l1.child(
            row()
                .key(format!("fold-sess-{skey}"))
                .size(18.0, 18.0)
                .radius(4.0)
                .center()
                .hover_fill(t.surface_active)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    let cur = s.persisted.fold_sessions.get(&sk_fold).copied().unwrap_or(false);
                    if cur {
                        s.persisted.fold_sessions.remove(&sk_fold);
                    } else {
                        s.persisted.fold_sessions.insert(sk_fold.clone(), true);
                    }
                    s.save();
                    s.return_focus();
                })
                .child(icons::svg(
                    if sess_folded { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN },
                    10.5,
                    t.text_muted,
                )),
        );
    }

    let mut block = col().key(format!("sess-block-{skey}")).w_full().gap(4.0).child(l1);
    if !sess_folded && !sess.info.tabs.is_empty() {
        let tab_count = sess.info.tabs.len();
        let tabs_pl = if s.effective_width_px() < 260 { 20.0 } else { 28.0 };
        let mut tabs_col = col().w_full().grow(1.0).min_w(0.0).gap(2.0);
        for tab in &sess.info.tabs {
            tabs_col = tabs_col.child(build_tab_block(s, hid, sid, is_cur, tab_count, tab, stage_c, t));
        }
        block = block.child(
            row()
                .w_full()
                .pl(tabs_pl)
                .gap(7.0)
                .child(el().w(1.0).h_full().fill(t.tree_line))
                .child(tabs_col),
        );
    }
    block
}

fn build_tab_block(
    s: &AppState,
    hid: u64,
    sid: u64,
    sess_cur: bool,
    tab_count: usize,
    tab: &TabInfo,
    stage_c: Color,
    t: ThemeColors,
) -> El {
    let tid = tab.id;
    let is_cur = sess_cur && tab.active;
    let marked = s.persisted.marked_tabs.get(&tid.to_string()).copied().unwrap_or(false);
    let has_sub = tab.panes.len() >= 2;
    let tab_folded = s.persisted.fold_tabs.get(&tid.to_string()).copied().unwrap_or(false);
    let tab_pos = tab.pos;
    let tab_cwd = tab.cwd.clone();
    let is_cmd_only = tab.is_cmd_only();

    let is_picked = matches!(
        &s.active_drag,
        Some(ActiveDrag { kind: DragKind::Tab { tab_id, .. }, .. }) if *tab_id == tid
    );
    let drop_line = match &s.active_drag {
        Some(ActiveDrag {
            kind: DragKind::Tab { session_id, .. },
            target: Some(DropTarget::TabSlot { tab_id: tt, after, .. }),
        }) if *session_id == sid && *tt == tid => Some(*after),
        _ => None,
    };

    let border_widths = match drop_line {
        Some(false) => [2.0, 0.0, 0.0, 0.0],
        Some(true) => [0.0, 0.0, 2.0, 0.0],
        None => [0.0, 0.0, 0.0, 0.0],
    };
    let tab_fill = if is_cur {
        stage_c.alpha(0.14)
    } else if is_cmd_only {
        t.cmd_tab_bg
    } else {
        t.agent_tab_bg
    };
    let tab_border = if is_cur {
        stage_c.alpha(0.35)
    } else if is_cmd_only {
        t.cmd_tab_border
    } else {
        t.agent_tab_border
    };
    let (agent_border_sides, agent_border_color) = match drop_line {
        Some(false) => ([2.0, 0.0, 0.0, 0.0], t.accent),
        Some(true) => ([0.0, 0.0, 2.0, 0.0], t.accent),
        None => ([1.0, 1.0, 1.0, 1.0], tab_border),
    };

    let mut l2 = if is_cmd_only {
        row()
            .key(format!("cmd-tab-pill-{tid}"))
            .w_frac(0.5)
            .min_w(0.0)
            .border(1.0, tab_border)
    } else {
        row()
            .key(format!("drag-tab|{sid}|{tab_pos}|{tid}"))
            .w_full()
            .border_sides(agent_border_sides, agent_border_color)
    }
    .h(24.0)
    .px(5.0)
    .gap(4.5)
    .radius(5.0)
    .center_y()
    .hover_group()
    .cursor(Cursor::Pointer)
    .opacity(if is_picked { 0.50 } else { 1.0 })
    .fill(tab_fill)
    .hover_fill(if is_cur { stage_c.alpha(0.20) } else { t.surface_hover })
    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.send(AppToBridge::FocusTab {
                host_id: hid,
                session_id: sid,
                tab_id: tid,
                pane_id: None,
            });
            s.return_focus();
        })
        .drag_threshold(5.0)
        .on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
            if tab_count >= 2 {
                handle_tab_drag(s, sid, tid, tab_pos, drag, tx);
            }
        })
        .on_secondary_press(move |s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            let is_marked = s.persisted.marked_tabs.get(&tid.to_string()).copied().unwrap_or(false);
            let mut menu = PopupMenu::new()
                .item(PopupItem::new("new_tab", "New tab"))
                .item(PopupItem::new("new_omp", "New tab omp"))
                .item(PopupItem::new(
                    "mark",
                    if is_marked { "Bỏ đánh dấu đọc ⚑" } else { "Đánh dấu để đọc ⚑" },
                ))
                .item(PopupItem::new("focus", "Focus"))
                .item(PopupItem::new("rename", "Rename"));
            if tab_count >= 2 {
                menu = menu
                    .separator()
                    .item(PopupItem::new("up", "Move Tab Up"))
                    .item(PopupItem::new("down", "Move Tab Down"));
            }
            menu = menu.separator().item(PopupItem::new("close", "Close tab"));
            let cur_pos = tab_pos;
            let cwd_for_menu = tab_cwd.clone();
            tx.popup_menu(menu, press, move |s: &mut AppState, picked, _| {
                if let Some(act) = picked {
                    if act == "new_tab" {
                        s.send(AppToBridge::NewTab {
                            host_id: hid,
                            session_id: sid,
                            host_name: None,
                            session_name: None,
                            cwd: cwd_for_menu.clone(),
                            omp: false,
                        });
                    } else if act == "new_omp" {
                        s.send(AppToBridge::NewTab {
                            host_id: hid,
                            session_id: sid,
                            host_name: None,
                            session_name: None,
                            cwd: cwd_for_menu.clone(),
                            omp: true,
                        });
                    } else if act == "mark" {
                        s.toggle_tab_mark(tid);
                    } else if act == "focus" {
                        s.send(AppToBridge::FocusTab { host_id: hid, session_id: sid, tab_id: tid, pane_id: None });
                    } else if act == "rename" {
                        s.send(AppToBridge::RenameTab { tab_id: tid });
                    } else if act == "up" && cur_pos > 1 {
                        s.reorder_tab(sid, tid, cur_pos - 1);
                    } else if act == "down" && (cur_pos as usize) < tab_count {
                        s.reorder_tab(sid, tid, cur_pos + 1);
                    } else if act == "close" {
                        s.send(AppToBridge::CloseTab { tab_id: tid });
                    }
                }
                s.return_focus();
            });
        });

    if tab_count >= 2 {
        l2 = l2.child(
            row()
                .size(10.0, 14.0)
                .center()
                .cursor(Cursor::Grab)
                .group_opacity(0.0, 0.80)
                .child(icons::svg(&icons::GRIP, 10.0, t.text_muted)),
        );
    }

    l2 = l2
        .child(tab_kind_badge(&tab.icon, tab.has_agent, 12.5, t))
        .child(
            text(format!("#{}", tab.pos))
                .font(TextStyle::new(10.5, 500.0).features("'tnum' 1"))
                .color(if is_cur { stage_c } else { t.text_muted }),
        )
        .child(
            text(tab.title.clone())
                .font(TextStyle::new(11.5, if is_cur { 600.0 } else { 400.0 }))
                .color(if is_cur {
                    t.text
                } else if is_cmd_only {
                    t.text_muted
                } else {
                    t.text_secondary
                })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );

    if has_sub {
        l2 = l2.child(
            text(format!("{}p", tab.panes.len()))
                .font(TextStyle::new(10.0, 500.0).features("'tnum' 1"))
                .color(t.text_muted),
        );
    }

    if marked {
        l2 = l2.child(
            row()
                .key(format!("mark-tab-{tid}"))
                .size(18.0, 16.0)
                .radius(999.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(t.mark_bg)
                .hover_fill(t.mark_fg.alpha(0.32))
                .help("Bỏ đánh dấu đọc")
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.toggle_tab_mark(tid);
                    s.return_focus();
                })
                .child(icons::svg(&icons::FLAG_FILLED, 10.0, t.mark_fg)),
        );
    } else {
        l2 = l2.child(
            row()
                .key(format!("mark-tab-{tid}"))
                .size(16.0, 16.0)
                .radius(4.0)
                .center()
                .cursor(Cursor::Pointer)
                .group_opacity(0.0, 0.85)
                .hover_fill(t.surface_active)
                .help("Đánh dấu để đọc")
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.toggle_tab_mark(tid);
                    s.return_focus();
                })
                .child(icons::svg(&icons::FLAG, 10.0, t.text_muted)),
        );
    }

    if let Some(st) = status_pill(tab.status, s.pulse_on, t) {
        l2 = l2.child(st);
    }

    if has_sub {
        l2 = l2.child(
            row()
                .key(format!("fold-tab-{tid}"))
                .size(16.0, 16.0)
                .radius(4.0)
                .center()
                .hover_fill(t.surface_active)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    let k = tid.to_string();
                    let cur = s.persisted.fold_tabs.get(&k).copied().unwrap_or(false);
                    if cur {
                        s.persisted.fold_tabs.remove(&k);
                    } else {
                        s.persisted.fold_tabs.insert(k, true);
                    }
                    s.save();
                    s.return_focus();
                })
                .child(icons::svg(
                    if tab_folded { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN },
                    10.0,
                    t.text_muted,
                )),
        );
    }

    let tab_row = if is_cmd_only {
        row()
            .key(format!("drag-tab|{sid}|{tab_pos}|{tid}"))
            .w_full()
            .border_sides(border_widths, t.accent)
            .child(spacer())
            .child(l2)
    } else {
        l2
    };

    let mut block = col().key(format!("tab-block-{tid}")).w_full().gap(1.5).child(tab_row);
    if has_sub && !tab_folded {
        let mut panes_col = col().w_full().grow(1.0).min_w(0.0).gap(1.0);
        for pane in &tab.panes {
            panes_col = panes_col.child(build_pane_row(s, hid, sid, tid, is_cur, pane, stage_c, t));
        }
        let panes_row = row()
            .pl(9.0)
            .gap(5.0)
            .child(el().w(1.0).h_full().fill(t.tree_line))
            .child(panes_col);
        block = block.child(if is_cmd_only {
            row()
                .w_full()
                .child(spacer())
                .child(panes_row.w_frac(0.5).min_w(0.0))
        } else {
            panes_row.w_full()
        });
    }
    block
}

fn build_pane_row(
    s: &AppState,
    hid: u64,
    sid: u64,
    tid: u64,
    tab_cur: bool,
    pane: &PaneInfo,
    stage_c: Color,
    t: ThemeColors,
) -> El {
    let pid = pane.id;
    let is_cur = tab_cur && pane.focused;
    let has_sub = pane.subtitle.as_ref().is_some_and(|sub| !sub.is_empty());

    let mut l3 = row()
        .key(format!("pane-row-{pid}"))
        .w_full()
        .h(21.0)
        .px(5.0)
        .gap(5.0)
        .radius(4.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(if is_cur { stage_c.alpha(0.11) } else { Color::TRANSPARENT })
        .hover_fill(t.surface_hover.alpha(0.75))
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.send(AppToBridge::FocusPane {
                host_id: hid,
                session_id: sid,
                tab_id: tid,
                pane_id: pid,
            });
            s.return_focus();
        })
        .on_secondary_press(move |_s: &mut AppState, press: PointerPress, tx: &mut Tx| {
            let menu = PopupMenu::new()
                .item(PopupItem::new("focus", "Focus"))
                .item(PopupItem::new("split_r", "Split right"))
                .item(PopupItem::new("split_d", "Split down"))
                .separator()
                .item(PopupItem::new("close", "Close pane"));
            tx.popup_menu(menu, press, move |s: &mut AppState, picked, _| {
                if let Some(act) = picked {
                    if act == "focus" {
                        s.send(AppToBridge::FocusPane { host_id: hid, session_id: sid, tab_id: tid, pane_id: pid });
                    } else if act == "split_r" {
                        s.send(AppToBridge::SplitPane { pane_id: pid, dir: "right".into() });
                    } else if act == "split_d" {
                        s.send(AppToBridge::SplitPane { pane_id: pid, dir: "down".into() });
                    } else if act == "close" {
                        s.send(AppToBridge::ClosePane { pane_id: pid });
                    }
                }
                s.return_focus();
            });
        })
        .child(tab_kind_badge(&pane.icon, pane.is_agent, 11.5, t));

    if has_sub {
        let sub = pane.subtitle.as_deref().unwrap_or("");
        l3 = l3
            .child(
                text(pane.title.clone())
                    .font(TextStyle::new(11.0, if is_cur { 600.0 } else { 400.0 }))
                    .color(if is_cur { t.text } else { t.text_secondary })
                    .truncate()
                    .min_w(0.0),
            )
            .child(
                text(sub.to_string())
                    .font(TextStyle::new(10.0, 400.0).mono())
                    .color(t.text_muted)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            );
    } else {
        l3 = l3.child(
            text(pane.title.clone())
                .font(TextStyle::new(11.0, if is_cur { 600.0 } else { 400.0 }))
                .color(if is_cur { t.text } else { t.text_secondary })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );
    }

    if let Some(st) = status_pill(pane.status, s.pulse_on, t) {
        l3 = l3.child(st);
    }
    l3
}

fn build_move_drawer(s: &AppState, t: ThemeColors) -> El {
    let mut list = col()
        .w_full()
        .max_h(210.0)
        .gap(3.0)
        .scroll(ScrollSpec { stick_bottom: false });

    let mode = s.persisted.bot_session_mode;
    let mut ordered_rows: Vec<(crate::protocol::SessionInfo, bool)> = s
        .all_sessions()
        .into_iter()
        .filter_map(|sess| {
            let is_bot = s.is_bot_session(&sess);
            if mode == BotSessionMode::Hidden && is_bot {
                None
            } else {
                Some((sess, is_bot))
            }
        })
        .collect();
    if mode == BotSessionMode::Grouped {
        ordered_rows.sort_by_key(|(_, is_bot)| *is_bot);
    }

    for (sess, is_bot) in ordered_rows {
        let sk = sess.skey();
        let is_empty = sess.tabs.is_empty();
        let cur_g = s.persisted.groups.get(&sk).copied().unwrap_or(GroupId::Todo);
        let mut row_el = row()
            .key(format!("mv-row-{sk}"))
            .w_full()
            .px(6.0)
            .py(4.0)
            .gap(4.0)
            .center_y()
            .radius(5.0)
            .fill(if is_empty { t.empty_sess_bg } else { t.surface })
            .border(1.0, if is_empty { t.empty_sess_border } else { Color::TRANSPARENT });
        if is_bot {
            row_el = row_el.child(icons::svg(&icons::BOT, 10.5, t.accent.alpha(0.85)));
        }
        row_el = row_el.child(
            text(format!(
                "{} · {}",
                if sess.host_name.is_empty() { "local" } else { sess.host_name.as_str() },
                sess.name
            ))
            .font(TextStyle::new(11.0, 500.0))
            .color(if is_empty { t.empty_sess_text } else { t.text })
            .truncate()
            .min_w(0.0)
            .grow(1.0),
        );
        for g in GroupId::ALL {
            let active = g == cur_g;
            let sc = t.stage_color(g);
            let sk_m = sk.clone();
            row_el = row_el.child(
                row()
                    .key(format!("mv-btn-{sk}-{}", g.id_str()))
                    .size(18.0, 18.0)
                    .radius(4.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(if active { sc.alpha(0.24) } else { t.group_bg })
                    .border(1.0, if active { sc.alpha(0.55) } else { Color::TRANSPARENT })
                    .hover_fill(sc.alpha(0.20))
                    .help(g.label())
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.move_session_to(&sk_m, g, None);
                        s.return_focus();
                    })
                    .child(
                        text(&g.label()[..1])
                            .font(TextStyle::new(9.5, 700.0))
                            .color(if active { sc } else { t.text_muted }),
                    ),
            );
        }
        list = list.child(row_el);
    }

    col()
        .key("sb-move-drawer")
        .w_full()
        .padding(7.0)
        .gap(5.0)
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("CHUYỂN CỘT NHANH")
                        .font(TextStyle::new(10.0, 700.0).tracking(0.6))
                        .color(t.text_secondary),
                )
                .child(spacer())
                .child(
                    row()
                        .size(18.0, 18.0)
                        .radius(4.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .hover_fill(t.surface_hover)
                        .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                            s.move_picker_open = false;
                            s.return_focus();
                        })
                        .child(icons::svg(&icons::CLOSE, 11.0, t.text_muted)),
                ),
        )
        .child(list)
}

fn build_filter_drawer(s: &AppState, drawer: FilterDrawer, t: ThemeColors) -> El {
    match drawer {
        FilterDrawer::Stages => {
            let mut stages_row = row().w_full().flex_wrap().gap(4.0);
            for g in GroupId::ALL {
                let on = s.persisted.is_stage_visible(g);
                let sc = t.stage_color(g);
                stages_row = stages_row.child(
                    row()
                        .key(format!("flt-stg-{}", g.id_str()))
                        .px(6.0)
                        .py(3.0)
                        .gap(4.0)
                        .radius(5.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .fill(if on { sc.alpha(0.16) } else { t.surface })
                        .border(1.0, if on { sc.alpha(0.45) } else { t.border_subtle })
                        .hover_fill(if on { sc.alpha(0.24) } else { t.surface_hover })
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            let next = !s.persisted.is_stage_visible(g);
                            s.persisted.stage_vis.insert(g, next);
                            s.save();
                            s.return_focus();
                        })
                        .child(el().size(5.5, 5.5).radius(999.0).fill(if on { sc } else { t.text_muted }))
                        .child(
                            text(g.label().to_string())
                                .font(TextStyle::new(10.0, 600.0))
                                .color(if on { sc } else { t.text_muted }),
                        ),
                );
            }
            let he = s.persisted.hide_empty;
            stages_row = stages_row.child(
                filter_toggle_chip("flt-hide-empty", "Ẩn trống", None, he, t)
                    .help("Ẩn các cột Kanban không có session")
                    .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                        s.persisted.hide_empty = !s.persisted.hide_empty;
                        s.save();
                        s.return_focus();
                    }),
            );

            let mut bot_row = row()
                .w_full()
                .flex_wrap()
                .gap(4.0)
                .center_y()
                .child(icons::svg(&icons::BOT, 11.0, t.accent))
                .child(
                    text("Bot:")
                        .font(TextStyle::new(10.0, 600.0))
                        .color(t.text_secondary),
                );
            let mode_items = [
                (
                    "flt-bot-grouped",
                    BotSessionMode::Grouped,
                    "Gom riêng các bot vào mục thu gọn ở cuối mỗi cột",
                ),
                (
                    "flt-bot-mixed",
                    BotSessionMode::Mixed,
                    "Hiển thị chung bot và session như mặc định cũ",
                ),
                (
                    "flt-bot-hidden",
                    BotSessionMode::Hidden,
                    "Ẩn hoàn toàn session của bot khỏi các cột Kanban",
                ),
            ];
            for (key, mode, tip) in mode_items {
                let on = s.persisted.bot_session_mode == mode;
                bot_row = bot_row.child(
                    filter_toggle_chip(key, mode.label(), None, on, t)
                        .key(key)
                        .help(tip)
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            s.set_bot_session_mode(mode);
                            s.return_focus();
                        }),
                );
            }

            col()
                .w_full()
                .gap(5.0)
                .padding(7.0)
                .fill(t.header_bg)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
                .child(stages_row)
                .child(el().w_full().h(1.0).fill(t.border_subtle))
                .child(bot_row)
        }
        FilterDrawer::Badges => {
            let mut r = row()
                .w_full()
                .flex_wrap()
                .gap(4.0)
                .padding(7.0)
                .fill(t.header_bg)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle);
            let bv = &s.persisted.badge_vis;
            let items: [(&'static str, &'static str, Option<Color>, &'static str, bool); 5] = [
                ("total", "Tổng", Some(t.info), "Hiện/ẩn tổng số Agent (xanh dương)", bv.total),
                ("running", "Chạy", Some(t.working_fg), "Hiện/ẩn số Agent đang chạy (vàng)", bv.running),
                ("waiting", "Chờ", Some(t.waiting_fg), "Hiện/ẩn số Agent chờ phản hồi / duyệt plan (đỏ)", bv.waiting),
                ("idle", "Idle", Some(t.unread_fg), "Hiện/ẩn số Agent đang idle (xanh lá)", bv.idle),
                ("hide_zero", "Ẩn 0", None, "Ẩn các số đếm bằng 0", bv.hide_zero),
            ];
            for (id, label, dot, tip, on) in items {
                r = r.child(
                    filter_toggle_chip(id, label, dot, on, t)
                        .help(tip)
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            match id {
                                "total" => s.persisted.badge_vis.total = !s.persisted.badge_vis.total,
                                "running" => s.persisted.badge_vis.running = !s.persisted.badge_vis.running,
                                "waiting" => s.persisted.badge_vis.waiting = !s.persisted.badge_vis.waiting,
                                "idle" => s.persisted.badge_vis.idle = !s.persisted.badge_vis.idle,
                                "hide_zero" => s.persisted.badge_vis.hide_zero = !s.persisted.badge_vis.hide_zero,
                                _ => {}
                            }
                            s.save();
                            s.return_focus();
                        }),
                );
            }
            r
        }
    }
}

fn filter_toggle_chip(
    id: &'static str,
    label: &'static str,
    dot: Option<Color>,
    on: bool,
    t: ThemeColors,
) -> El {
    let mut chip = row()
        .key(format!("flt-bdg-{id}"))
        .px(6.0)
        .py(3.0)
        .gap(4.0)
        .radius(5.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(if on { t.accent.alpha(0.18) } else { t.surface })
        .border(1.0, if on { t.accent.alpha(0.50) } else { t.border_subtle })
        .hover_fill(if on { t.accent.alpha(0.26) } else { t.surface_hover });
    if let Some(dc) = dot {
        chip = chip.child(
            el().size(5.5, 5.5)
                .radius(999.0)
                .fill(if on { dc } else { dc.alpha(0.40) }),
        );
    }
    if on {
        chip = chip.child(icons::svg(&icons::CHECK, 10.0, t.accent));
    }
    chip.child(
        text(label)
            .font(TextStyle::new(10.0, 600.0))
            .color(if on { t.accent } else { t.text_muted }),
    )
}

fn build_dock(s: &AppState, t: ThemeColors) -> El {
    if s.persisted.effective_sidebar_tab() == SidebarTab::Bots {
        return row()
            .key("sb-dock-bots")
            .w_full()
            .h(34.0)
            .px(7.0)
            .gap(4.0)
            .center_y()
            .fill(t.header_bg)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
            .child(
                dock_action_btn(
                    "dock-new-bot",
                    "Tạo Bot mới",
                    &icons::PLUS,
                    "Tạo Bot",
                    s.bot_create_open,
                    true,
                    t,
                )
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.bot_create_open = !s.bot_create_open;
                    if s.bot_create_open {
                        if let Some(f) = &s.focus_tern {
                            f(true);
                        }
                        tx.focus("bot-create-name", false);
                    } else {
                        tx.blur();
                        s.return_focus();
                    }
                }),
            )
            .child(
                dock_action_btn(
                    "dock-bots-ny",
                    "Mở hộp thư Needs You",
                    &icons::INBOX,
                    &format!("Chờ ({})", s.bots.needs_you_total),
                    false,
                    false,
                    t,
                )
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.overview_tab = crate::state::OverviewTab::NeedsYou;
                    overview::open_or_focus(s, tx);
                }),
            )
            .child(spacer())
            .child(
                dock_action_btn(
                    "dock-bots-ov",
                    "Mở Bots trong Tổng quan",
                    &icons::LAYOUT_GRID,
                    "Chi tiết",
                    false,
                    false,
                    t,
                )
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.overview_tab = crate::state::OverviewTab::Bots;
                    overview::open_or_focus(s, tx);
                }),
            );
    }

    row()
        .key("sb-dock")
        .w_full()
        .h(34.0)
        .px(7.0)
        .gap(4.0)
        .center_y()
        .fill(t.header_bg)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .child(
            dock_action_btn("dock-new-sess", "Tạo session mới", &icons::PLUS, "Session", false, true, t)
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    s.send(AppToBridge::NewSession {
                        stage: GroupId::Todo,
                        prompt_name: true,
                        name: None,
                    });
                }),
        )
        .child(
            dock_action_btn(
                "dock-move",
                "Chuyển cột nhanh",
                &icons::MOVE_HORIZ,
                "Move",
                s.move_picker_open,
                false,
                t,
            )
            .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                s.move_picker_open = !s.move_picker_open;
                s.return_focus();
            }),
        )
        .child(spacer())
        .child(
            dock_action_btn(
                "dock-stages",
                "Hiện/ẩn cột Kanban",
                &icons::COLUMNS,
                "Cột",
                s.filter_drawer == Some(FilterDrawer::Stages),
                false,
                t,
            )
            .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                s.filter_drawer = if s.filter_drawer == Some(FilterDrawer::Stages) {
                    None
                } else {
                    Some(FilterDrawer::Stages)
                };
                s.return_focus();
            }),
        )
        .child(
            dock_action_btn(
                "dock-badges",
                "Hiện/ẩn bộ đếm agent",
                &icons::SLIDERS,
                "Đếm",
                s.filter_drawer == Some(FilterDrawer::Badges),
                false,
                t,
            )
            .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                s.filter_drawer = if s.filter_drawer == Some(FilterDrawer::Badges) {
                    None
                } else {
                    Some(FilterDrawer::Badges)
                };
                s.return_focus();
            }),
        )
}

fn build_resize_handle(s: &AppState, t: ThemeColors) -> El {
    let dragging = s.resizing_width.is_some();
    let indicator = el()
        .w(2.0)
        .h_full()
        .radius(1.0)
        .fill(if dragging { t.accent } else { Color::TRANSPARENT })
        .group_fill(if dragging { t.accent } else { t.accent.alpha(0.65) });

    row()
        .key("sb-resize-edge")
        .w(5.0)
        .h_full()
        .center()
        .hover_group()
        .cursor(Cursor::ResizeColumn)
        .fill(Color::TRANSPARENT)
        .child(indicator)
        .on_drag(|s: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            let scale = if s.insets.scale > 0.25 { s.insets.scale } else { 1.0 };
            let screen_x = crate::win32_dock::cursor_screen_x()
                .or_else(|| drag.screen_point().map(|(x, _)| x));
            match drag.phase {
                Phase::Down => {
                    if let Some(sx) = screen_x {
                        let cur_w = s.effective_width_px();
                        s.resize_anchor = Some((sx, cur_w));
                        s.resizing_width = Some(cur_w);
                        if let Some(f) = &s.set_resizing {
                            f(true);
                        }
                    }
                }
                Phase::Move => {
                    if let (Some(sx), Some((start_x, start_w))) = (screen_x, s.resize_anchor) {
                        let delta_logical = (sx - start_x) as f32 / scale;
                        let raw = match s.persisted.side {
                            Side::Left => start_w as f32 + delta_logical,
                            Side::Right => start_w as f32 - delta_logical,
                        };
                        let clamped = PersistedState::clamp_width(
                            raw.round().clamp(MIN_WIDTH_PX as f32, MAX_WIDTH_PX as f32) as u32,
                            s.insets.viewport_w,
                        );
                        if s.resizing_width != Some(clamped) {
                            s.resizing_width = Some(clamped);
                            s.sync_dock_css_and_window();
                        }
                    }
                }
                Phase::Up => {
                    if !drag.cancelled()
                        && let Some(w) = s.resizing_width
                    {
                        s.persisted.width_px = w;
                        s.save();
                    }
                    s.resize_anchor = None;
                    s.resizing_width = None;
                    if let Some(f) = &s.set_resizing {
                        f(false);
                    }
                    s.sync_dock_css_and_window();
                    s.return_focus();
                }
            }
        })
}

fn handle_session_drag(s: &mut AppState, skey: &str, drag: &mut Drag, tx: &mut Tx) {
    match drag.phase {
        Phase::Down => {
            s.active_drag = Some(ActiveDrag {
                kind: DragKind::Session { skey: skey.to_string() },
                target: None,
            });
        }
        Phase::Move => {
            let [wx, wy] = drag.window_point();
            let src = skey.to_string();
            tx.elements_at(wx, wy, move |s: &mut AppState, hits: Vec<Picked>, _| {
                let target = resolve_session_drop(&src, &hits);
                if let Some(d) = &mut s.active_drag {
                    d.target = target;
                }
            });
        }
        Phase::Up => {
            let drag_state = s.active_drag.take();
            if !drag.cancelled()
                && let Some(ActiveDrag {
                    kind: DragKind::Session { skey: src },
                    target: Some(t),
                }) = drag_state
            {
                match t {
                    DropTarget::GroupHeader(g) => s.move_session_to(&src, g, Some(1)),
                    DropTarget::SessionSlot { group, target_pos, .. } => {
                        s.move_session_to(&src, group, Some(target_pos));
                    }
                    DropTarget::TabSlot { .. } => {}
                }
            }
            s.return_focus();
        }
    }
}

fn handle_tab_drag(
    s: &mut AppState,
    session_id: u64,
    tab_id: u64,
    from_pos: u32,
    drag: &mut Drag,
    tx: &mut Tx,
) {
    match drag.phase {
        Phase::Down => {
            s.active_drag = Some(ActiveDrag {
                kind: DragKind::Tab { session_id, tab_id, from_pos },
                target: None,
            });
        }
        Phase::Move => {
            let [wx, wy] = drag.window_point();
            tx.elements_at(wx, wy, move |s: &mut AppState, hits: Vec<Picked>, _| {
                let target = resolve_tab_drop(session_id, tab_id, from_pos, &hits);
                if let Some(d) = &mut s.active_drag {
                    d.target = target;
                }
            });
        }
        Phase::Up => {
            let drag_state = s.active_drag.take();
            if !drag.cancelled()
                && let Some(ActiveDrag {
                    kind: DragKind::Tab { session_id: sid, tab_id: tid, .. },
                    target: Some(DropTarget::TabSlot { target_pos, .. }),
                }) = drag_state
            {
                s.reorder_tab(sid, tid, target_pos);
            }
            s.return_focus();
        }
    }
}

fn resolve_session_drop(src_skey: &str, hits: &[Picked]) -> Option<DropTarget> {
    for h in hits {
        let Some(k) = h.key() else { continue };
        if let Some(rest) = k.strip_prefix("drag-sess|") {
            let mut parts = rest.splitn(3, '|');
            let grp_s = parts.next()?;
            let pos_s = parts.next()?;
            let target_skey = parts.next()?;
            if target_skey == src_skey {
                continue;
            }
            let group = GroupId::from_str_id(grp_s)?;
            let pos: usize = pos_s.parse().ok()?;
            let rect = h.rect();
            let local_y = h.local()[1];
            let after = local_y > rect[3] * 0.5;
            let target_pos = if after { pos + 1 } else { pos };
            return Some(DropTarget::SessionSlot {
                group,
                skey: target_skey.to_string(),
                after,
                target_pos,
            });
        }
        if let Some(grp_s) = k
            .strip_prefix("drag-grp|")
            .or_else(|| k.strip_prefix("drag-grp-bots|"))
            && let Some(group) = GroupId::from_str_id(grp_s)
        {
            return Some(DropTarget::GroupHeader(group));
        }
    }
    None
}

fn resolve_tab_drop(
    src_sid: u64,
    src_tid: u64,
    _from_pos: u32,
    hits: &[Picked],
) -> Option<DropTarget> {
    for h in hits {
        let Some(k) = h.key() else { continue };
        if let Some(rest) = k.strip_prefix("drag-tab|") {
            let mut parts = rest.splitn(3, '|');
            let sid: u64 = parts.next()?.parse().ok()?;
            let pos: u32 = parts.next()?.parse().ok()?;
            let tid: u64 = parts.next()?.parse().ok()?;
            if sid != src_sid || tid == src_tid {
                continue;
            }
            let rect = h.rect();
            let after = h.local()[1] > rect[3] * 0.5;
            let target_pos = if after { pos } else { pos.max(1) };
            return Some(DropTarget::TabSlot {
                session_id: sid,
                tab_id: tid,
                after,
                target_pos,
            });
        }
    }
    None
}

impl AppState {
    pub fn return_focus(&self) {
        if let Some(f) = &self.focus_tern {
            f(false);
        }
    }
}

pub fn tooltip_look(t: ThemeColors) -> HelpLook {
    let fill = if t.dark { t.surface_hover } else { t.surface };
    let ring = if t.dark { Color::WHITE.alpha(0.16) } else { t.border };
    HelpLook::system(t.dark)
        .fill(fill)
        .ink(t.text)
        .ring(1.0, ring)
        .radius(6.0)
        .padding(8.0, 5.0)
        .font(TextStyle::new(11.0, 500.0).lh(15.0))
        .gap(5.0)
        .delay(0.15)
        .skip_delay(0.35)
        .arrow(0.0)
}

pub fn count_badge(count: u32, fg: Color, bg: Color, tip: String, alpha: f32) -> El {
    row()
        .h(16.0)
        .min_w(18.0)
        .px(5.0)
        .radius(999.0)
        .center()
        .opacity(alpha)
        .fill(bg)
        .border(1.0, if count > 0 { fg.alpha(0.28) } else { Color::TRANSPARENT })
        .hover_fill(if count > 0 { fg.alpha(0.28) } else { bg })
        .help(tip)
        .child(
            text(count.to_string())
                .font(TextStyle::new(9.5, 700.0).features("'tnum' 1"))
                .color(fg),
        )
}

pub fn pill_chip(label: String, fg: Color, bg: Color) -> El {
    row()
        .h(16.0)
        .px(5.0)
        .radius(999.0)
        .center()
        .fill(bg)
        .child(
            text(label)
                .font(TextStyle::new(9.5, 600.0).features("'tnum' 1"))
                .color(fg),
        )
}

pub fn status_pill(status: ItemStatus, pulse_on: bool, t: ThemeColors) -> Option<El> {
    let (fg, bg) = t.status_colors(status)?;
    let alpha = match status {
        ItemStatus::Working | ItemStatus::Waiting | ItemStatus::Unread => {
            if pulse_on { 1.0 } else { 0.42 }
        }
        ItemStatus::Read => 0.85,
        ItemStatus::None => 0.0,
    };
    let tip = match status {
        ItemStatus::Working => "Trạng thái: Agent đang chạy",
        ItemStatus::Waiting => "Trạng thái: Agent chờ phản hồi / duyệt plan",
        ItemStatus::Unread => "Trạng thái: Agent đã xong (chưa xem)",
        ItemStatus::Read => "Trạng thái: Agent đang idle (đã xem)",
        ItemStatus::None => "",
    };
    let inner = match status {
        ItemStatus::Waiting => icons::svg(&icons::ALERT_DOT, 10.0, fg),
        ItemStatus::Unread => icons::svg(&icons::SPARKLE, 10.0, fg),
        ItemStatus::Working => el().size(6.0, 6.0).radius(999.0).fill(fg),
        ItemStatus::Read => icons::svg(&icons::CHECK, 9.0, fg),
        ItemStatus::None => el(),
    };
    Some(
        row()
            .size(16.0, 16.0)
            .radius(999.0)
            .center()
            .opacity(alpha)
            .fill(bg)
            .border(1.0, fg.alpha(0.35))
            .help(tip)
            .child(inner),
    )
}

pub fn tab_kind_badge(icon: &str, is_agent: bool, size: f32, t: ThemeColors) -> El {
    let claude_fg = Color::from_oklab([0.75, 0.12, 0.08, 1.0]);
    let agy_fg = Color::from_oklab([0.74, -0.02, -0.14, 1.0]);
    let (ic, fg) = match icon {
        "app-omp" => (&icons::AGENT_OMP, t.accent),
        "app-agy" => (&icons::AGENT_AGY, agy_fg),
        "app-claude" => (&icons::AGENT_CLAUDE, claude_fg),
        "app-codex" => (&icons::AGENT_CODEX, t.unread_fg),
        "mi-gemini-ai" => (&icons::AGENT_GEMINI, t.info),
        "provider-opencode" => (&icons::AGENT_OPENCODE, t.working_fg),
        "app-hermes" | "sparkle" => (&icons::SPARKLE, t.working_fg),
        "branch" => (&icons::GIT_BRANCH, t.text_muted),
        "file-code" => (&icons::FILE_CODE, t.text_muted),
        "globe" => (&icons::GLOBE, t.info),
        "database" => (&icons::DATABASE, t.text_muted),
        "cpu" => (&icons::CPU, t.text_muted),
        "monitor" => (&icons::MONITOR, t.text_muted),
        "note" => (&icons::NOTEBOOK, t.text_muted),
        _ if is_agent => (&icons::SPARKLE, t.accent),
        _ => (&icons::TERMINAL, t.text_muted),
    };
    icons::svg(ic, size, fg)
}
