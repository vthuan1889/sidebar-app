use rune::tok::TextStyle;
use rune::{
    Color, Cursor, Cx, El, Key, KeyEvent, PopupItem, PopupMenu, PointerPress, ScrollSpec,
    SharedWindowSpec, Tx, WindowOptions, col, el, row, spacer, text,
};

use crate::icons;
use crate::protocol::{AppToBridge, GroupId};
use crate::state::{AppState, AttentionItem, OrderedSession};
use crate::theme::ThemeColors;
use crate::ui::{count_badge, pill_chip, status_pill, tab_kind_badge, tooltip_look};

pub const OVERVIEW_KEY: &str = "overview";

pub fn open_or_focus(s: &mut AppState, tx: &mut Tx) {
    if s.overview_open {
        tx.focus_window(OVERVIEW_KEY);
        return;
    }
    s.overview_open = true;
    let spec = window_spec(s);
    tx.open_shared_window(spec);
}

pub fn window_spec(_s: &AppState) -> SharedWindowSpec<AppState> {
    SharedWindowSpec::new(OVERVIEW_KEY, "Kanban Tổng quan & Agent chờ", (1460.0, 820.0), view)
        .min_size((720.0, 480.0))
        .centered()
        .options(WindowOptions {
            resizable: true,
            ..Default::default()
        })
        .on_key(|_s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                tx.close_window();
                return true;
            }
            false
        })
        .on_close(|s: &mut AppState, _tx: &mut Tx| {
            s.overview_open = false;
        })
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = ThemeColors::resolve(s.snapshot.theme_dark);
    cx.help_look(tooltip_look(t));
    let (by_group, counts) = s.grouped_sessions("");
    let attention = s.collect_attention();

    let total_running: u32 = counts.values().map(|c| c.running).sum();
    let total_waiting: u32 = counts.values().map(|c| c.waiting).sum();

    let mut header = row()
        .key("ov-header")
        .w_full()
        .h(42.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(icons::svg(&icons::KANBAN, 15.0, t.accent))
        .child(
            text("Kanban Tổng quan")
                .font(TextStyle::new(13.0, 600.0))
                .color(t.text),
        )
        .child(
            pill_chip(
                {
                    let total_sessions = s.all_sessions().len();
                    format!("{total_sessions} sessions")
                },
                t.text_secondary,
                t.chip_muted_bg,
            )
            .help(format!(
                "Tổng {} session trên tất cả host",
                s.all_sessions().len()
            )),
        );

    if total_running > 0 {
        header = header.child(
            pill_chip(format!("{total_running} chạy"), t.working_fg, t.working_bg)
                .help(format!("Agent đang chạy: {total_running}")),
        );
    }
    if total_waiting > 0 {
        header = header.child(
            pill_chip(format!("{total_waiting} chờ"), t.waiting_fg, t.waiting_bg)
                .help(format!("Agent chờ phản hồi / duyệt plan: {total_waiting}")),
        );
    }

    header = header
        .child(spacer())
        .child(
            row()
                .key("ov-new-sess")
                .h(26.0)
                .px(10.0)
                .gap(5.0)
                .radius(6.0)
                .center()
                .cursor(Cursor::Pointer)
                .press_offset(0.0, 1.0)
                .fill(t.accent.alpha(0.16))
                .border(1.0, t.accent.alpha(0.40))
                .hover_fill(t.accent.alpha(0.26))
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    s.send(AppToBridge::NewSession {
                        stage: GroupId::Todo,
                        prompt_name: true,
                        name: None,
                    });
                })
                .child(icons::svg(&icons::PLUS, 12.0, t.accent))
                .child(text("Session").font(TextStyle::new(11.5, 600.0)).color(t.accent)),
        )
        .child(
            row()
                .key("ov-refresh")
                .h(26.0)
                .px(9.0)
                .gap(5.0)
                .radius(6.0)
                .center()
                .cursor(Cursor::Pointer)
                .press_offset(0.0, 1.0)
                .fill(Color::TRANSPARENT)
                .border(1.0, t.border_subtle)
                .hover_fill(t.surface_hover)
                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                    s.send(AppToBridge::RequestRefresh);
                })
                .child(icons::svg(&icons::REFRESH, 12.0, t.text_secondary))
                .child(text("Làm mới").font(TextStyle::new(11.5, 500.0)).color(t.text_secondary)),
        );

    let mut columns = row()
        .key("ov-columns")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .padding(8.0)
        .scroll_x();

    for g in GroupId::ALL {
        let sessions = by_group.get(&g).map(Vec::as_slice).unwrap_or(&[]);
        if s.is_group_hidden(g, sessions.len()) {
            continue;
        }
        let gc = &counts[&g];
        let stage_c = t.stage_color(g);

        let mut col_head = row()
            .key(format!("ov-col-head-{}", g.id_str()))
            .w_full()
            .h(30.0)
            .px(6.0)
            .gap(4.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
            .child(el().size(6.0, 6.0).radius(999.0).fill(stage_c))
            .child(
                text(g.label())
                    .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                    .color(stage_c),
            )
            .child(
                pill_chip(sessions.len().to_string(), t.text_secondary, t.chip_muted_bg)
                    .help(format!("{} session trong {}", sessions.len(), g.label())),
            )
            .child(spacer());

        if gc.running > 0 {
            let alpha = if s.pulse_on { 1.0 } else { 0.62 };
            col_head = col_head.child(count_badge(
                gc.running,
                t.working_fg,
                t.working_bg,
                format!("Agent đang chạy: {}", gc.running),
                alpha,
            ));
        }
        if gc.waiting > 0 {
            let alpha = if s.pulse_on { 1.0 } else { 0.58 };
            col_head = col_head.child(count_badge(
                gc.waiting,
                t.waiting_fg,
                t.waiting_bg,
                format!("Agent chờ phản hồi / duyệt plan: {}", gc.waiting),
                alpha,
            ));
        }

        let mut cards = col()
            .w_full()
            .min_w(0.0)
            .grow(1.0)
            .min_h(0.0)
            .gap(7.0)
            .padding(7.0)
            .scroll(ScrollSpec { stick_bottom: false });
        if sessions.is_empty() {
            cards = cards.child(
                text("Không có session")
                    .font(TextStyle::new(11.0, 400.0))
                    .color(t.text_muted.alpha(0.7))
                    .px(6.0)
                    .py(4.0),
            );
        } else {
            for sess in sessions {
                cards = cards.child(build_overview_card(s, sess, stage_c, t));
            }
        }

        let col_box = col()
            .key(format!("ov-col-{}", g.id_str()))
            .w(188.0)
            .h_full()
            .radius(10.0)
            .clip_rounded(10.0)
            .fill(t.group_bg)
            .border(1.0, t.border_subtle)
            .child(el().w_full().h(2.5).fill(stage_c))
            .child(col_head)
            .child(cards);
        columns = columns.child(col_box);
    }

    let board_pane = col()
        .key("ov-board-pane")
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(columns);

    let wait_pane = build_waiting_panel(s, &attention, t);

    let body = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(board_pane)
        .child(el().w(1.0).h_full().fill(t.border_subtle))
        .child(wait_pane);

    col()
        .key("ov-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(header)
        .child(body)
}

fn build_overview_card(
    s: &AppState,
    sess: &OrderedSession,
    stage_c: Color,
    t: ThemeColors,
) -> El {
    let sid = sess.info.id;
    let hid = sess.info.host_id;
    let skey = sess.skey.clone();
    let is_remote = sess.info.host_kind == "remote";
    let is_cur = sess.info.current;
    let is_empty = sess.info.tabs.is_empty();
    let is_dormant = sess.info.dormant;
    let host_name_opt = Some(if sess.info.host_name.is_empty() {
        "local".to_string()
    } else {
        sess.info.host_name.clone()
    });
    let sess_name = sess.info.name.clone();
    let saved_cwd = s.saved_cwd(&skey);

    let mut head = row()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .center_y()
        .child(
            row()
                .px(4.5)
                .py(1.0)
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
                    .font(TextStyle::new(9.0, 600.0))
                    .color(if is_remote { t.host_remote_fg } else { t.host_local_fg }),
                ),
        )
        .child(
            text(sess.info.name.clone())
                .font(if is_empty { TextStyle::new(11.5, 500.0) } else { TextStyle::new(11.5, 600.0) })
                .color(if is_empty { t.empty_sess_text } else { t.text })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );

    if let Some(badge) = status_pill(sess.info.status, s.pulse_on, t) {
        head = head.child(badge);
    }
    let add_btn = {
        let h_btn = host_name_opt.clone();
        let n_btn = sess_name.clone();
        let c_btn = saved_cwd.clone();
        let base = row()
            .key(format!("ov-add-tab-{skey}"))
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
            });
        if is_empty {
            base.fill(t.accent.alpha(0.12))
                .border(1.0, t.accent.alpha(0.28))
                .hover_fill(t.accent.alpha(0.24))
                .help("Mở tab mới")
                .child(icons::svg(&icons::PLUS, 11.0, t.accent))
        } else {
            base.group_opacity(0.35, 1.0)
                .hover_fill(t.surface_active)
                .help("Tạo tab mới trong session")
                .child(icons::svg(&icons::PLUS, 11.0, t.text_secondary))
        }
    };
    head = head.child(add_btn);

    let (rim_t, rim_b) = if is_cur {
        (stage_c.alpha(0.65), stage_c.alpha(0.45))
    } else {
        (t.rim_top, t.rim_bottom)
    };

    let mut card_base = col()
        .key(format!("ov-card-{skey}"))
        .w_full()
        .min_w(0.0)
        .padding(8.0)
        .gap(5.0)
        .radius(8.0)
        .hover_group()
        .cursor(Cursor::Pointer);
    card_base = if is_empty {
        card_base
            .fill(if is_cur { stage_c.alpha(0.11) } else { t.empty_sess_bg })
            .border(1.0, if is_cur { stage_c.alpha(0.35) } else { t.empty_sess_border })
            .hover_fill(if is_cur { stage_c.alpha(0.17) } else { t.empty_sess_hover })
    } else {
        card_base
            .fill(if is_cur { stage_c.alpha(0.14) } else { t.surface })
            .border_gradient(1.0, rim_t, rim_b)
            .shadow(2.0, 8.0, t.shadow_card)
            .hover_fill(if is_cur { stage_c.alpha(0.20) } else { t.surface_hover })
    };

    let mut card = card_base
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            if !is_dormant {
                s.send(AppToBridge::FocusSession { host_id: hid, session_id: sid });
            }
        })
        .on_secondary_press({
            let sk = skey.clone();
            let cur_grp = sess.group;
            let locked = sess.info.locked;
            let host_opt = host_name_opt.clone();
            let sname = sess_name.clone();
            let scwd = saved_cwd.clone();
            move |_s: &mut AppState, press: PointerPress, tx: &mut Tx| {
                let mut menu = PopupMenu::new()
                    .item(PopupItem::new("new_tab", "New tab"))
                    .item(PopupItem::new("new_omp", "New tab omp"))
                    .item(PopupItem::new("rename", "Rename"))
                    .separator();
                for g in GroupId::ALL {
                    menu = menu.item(
                        PopupItem::new(format!("mv:{}", g.id_str()), format!("Move to {}", g.label()))
                            .checked(g == cur_grp),
                    );
                }
                if is_dormant {
                    menu = menu.separator().item(PopupItem::new("close", "Xóa session"));
                } else if !locked {
                    menu = menu.separator().item(PopupItem::new("close", "Close session"));
                }
                let sk_move = sk.clone();
                let h_act = host_opt.clone();
                let n_act = sname.clone();
                let c_act = scwd.clone();
                tx.popup_menu(menu, press, move |s: &mut AppState, picked, _| {
                    let Some(act) = picked else { return };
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
                    } else if act == "rename" {
                        s.send(AppToBridge::RenameSession {
                            session_id: sid,
                            old_skey: Some(sk_move.clone()),
                            old_name: Some(n_act.clone()),
                        });
                    } else if act == "close" {
                        s.remove_saved_session(&sk_move);
                        if !is_dormant {
                            s.send(AppToBridge::CloseSession { session_id: sid });
                        }
                    } else if let Some(gid) = act.strip_prefix("mv:").and_then(GroupId::from_str_id) {
                        s.move_session_to(&sk_move, gid, None);
                    }
                });
            }
        })
        .child(head);

    for tab in &sess.info.tabs {
        let tid = tab.id;
        let marked = s.persisted.marked_tabs.get(&tid.to_string()).copied().unwrap_or(false);
        let mut trow = row()
            .key(format!("ov-tab-{tid}"))
            .w_full()
            .min_w(0.0)
            .h(22.0)
            .px(4.0)
            .gap(4.0)
            .radius(4.0)
            .center_y()
            .fill(if is_cur && tab.active { stage_c.alpha(0.16) } else { Color::TRANSPARENT })
            .hover_fill(t.surface_active)
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                s.send(AppToBridge::FocusTab { host_id: hid, session_id: sid, tab_id: tid, pane_id: None });
            })
            .child(tab_kind_badge(&tab.icon, tab.has_agent, 12.0, t))
            .child(
                text(format!("#{}", tab.pos))
                    .font(TextStyle::new(10.0, 500.0).features("'tnum' 1"))
                    .color(if is_cur && tab.active { stage_c } else { t.text_muted }),
            )
            .child(
                text(tab.title.clone())
                    .font(TextStyle::new(11.0, if is_cur && tab.active { 600.0 } else { 400.0 }))
                    .color(if is_cur && tab.active { t.text } else { t.text_secondary })
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            );
        if marked {
            trow = trow.child(
                row()
                    .key(format!("ov-mark-{tid}"))
                    .size(16.0, 16.0)
                    .radius(999.0)
                    .center()
                    .fill(t.mark_bg)
                    .hover_fill(t.mark_fg.alpha(0.3))
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.toggle_tab_mark(tid);
                    })
                    .child(icons::svg(&icons::FLAG_FILLED, 9.5, t.mark_fg)),
            );
        }
        if let Some(st) = status_pill(tab.status, s.pulse_on, t) {
            trow = trow.child(st);
        }
        card = card.child(trow);
    }

    card
}

fn build_waiting_panel(
    _s: &AppState,
    att: &crate::state::OverviewAttention,
    t: ThemeColors,
) -> El {
    let mut list = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(10.0)
        .gap(10.0)
        .scroll(ScrollSpec { stick_bottom: false });

    list = list.child(attention_section(
        "AGENT ĐANG CHỜ",
        &icons::ALERT_DOT,
        &att.waiting,
        t.waiting_fg,
        t.waiting_bg,
        "Không có agent đang chờ trả lời/duyệt plan.",
        false,
        t,
    ));
    list = list.child(attention_section(
        "AI AGENT CHƯA XEM",
        &icons::SPARKLE,
        &att.unread,
        t.unread_fg,
        t.unread_bg,
        "Không có agent làm xong chưa xem.",
        false,
        t,
    ));
    list = list.child(attention_section(
        "TAB ĐANG ĐÁNH DẤU",
        &icons::FLAG_FILLED,
        &att.marked,
        t.mark_fg,
        t.mark_bg,
        "Chưa đánh dấu tab nào (bấm cờ trên tab).",
        true,
        t,
    ));

    col()
        .key("ov-wait-pane")
        .w(278.0)
        .h_full()
        .min_h(0.0)
        .fill(t.bg)
        .child(
            row()
                .w_full()
                .h(32.0)
                .px(12.0)
                .gap(6.0)
                .center_y()
                .fill(t.header_bg)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
                .child(icons::svg(&icons::ALERT_DOT, 12.5, t.waiting_fg))
                .child(
                    text("AGENT CHỜ & ĐÁNH DẤU")
                        .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                        .color(t.text),
                ),
        )
        .child(list)
}

fn attention_section(
    title: &'static str,
    icon: &'static rune::Icon,
    items: &[AttentionItem],
    accent_fg: Color,
    accent_bg: Color,
    empty_msg: &'static str,
    allow_unmark: bool,
    t: ThemeColors,
) -> El {
    let mut box_col = col()
        .w_full()
        .padding(9.0)
        .gap(6.0)
        .radius(9.0)
        .fill(t.group_bg)
        .border(1.0, t.border_subtle)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icons::svg(icon, 11.5, accent_fg))
                .child(
                    text(title)
                        .font(TextStyle::new(10.0, 700.0).tracking(0.6))
                        .color(accent_fg),
                )
                .child(pill_chip(items.len().to_string(), accent_fg, accent_bg)),
        );

    if items.is_empty() {
        box_col = box_col.child(
            text(empty_msg)
                .font(TextStyle::new(11.0, 400.0))
                .color(t.text_muted.alpha(0.75))
                .py(2.0),
        );
        return box_col;
    }

    for (idx, it) in items.iter().enumerate() {
        let hid = it.host_id;
        let sid = it.session_id;
        let tid = it.tab_id;
        let pid = it.pane_id;
        let mut r = row()
            .key(format!("att-{title}-{idx}"))
            .w_full()
            .min_w(0.0)
            .padding(7.0)
            .gap(7.0)
            .radius(6.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(t.surface)
            .border(1.0, t.border_subtle)
            .hover_fill(t.surface_hover)
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                s.send(AppToBridge::FocusTab {
                    host_id: hid,
                    session_id: sid,
                    tab_id: tid,
                    pane_id: pid,
                });
            })
            .child(el().w(2.5).h(24.0).radius(999.0).fill(accent_fg))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(format!("{} · {} · #{}", it.host_name, it.session_name, it.tab_pos))
                            .font(TextStyle::new(11.0, 600.0).features("'tnum' 1"))
                            .color(t.text)
                            .truncate()
                            .min_w(0.0),
                    )
                    .child(
                        text(format!("{} — {}", it.tab_title, it.detail))
                            .font(TextStyle::new(10.5, 400.0))
                            .color(t.text_secondary)
                            .truncate()
                            .min_w(0.0),
                    ),
            );
        if allow_unmark {
            r = r.child(
                row()
                    .key(format!("att-unmark-{tid}"))
                    .size(22.0, 22.0)
                    .radius(5.0)
                    .center()
                    .fill(t.mark_bg)
                    .hover_fill(t.mark_fg.alpha(0.32))
                    .help("Bỏ đánh dấu đọc")
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.toggle_tab_mark(tid);
                    })
                    .child(icons::svg(&icons::FLAG_FILLED, 10.5, t.mark_fg)),
            );
        }
        box_col = box_col.child(r);
    }
    box_col
}
