use std::collections::HashSet;

use rune::tok::TextStyle;
use rune::{
    Color, Cursor, El, Key, KeyEvent, PopupItem, PopupMenu, PointerPress, ScrollSpec, Tx, col, el,
    row, spacer, text, text_input,
};
use tern_bot_proto::{
    AutomationSummary, BotAgent, BotGroupSummary, BotMemberSummary, BotRole, BotRunStatus,
    BotSummary, ConnectorSummary, HostBotStatus, HostTransportKind, RemoteInstallState, RunSummary,
    WorkItemStatus, WorkItemSummary,
};

use crate::icons;
use crate::overview;
use crate::protocol::AppToBridge;
use crate::state::{
    AppState, AutoFormMode, AutoGroupsSubTab, BotDetailTab, CronMode, CronPopupGrid, OverviewTab,
    describe_cron_human, format_trigger_spec_display, is_cron_trigger_kind, raw_cron_expr,
    trigger_spec_meta,
};
use crate::theme::ThemeColors;
use crate::ui::{count_badge, pill_chip, tab_kind_badge};

fn toggle_switch(
    key: String,
    on: bool,
    busy: bool,
    help: String,
    t: ThemeColors,
    on_toggle: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let track_fill = if busy {
        t.accent.alpha(0.38)
    } else if on {
        t.unread_fg.alpha(0.32)
    } else {
        t.chip_muted_bg
    };
    let track_border = if busy {
        t.accent
    } else if on {
        t.unread_fg.alpha(0.75)
    } else {
        t.border
    };
    let knob_color = if busy {
        t.accent
    } else if on {
        t.unread_fg
    } else {
        t.text_muted
    };
    let knob = el()
        .size(11.0, 11.0)
        .radius(999.0)
        .fill(knob_color);

    let mut track = row()
        .key(key)
        .size(28.0, 15.0)
        .px(2.0)
        .radius(999.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(track_fill)
        .border(1.0, track_border)
        .hover_fill(if on {
            t.unread_fg.alpha(0.45)
        } else {
            t.surface_hover
        })
        .help(help)
        .on_press_tx(on_toggle);
    if on {
        track = track.child(spacer()).child(knob);
    } else {
        track = track.child(knob).child(spacer());
    }
    track
}

fn hex_or(s: &str, fallback: Color) -> Color {
    rune::color::hex(s).unwrap_or(fallback)
}

fn bot_status_style(status: BotRunStatus, t: ThemeColors) -> (Color, Color, &'static str) {
    match status {
        BotRunStatus::Working => (t.working_fg, t.working_bg, "đang chạy"),
        BotRunStatus::NeedsYou => (t.waiting_fg, t.waiting_bg, "cần bạn"),
        BotRunStatus::Paused => (t.text_muted, t.chip_muted_bg, "tạm dừng"),
        BotRunStatus::Offline => (t.text_muted, t.chip_muted_bg, "offline"),
        BotRunStatus::Error => (t.danger, t.danger_bg, "lỗi"),
        BotRunStatus::Idle => (t.unread_fg, t.read_bg, "sẵn sàng"),
    }
}

fn host_choices(s: &AppState) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for h in &s.bots.hosts {
        if seen.insert(h.host_name.clone()) {
            out.push((h.host_name.clone(), h.host_kind.clone()));
        }
    }
    for h in &s.snapshot.hosts {
        if seen.insert(h.name.clone()) {
            out.push((h.name.clone(), h.kind.clone()));
        }
    }
    if out.is_empty() {
        out.push(("local".into(), "local".into()));
    }
    out
}

pub fn build_sidebar_bots_board(s: &AppState, query: &str, t: ThemeColors) -> El {
    let q = query.trim().to_lowercase();
    let working_count = s
        .bots
        .bots
        .iter()
        .filter(|b| b.status == BotRunStatus::Working)
        .count() as u32;
    let ny_count = s.bots.needs_you_total;

    let mut top_bar = row()
        .key("bots-top-bar")
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(5.0)
        .center_y()
        .child(
            row()
                .key("bots-btn-new")
                .h(24.0)
                .px(8.0)
                .gap(4.0)
                .radius(6.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if s.bot_create_open {
                    t.accent.alpha(0.24)
                } else {
                    t.accent.alpha(0.15)
                })
                .border(1.0, t.accent.alpha(0.42))
                .hover_fill(t.accent.alpha(0.26))
                .help("Tạo Bot mới trên Local hoặc Remote Host")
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
                })
                .child(icons::svg(&icons::PLUS, 11.5, t.accent))
                .child(text("Tạo Bot").font(TextStyle::new(11.0, 600.0)).color(t.accent)),
        )
        .child(spacer());

    if working_count > 0 {
        top_bar = top_bar.child(count_badge(
            working_count,
            t.working_fg,
            t.working_bg,
            format!("{working_count} bot đang chạy"),
            if s.pulse_on { 1.0 } else { 0.65 },
        ));
    }
    if ny_count > 0 {
        top_bar = top_bar.child(
            row()
                .key("bots-ny-pill")
                .h(18.0)
                .px(6.0)
                .gap(3.0)
                .radius(999.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(t.waiting_bg)
                .border(1.0, t.waiting_fg.alpha(0.38))
                .hover_fill(t.waiting_fg.alpha(0.28))
                .help("Mở hộp thư Needs You")
                .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                    s.overview_tab = OverviewTab::NeedsYou;
                    overview::open_or_focus(s, tx);
                })
                .child(icons::svg(&icons::INBOX, 10.0, t.waiting_fg))
                .child(
                    text(format!("{ny_count} chờ"))
                        .font(TextStyle::new(9.5, 700.0).features("'tnum' 1"))
                        .color(t.waiting_fg),
                ),
        );
    }

    let mut content = col()
        .key("bots-scroll-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(6.0)
        .py(4.0)
        .gap(7.0)
        .scroll(ScrollSpec { stick_bottom: false });

    if s.bot_create_open {
        content = content.child(build_create_bot_drawer(s, t));
    }

    let mut host_list: Vec<HostBotStatus> = s.bots.hosts.clone();
    for sh in &s.snapshot.hosts {
        if !host_list.iter().any(|h| h.host_name == sh.name) {
            host_list.push(HostBotStatus {
                host_name: sh.name.clone(),
                host_kind: sh.kind.clone(),
                address: sh.address.clone(),
                transport: if sh.kind == "local" {
                    HostTransportKind::Local
                } else {
                    HostTransportKind::Unknown
                },
                online: sh.state == "connected",
                rtt_ms: sh.rtt_ms,
                ..Default::default()
            });
        }
    }
    if host_list.is_empty() {
        host_list.push(HostBotStatus {
            host_name: "local".into(),
            host_kind: "local".into(),
            transport: HostTransportKind::Local,
            online: true,
            ..Default::default()
        });
    }

    let mut rendered_any = false;
    for host in &host_list {
        let host_bots: Vec<&BotSummary> = s
            .bots
            .bots
            .iter()
            .filter(|b| {
                let same_host = b.host_name.eq_ignore_ascii_case(&host.host_name)
                    || (host.host_kind == "local" && b.host_name == "local");
                if !same_host {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                b.name.to_lowercase().contains(&q)
                    || b.slug.to_lowercase().contains(&q)
                    || b.purpose.to_lowercase().contains(&q)
                    || b.agent.to_lowercase().contains(&q)
                    || b.workers
                        .iter()
                        .any(|w| w.title.to_lowercase().contains(&q))
            })
            .collect();

        if !q.is_empty() && host_bots.is_empty() {
            continue;
        }
        rendered_any = true;
        content = content.child(build_host_bot_group(s, host, &host_bots, t));
    }

    if !rendered_any {
        content = content.child(
            col()
                .w_full()
                .padding(14.0)
                .gap(4.0)
                .radius(8.0)
                .fill(t.group_bg)
                .border(1.0, t.border_subtle)
                .child(
                    text("Không tìm thấy Bot nào phù hợp.")
                        .font(TextStyle::new(11.5, 500.0))
                        .color(t.text_muted),
                ),
        );
    }

    col()
        .key("sb-bots-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(top_bar)
        .child(content)
}

fn build_create_bot_drawer(s: &AppState, t: ThemeColors) -> El {
    let hosts = host_choices(s);
    let mut host_row = row().w_full().flex_wrap().gap(4.0);
    for (hname, hkind) in hosts {
        let active = s.bot_create_host == hname;
        let h_val = hname.clone();
        let is_rem = hkind == "remote";
        let rem_enabled = if is_rem {
            s.bots
                .hosts
                .iter()
                .find(|h| h.host_name.eq_ignore_ascii_case(&hname))
                .map(|h| h.enabled)
                .unwrap_or(false)
        } else {
            true
        };
        let label = if is_rem && !rem_enabled {
            format!("{hname} (tắt)")
        } else {
            hname.clone()
        };
        host_row = host_row.child(
            row()
                .key(format!("bc-host-{hname}"))
                .h(20.0)
                .px(6.0)
                .radius(5.0)
                .center()
                .opacity(if rem_enabled { 1.0 } else { 0.65 })
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.22)
                } else if is_rem {
                    t.host_remote_bg
                } else {
                    t.chip_muted_bg
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .help(if is_rem && !rem_enabled {
                    "Host chưa bật Bot — bật công tắc trước để cài tự động".to_string()
                } else {
                    format!("Chạy bot trên {hname}")
                })
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.bot_create_host = h_val.clone();
                })
                .child(
                    text(label)
                        .font(TextStyle::new(10.0, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }

    let mut agent_row = row().w_full().flex_wrap().gap(4.0);
    for ag in ["omp", "agy", "claude", "codex", "opencode"] {
        let active = s.bot_create_agent == ag;
        let ag_val = ag.to_string();
        agent_row = agent_row.child(
            row()
                .key(format!("bc-ag-{ag}"))
                .h(20.0)
                .px(6.0)
                .gap(4.0)
                .radius(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.20)
                } else {
                    t.chip_muted_bg
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.bot_create_agent = ag_val.clone();
                })
                .child(tab_kind_badge(
                    BotAgent::from_str_lossy(ag).icon_name(),
                    true,
                    11.0,
                    t,
                ))
                .child(
                    text(ag)
                        .font(TextStyle::new(10.0, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }

    let role_row = row()
        .w_full()
        .gap(4.0)
        .child(role_chip(
            "Worker Bot",
            BotRole::WorkerBot,
            s.bot_create_role == BotRole::WorkerBot,
            t,
        ))
        .child(role_chip(
            "Orchestrator",
            BotRole::Orchestrator,
            s.bot_create_role == BotRole::Orchestrator,
            t,
        ));

    let name_input = text_input(&s.bot_create_name, TextStyle::new(11.5, 500.0).lh(18.0))
        .key("bot-create-name")
        .single_line()
        .w_full()
        .color(t.text)
        .placeholder("Tên bot (vd: Orch, Reviewer)…", t.text_muted)
        .on_edit(|s: &mut AppState| &mut s.bot_create_name)
        .on_input_key(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                s.bot_create_open = false;
                tx.blur();
                s.return_focus();
                return true;
            }
            false
        });

    let purpose_input = text_input(&s.bot_create_purpose, TextStyle::new(11.0, 400.0).lh(17.0))
        .key("bot-create-purpose")
        .single_line()
        .w_full()
        .color(t.text)
        .placeholder("Mục tiêu (tùy chọn)…", t.text_muted)
        .on_edit(|s: &mut AppState| &mut s.bot_create_purpose)
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            s.submit_create_bot();
            tx.blur();
            s.return_focus();
        });

    col()
        .key("bot-create-drawer")
        .w_full()
        .padding(8.0)
        .gap(6.0)
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.accent.alpha(0.42))
        .child(
            text("TẠO BOT MỚI")
                .font(TextStyle::new(9.5, 700.0).tracking(0.5))
                .color(t.accent),
        )
        .child(
            row()
                .w_full()
                .px(7.0)
                .py(4.0)
                .radius(6.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(name_input),
        )
        .child(
            row()
                .w_full()
                .px(7.0)
                .py(4.0)
                .radius(6.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(purpose_input),
        )
        .child(
            text("Host chạy Bot:")
                .font(TextStyle::new(10.0, 600.0))
                .color(t.text_muted),
        )
        .child(host_row)
        .child(
            text("Agent & Vai trò:")
                .font(TextStyle::new(10.0, 600.0))
                .color(t.text_muted),
        )
        .child(agent_row)
        .child(role_row)
        .child(
            row()
                .w_full()
                .gap(5.0)
                .pt(2.0)
                .child(spacer())
                .child(
                    row()
                        .key("bc-cancel")
                        .h(24.0)
                        .px(9.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.chip_muted_bg)
                        .hover_fill(t.surface_hover)
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            s.bot_create_open = false;
                            tx.blur();
                            s.return_focus();
                        })
                        .child(
                            text("Hủy")
                                .font(TextStyle::new(11.0, 500.0))
                                .color(t.text_secondary),
                        ),
                )
                .child(
                    row()
                        .key("bc-submit")
                        .h(24.0)
                        .px(10.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.accent.alpha(0.22))
                        .border(1.0, t.accent.alpha(0.50))
                        .hover_fill(t.accent.alpha(0.32))
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            s.submit_create_bot();
                            tx.blur();
                            s.return_focus();
                        })
                        .child(
                            text("Tạo Bot")
                                .font(TextStyle::new(11.0, 600.0))
                                .color(t.accent),
                        ),
                ),
        )
}

fn role_chip(label: &str, role: BotRole, active: bool, t: ThemeColors) -> El {
    row()
        .key(format!("bc-role-{}", role.as_str()))
        .h(20.0)
        .px(7.0)
        .radius(5.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if active {
            t.info_bg
        } else {
            t.chip_muted_bg
        })
        .border(1.0, if active { t.info } else { t.border_subtle })
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.bot_create_role = role;
            s.bot_create_template = if role == BotRole::Orchestrator {
                "orchestrator".into()
            } else {
                "coder".into()
            };
        })
        .child(
            text(label.to_string())
                .font(TextStyle::new(10.0, 600.0))
                .color(if active { t.info } else { t.text_secondary }),
        )
}

fn build_host_bot_group(
    s: &AppState,
    host: &HostBotStatus,
    bots: &[&BotSummary],
    t: ThemeColors,
) -> El {
    let hname = host.host_name.clone();
    let folded = s.persisted.fold_bot_hosts.get(&hname).copied().unwrap_or(false);
    let is_remote = host.host_kind == "remote";
    let disabled = is_remote && !host.enabled;
    let busy = matches!(
        host.install_state,
        RemoteInstallState::Installing | RemoteInstallState::Updating
    );
    let offline = !host.online && !busy;

    let fold_area = row()
        .key(format!("bot-host-fold-{hname}"))
        .grow(1.0)
        .min_w(0.0)
        .h(26.0)
        .px(5.0)
        .gap(5.0)
        .radius(6.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(t.surface_hover.alpha(0.55))
        .on_press_tx({
            let hn = hname.clone();
            move |s: &mut AppState, _tx: &mut Tx| {
                let cur = s.persisted.fold_bot_hosts.get(&hn).copied().unwrap_or(false);
                if cur {
                    s.persisted.fold_bot_hosts.remove(&hn);
                } else {
                    s.persisted.fold_bot_hosts.insert(hn.clone(), true);
                }
                s.save();
                s.return_focus();
            }
        })
        .child(icons::svg(
            if folded {
                &icons::CHEVRON_RIGHT
            } else {
                &icons::CHEVRON_DOWN
            },
            11.0,
            t.text_muted,
        ))
        .child(icons::svg(
            if is_remote {
                &icons::SERVER
            } else {
                &icons::MONITOR
            },
            12.0,
            if disabled || offline {
                t.text_muted
            } else if is_remote {
                t.host_remote_fg
            } else {
                t.accent
            },
        ))
        .child(
            text(hname.clone())
                .font(TextStyle::new(11.0, 700.0))
                .color(if disabled || offline { t.text_muted } else { t.text })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(pill_chip(
            host.transport.label().into(),
            if is_remote {
                t.host_remote_fg
            } else {
                t.host_local_fg
            },
            if is_remote {
                t.host_remote_bg
            } else {
                t.host_local_bg
            },
        ));

    let mut fold_area = fold_area;
    if is_remote {
        match host.install_state {
            RemoteInstallState::Disabled => {
                fold_area = fold_area.child(pill_chip("tắt".into(), t.text_muted, t.chip_muted_bg));
            }
            RemoteInstallState::Installing => {
                fold_area = fold_area.child(pill_chip(
                    "cài...".into(),
                    t.accent,
                    t.accent.alpha(0.16),
                ));
            }
            RemoteInstallState::Updating => {
                fold_area = fold_area.child(pill_chip(
                    "cập nhật...".into(),
                    t.accent,
                    t.accent.alpha(0.16),
                ));
            }
            RemoteInstallState::Error => {
                fold_area = fold_area.child(pill_chip("lỗi".into(), t.danger, t.danger_bg));
            }
            RemoteInstallState::Outdated => {
                fold_area = fold_area.child(pill_chip("cũ".into(), t.working_fg, t.working_bg));
            }
            RemoteInstallState::Ready => {
                if !host.online {
                    fold_area = fold_area.child(pill_chip(
                        "offline".into(),
                        t.text_muted,
                        t.chip_muted_bg,
                    ));
                } else if let Some(rtt) = host.rtt_ms {
                    fold_area = fold_area.child(
                        text(format!("{:.0}ms", rtt))
                            .font(TextStyle::new(9.5, 500.0).features("'tnum' 1"))
                            .color(t.text_muted),
                    );
                }
            }
        }
    } else if let Some(rtt) = host.rtt_ms {
        fold_area = fold_area.child(
            text(format!("{:.0}ms", rtt))
                .font(TextStyle::new(9.5, 500.0).features("'tnum' 1"))
                .color(t.text_muted),
        );
    }

    let mut head = row()
        .key(format!("bot-host-hdr-{hname}"))
        .w_full()
        .gap(4.0)
        .center_y()
        .opacity(if disabled {
            0.70
        } else if offline {
            0.78
        } else {
            1.0
        })
        .child(fold_area);

    if is_remote {
        let needs_action_btn = matches!(
            host.install_state,
            RemoteInstallState::Error | RemoteInstallState::Outdated
        ) || host.update_available;
        if needs_action_btn && host.enabled && !busy {
            let hn_upd = hname.clone();
            let is_err = host.install_state == RemoteInstallState::Error;
            head = head.child(
                row()
                    .key(format!("bot-host-upd-{hname}"))
                    .size(18.0, 18.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(if is_err { t.danger_bg } else { t.working_bg })
                    .hover_fill(t.surface_hover)
                    .help(if is_err {
                        "Thử cài/cập nhật lại tern-bot trên host này"
                    } else {
                        "Cập nhật tern-bot lên phiên bản mới"
                    })
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.send(AppToBridge::BotHostUpdate {
                            host_name: hn_upd.clone(),
                            force: true,
                        });
                    })
                    .child(icons::svg(
                        &icons::REFRESH,
                        10.5,
                        if is_err { t.danger } else { t.working_fg },
                    )),
            );
        }

        let hn_tog = hname.clone();
        let next_en = !host.enabled;
        head = head.child(toggle_switch(
            format!("bot-host-tog-{hname}"),
            host.enabled,
            busy,
            if host.enabled {
                format!("Tắt đồng bộ Bot trên {hname} (giữ nguyên dữ liệu ~/.tern-bots)")
            } else {
                format!("Bật và tự động cài tern-bot lên {hname}")
            },
            t,
            move |s: &mut AppState, _tx: &mut Tx| {
                s.send(AppToBridge::BotHostSetEnabled {
                    host_name: hn_tog.clone(),
                    enabled: next_en,
                });
            },
        ));
    }

    let mut box_col = col()
        .key(format!("bot-host-box-{hname}"))
        .w_full()
        .padding(5.0)
        .gap(4.0)
        .radius(9.0)
        .fill(t.group_bg)
        .border(
            1.0,
            if busy {
                t.accent.alpha(0.42)
            } else if is_remote && host.install_state == RemoteInstallState::Error {
                t.danger.alpha(0.45)
            } else {
                t.border_subtle
            },
        )
        .child(head);

    if is_remote && busy {
        let step_txt = host
            .install_step
            .clone()
            .unwrap_or_else(|| "Đang cài đặt tern-bot...".into());
        box_col = box_col.child(
            row()
                .w_full()
                .px(8.0)
                .py(3.5)
                .gap(5.0)
                .radius(5.0)
                .fill(t.accent.alpha(0.10))
                .border(1.0, t.accent.alpha(0.25))
                .center_y()
                .child(icons::svg(&icons::REFRESH, 10.5, t.accent))
                .child(
                    text(step_txt)
                        .font(TextStyle::new(10.0, 500.0))
                        .color(t.accent)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                ),
        );
    } else if is_remote && host.enabled && host.install_state == RemoteInstallState::Error {
        let err_txt = host
            .last_error
            .clone()
            .unwrap_or_else(|| "Cài đặt thất bại".into());
        let hn_retry = hname.clone();
        box_col = box_col.child(
            row()
                .w_full()
                .px(8.0)
                .py(3.5)
                .gap(5.0)
                .radius(5.0)
                .fill(t.danger_bg)
                .border(1.0, t.danger.alpha(0.35))
                .center_y()
                .child(icons::svg(&icons::ALERT_DOT, 10.5, t.danger))
                .child(
                    text(err_txt)
                        .font(TextStyle::new(10.0, 500.0))
                        .color(t.danger)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                )
                .child(
                    row()
                        .key(format!("bot-host-retry-{hname}"))
                        .h(18.0)
                        .px(6.0)
                        .radius(4.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.surface)
                        .hover_fill(t.surface_hover)
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            s.send(AppToBridge::BotHostUpdate {
                                host_name: hn_retry.clone(),
                                force: true,
                            });
                        })
                        .child(
                            text("Thử lại")
                                .font(TextStyle::new(9.5, 700.0))
                                .color(t.danger),
                        ),
                ),
        );
    }

    if !folded {
        if disabled {
            box_col = box_col.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(3.0)
                    .child(
                        text("Bật công tắc để tự cài & đồng bộ Bot")
                            .font(TextStyle::new(10.0, 400.0))
                            .color(t.text_muted.alpha(0.75)),
                    ),
            );
        } else if bots.is_empty() {
            box_col = box_col.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(3.0)
                    .child(
                        text("Chưa có Bot trên host này")
                            .font(TextStyle::new(10.5, 400.0))
                            .color(t.text_muted.alpha(0.70)),
                    ),
            );
        } else {
            for bot in bots {
                box_col = box_col.child(build_bot_tree_row(s, bot, host.online, t));
            }
        }
    }
    box_col
}

fn build_bot_tree_row(s: &AppState, bot: &BotSummary, host_online: bool, t: ThemeColors) -> El {
    let bref = bot.bot_ref();
    let is_offline = !host_online || bot.status == BotRunStatus::Offline;
    let folded = s.persisted.fold_bots.get(&bref).copied().unwrap_or(false);
    let selected = s.selected_bot.as_deref() == Some(bref.as_str());
    let (st_fg, st_bg, st_label) = bot_status_style(bot.status, t);
    let avatar_c = hex_or(&bot.avatar_color, t.accent);
    let has_children = !is_offline && (!bot.chats.is_empty() || !bot.workers.is_empty());

    let mut row_main = row()
        .key(format!("bot-row-{bref}"))
        .w_full()
        .h(30.0)
        .px(6.0)
        .gap(5.5)
        .radius(6.0)
        .center_y()
        .hover_group()
        .cursor(Cursor::Pointer)
        .opacity(if is_offline { 0.55 } else { 1.0 })
        .fill(if selected {
            t.accent.alpha(0.14)
        } else {
            t.surface.alpha(0.75)
        })
        .border(
            1.0,
            if selected {
                t.accent.alpha(0.45)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(t.surface_hover)
        .help(if is_offline {
            format!("{} — Host đang offline", bot.purpose)
        } else {
            bot.purpose.clone()
        })
        .on_press_tx({
            let br = bref.clone();
            let home_id = bot.home_chat_id.clone();
            move |s: &mut AppState, _tx: &mut Tx| {
                s.selected_bot = Some(br.clone());
                if !is_offline && !s.demo_mode {
                    s.send(AppToBridge::BotOpenChat {
                        bot_ref: br.clone(),
                        chat_id: home_id.clone(),
                        new_chat: false,
                    });
                }
                s.return_focus();
            }
        })
        .on_secondary_press({
            let br = bref.clone();
            let is_paused = bot.paused;
            let home_id = bot.home_chat_id.clone();
            move |_s: &mut AppState, press: PointerPress, tx: &mut Tx| {
                let mut menu = PopupMenu::new();
                if !is_offline {
                    menu = menu
                        .item(PopupItem::new("open_chat", "Mở Home Chat"))
                        .item(PopupItem::new("new_chat", "Tạo Chat mới"));
                }
                menu = menu
                    .item(PopupItem::new("overview", "Mở Bot Home (Tổng quan)"))
                    .item(PopupItem::new("automations", "Mở Automations của Bot"))
                    .item(PopupItem::new(
                        "toggle_pause",
                        if is_paused { "Tiếp tục Bot" } else { "Tạm dừng Bot" },
                    ))
                    .separator()
                    .item(PopupItem::new("delete", "Xóa Bot"));
                let br_act = br.clone();
                let hid_act = home_id.clone();
                tx.popup_menu(menu, press, move |s: &mut AppState, picked, tx2: &mut Tx| {
                    if let Some(act) = picked {
                        if act == "open_chat" && !s.demo_mode {
                            s.send(AppToBridge::BotOpenChat {
                                bot_ref: br_act.clone(),
                                chat_id: hid_act.clone(),
                                new_chat: false,
                            });
                        } else if act == "new_chat" && !s.demo_mode {
                            s.send(AppToBridge::BotOpenChat {
                                bot_ref: br_act.clone(),
                                chat_id: None,
                                new_chat: true,
                            });
                        } else if act == "overview" {
                            s.selected_bot = Some(br_act.clone());
                            s.overview_tab = OverviewTab::Bots;
                            overview::open_or_focus(s, tx2);
                        } else if act == "automations" {
                            s.selected_bot = Some(br_act.clone());
                            s.overview_tab = OverviewTab::Bots;
                            s.bot_detail_tab = BotDetailTab::Automations;
                            s.close_automation_editor();
                            overview::open_or_focus(s, tx2);
                        } else if act == "toggle_pause" {
                            s.toggle_bot_pause(&br_act, !is_paused);
                        } else if act == "delete" {
                            s.delete_bot(&br_act);
                        }
                    }
                    s.return_focus();
                });
            }
        })
        .child(
            row()
                .size(18.0, 18.0)
                .radius(5.0)
                .center()
                .fill(avatar_c.alpha(0.22))
                .border(1.0, avatar_c.alpha(0.55))
                .child(
                    text(bot.initials())
                        .font(TextStyle::new(8.5, 700.0))
                        .color(avatar_c),
                ),
        )
        .child(tab_kind_badge(
            BotAgent::from_str_lossy(&bot.agent).icon_name(),
            true,
            12.0,
            t,
        ))
        .child(
            text(bot.name.clone())
                .font(TextStyle::new(11.5, 600.0))
                .color(if is_offline { t.text_muted } else { t.text })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        );

    if bot.role == BotRole::Orchestrator {
        row_main = row_main.child(pill_chip("ORCH".into(), t.accent, t.accent.alpha(0.15)));
    }

    row_main = row_main.child(pill_chip(st_label.into(), st_fg, st_bg));

    if has_children {
        let br_fold = bref.clone();
        row_main = row_main.child(
            row()
                .key(format!("bot-fold-{bref}"))
                .size(18.0, 18.0)
                .radius(4.0)
                .center()
                .hover_fill(t.surface_active)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    let cur = s.persisted.fold_bots.get(&br_fold).copied().unwrap_or(false);
                    if cur {
                        s.persisted.fold_bots.remove(&br_fold);
                    } else {
                        s.persisted.fold_bots.insert(br_fold.clone(), true);
                    }
                    s.save();
                    s.return_focus();
                })
                .child(icons::svg(
                    if folded {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    10.5,
                    t.text_muted,
                )),
        );
    }

    let mut block = col().key(format!("bot-blk-{bref}")).w_full().gap(2.0).child(row_main);

    if has_children && !folded {
        let mut children = col().w_full().grow(1.0).min_w(0.0).gap(2.0);
        for c in &bot.chats {
            let cid = c.id.clone();
            let br_chat = bref.clone();
            let is_busy = c.status == "working";
            children = children.child(
                row()
                    .key(format!("bot-chat-{cid}"))
                    .w_full()
                    .h(22.0)
                    .px(5.0)
                    .gap(5.0)
                    .radius(4.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(t.surface_hover)
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        if !s.demo_mode {
                            s.send(AppToBridge::BotOpenChat {
                                bot_ref: br_chat.clone(),
                                chat_id: Some(cid.clone()),
                                new_chat: false,
                            });
                        }
                        s.return_focus();
                    })
                    .child(icons::svg(&icons::MESSAGE, 10.5, t.text_muted))
                    .child(
                        text(c.title.clone())
                            .font(TextStyle::new(11.0, 500.0))
                            .color(t.text_secondary)
                            .truncate()
                            .min_w(0.0)
                            .grow(1.0),
                    )
                    .child(
                        el().size(6.0, 6.0).radius(999.0).fill(if is_busy {
                            t.working_fg
                        } else {
                            t.unread_fg.alpha(0.65)
                        }),
                    ),
            );
        }
        for w in &bot.workers {
            let whost = w.host_name.clone();
            let wsess = w.tern_session_name.clone();
            let wpane = w.tern_pane_id;
            let running = w.status == "running" || w.status == "spawning";
            children = children.child(
                row()
                    .key(format!("bot-wrk-{}", w.dispatch_id))
                    .w_full()
                    .h(22.0)
                    .px(5.0)
                    .gap(4.0)
                    .radius(4.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(t.surface_hover)
                    .help(w.progress_note.clone().unwrap_or_else(|| w.title.clone()))
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        if !s.demo_mode {
                            s.send(AppToBridge::BotOpenWorker {
                                host: whost.clone(),
                                session_name: wsess.clone(),
                                pane_id: wpane,
                            });
                        }
                        s.return_focus();
                    })
                    .child(icons::svg(&icons::GIT_BRANCH, 10.5, t.info))
                    .child(
                        text(w.title.clone())
                            .font(TextStyle::new(10.5, 400.0))
                            .color(t.text_secondary)
                            .truncate()
                            .min_w(0.0)
                            .grow(1.0),
                    )
                    .child(pill_chip(w.host_name.clone(), t.host_remote_fg, t.host_remote_bg))
                    .child(
                        el().size(6.0, 6.0).radius(999.0).fill(if running {
                            t.working_fg
                        } else {
                            t.unread_fg
                        }),
                    ),
            );
        }
        block = block.child(
            row()
                .w_full()
                .pl(10.0)
                .gap(5.0)
                .child(el().w(1.0).h_full().fill(t.tree_line))
                .child(children),
        );
    }

    block
}

pub fn build_overview_bots_view(s: &AppState, t: ThemeColors) -> El {
    let mut left = col()
        .key("ov-bots-list")
        .w(300.0)
        .h_full()
        .min_h(0.0)
        .padding(10.0)
        .gap(8.0)
        .fill(t.group_bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border_subtle)
        .scroll(ScrollSpec { stick_bottom: false });

    left = left.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(icons::svg(&icons::BOT, 14.0, t.accent))
            .child(
                text("BOTS & HOSTS")
                    .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                    .color(t.text),
            )
            .child(spacer())
            .child(pill_chip(
                format!("{} bots", s.bots.bots.len()),
                t.text_secondary,
                t.chip_muted_bg,
            )),
    );

    if s.bots.bots.is_empty() {
        left = left.child(
            text("Chưa có Bot nào. Dùng nút + Tạo Bot trong sidebar hoặc CLI `tern-bot create`.")
                .font(TextStyle::new(11.5, 400.0))
                .color(t.text_muted),
        );
    } else {
        for b in &s.bots.bots {
            let bref = b.bot_ref();
            let active = s.selected_bot.as_deref() == Some(bref.as_str());
            let (st_fg, st_bg, st_lbl) = bot_status_style(b.status, t);
            let avatar_c = hex_or(&b.avatar_color, t.accent);
            let br_click = bref.clone();
            left = left.child(
                row()
                    .key(format!("ov-bot-item-{bref}"))
                    .w_full()
                    .padding(8.0)
                    .gap(8.0)
                    .radius(8.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .fill(if active { t.accent.alpha(0.14) } else { t.surface })
                    .border(
                        1.0,
                        if active {
                            t.accent.alpha(0.50)
                        } else {
                            t.border_subtle
                        },
                    )
                    .hover_fill(t.surface_hover)
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.selected_bot = Some(br_click.clone());
                        s.new_item_open = false;
                        s.close_automation_editor();
                        s.sync_home_editors_for(&br_click);
                        if !s.demo_mode && !s.bot_home_files.contains_key(&br_click) {
                            s.send(AppToBridge::BotRequestHomeFiles {
                                bot_ref: br_click.clone(),
                            });
                        }
                    })
                    .child(
                        row()
                            .size(26.0, 26.0)
                            .radius(7.0)
                            .center()
                            .fill(avatar_c.alpha(0.22))
                            .border(1.0, avatar_c.alpha(0.50))
                            .child(
                                text(b.initials())
                                    .font(TextStyle::new(10.5, 700.0))
                                    .color(avatar_c),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .w_full()
                                    .gap(4.0)
                                    .center_y()
                                    .child(
                                        text(b.name.clone())
                                            .font(TextStyle::new(12.0, 600.0))
                                            .color(t.text)
                                            .truncate()
                                            .min_w(0.0)
                                            .grow(1.0),
                                    )
                                    .child(pill_chip(st_lbl.into(), st_fg, st_bg)),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(4.0)
                                    .center_y()
                                    .child(tab_kind_badge(
                                        BotAgent::from_str_lossy(&b.agent).icon_name(),
                                        true,
                                        11.0,
                                        t,
                                    ))
                                    .child(
                                        text(format!("{} · {}", b.host_name, b.agent))
                                            .font(TextStyle::new(10.5, 400.0))
                                            .color(t.text_muted)
                                            .truncate()
                                            .min_w(0.0),
                                    ),
                            ),
                    ),
            );
        }
    }

    let remote_hosts: Vec<&HostBotStatus> = s
        .bots
        .hosts
        .iter()
        .filter(|h| h.host_kind == "remote")
        .collect();
    if !remote_hosts.is_empty() {
        let outdated_count = remote_hosts
            .iter()
            .filter(|h| {
                h.enabled
                    && (h.update_available
                        || matches!(
                            h.install_state,
                            RemoteInstallState::Outdated | RemoteInstallState::Error
                        ))
            })
            .count();
        let mut hdr = row()
            .w_full()
            .pt(8.0)
            .gap(6.0)
            .center_y()
            .child(icons::svg(&icons::SERVER, 13.0, t.host_remote_fg))
            .child(
                text("REMOTE HOSTS")
                    .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                    .color(t.text),
            )
            .child(spacer());
        if outdated_count > 0 {
            hdr = hdr.child(
                row()
                    .key("ov-hosts-upd-all")
                    .h(20.0)
                    .px(7.0)
                    .gap(4.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(t.working_bg)
                    .border(1.0, t.working_fg.alpha(0.45))
                    .hover_fill(t.working_fg.alpha(0.28))
                    .help("Cập nhật tern-bot cho toàn bộ remote host đang bật")
                    .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                        s.send(AppToBridge::BotHostUpdateAll { force: false });
                    })
                    .child(icons::svg(&icons::REFRESH, 10.0, t.working_fg))
                    .child(
                        text(format!("Cập nhật ({outdated_count})"))
                            .font(TextStyle::new(9.5, 700.0))
                            .color(t.working_fg),
                    ),
            );
        }
        left = left.child(hdr);

        for h in remote_hosts {
            let hn = h.host_name.clone();
            let busy = matches!(
                h.install_state,
                RemoteInstallState::Installing | RemoteInstallState::Updating
            );
            let (st_lbl, st_fg, st_bg) = match h.install_state {
                RemoteInstallState::Disabled => ("Tắt", t.text_muted, t.chip_muted_bg),
                RemoteInstallState::Installing => ("Đang cài", t.accent, t.accent.alpha(0.16)),
                RemoteInstallState::Updating => ("Cập nhật", t.accent, t.accent.alpha(0.16)),
                RemoteInstallState::Ready => ("Sẵn sàng", t.unread_fg, t.read_bg),
                RemoteInstallState::Outdated => ("Bản cũ", t.working_fg, t.working_bg),
                RemoteInstallState::Error => ("Lỗi", t.danger, t.danger_bg),
            };
            let arch_txt = match (&h.remote_os, &h.remote_arch) {
                (Some(o), Some(a)) => format!("{} · {o}/{a}", h.transport.label()),
                _ => h.transport.label().to_string(),
            };
            let ver_short = h
                .installed_build_id
                .as_deref()
                .map(|v| v.chars().take(16).collect::<String>())
                .unwrap_or_default();
            let sub_line = if busy {
                h.install_step
                    .clone()
                    .unwrap_or_else(|| "Đang tiến hành...".into())
            } else if h.install_state == RemoteInstallState::Error {
                h.last_error
                    .clone()
                    .unwrap_or_else(|| "Cài đặt thất bại".into())
            } else if !h.enabled {
                format!("{arch_txt} · Chưa bật")
            } else if !ver_short.is_empty() {
                format!("{arch_txt} · {ver_short}")
            } else {
                arch_txt
            };

            let mut row_top = row()
                .w_full()
                .gap(5.0)
                .center_y()
                .child(
                    text(h.host_name.clone())
                        .font(TextStyle::new(11.5, 600.0))
                        .color(if h.enabled { t.text } else { t.text_muted })
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                )
                .child(pill_chip(st_lbl.into(), st_fg, st_bg));

            if h.enabled
                && !busy
                && (h.update_available
                    || matches!(
                        h.install_state,
                        RemoteInstallState::Outdated | RemoteInstallState::Error
                    ))
            {
                let hn_u = hn.clone();
                let is_err = h.install_state == RemoteInstallState::Error;
                row_top = row_top.child(
                    row()
                        .key(format!("ov-host-upd-{hn}"))
                        .size(18.0, 18.0)
                        .radius(4.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(if is_err { t.danger_bg } else { t.working_bg })
                        .hover_fill(t.surface_hover)
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            s.send(AppToBridge::BotHostUpdate {
                                host_name: hn_u.clone(),
                                force: true,
                            });
                        })
                        .child(icons::svg(
                            &icons::REFRESH,
                            10.0,
                            if is_err { t.danger } else { t.working_fg },
                        )),
                );
            }

            let hn_tog = hn.clone();
            let next_en = !h.enabled;
            row_top = row_top.child(toggle_switch(
                format!("ov-host-tog-{hn}"),
                h.enabled,
                busy,
                if h.enabled {
                    format!("Tắt đồng bộ Bot trên {hn}")
                } else {
                    format!("Bật và cài tự động tern-bot lên {hn}")
                },
                t,
                move |s: &mut AppState, _tx: &mut Tx| {
                    s.send(AppToBridge::BotHostSetEnabled {
                        host_name: hn_tog.clone(),
                        enabled: next_en,
                    });
                },
            ));

            left = left.child(
                col()
                    .key(format!("ov-host-item-{hn}"))
                    .w_full()
                    .padding(7.0)
                    .gap(3.0)
                    .radius(7.0)
                    .opacity(if h.enabled { 1.0 } else { 0.72 })
                    .fill(t.surface)
                    .border(
                        1.0,
                        if h.install_state == RemoteInstallState::Error && h.enabled {
                            t.danger.alpha(0.42)
                        } else if busy {
                            t.accent.alpha(0.40)
                        } else {
                            t.border_subtle
                        },
                    )
                    .child(row_top)
                    .child(
                        text(sub_line)
                            .font(TextStyle::new(10.0, 400.0))
                            .color(if h.install_state == RemoteInstallState::Error && h.enabled {
                                t.danger
                            } else if busy {
                                t.accent
                            } else {
                                t.text_muted
                            })
                            .truncate()
                            .min_w(0.0),
                    ),
            );
        }
    }

    let selected = s
        .selected_bot
        .as_deref()
        .and_then(|sel| s.bots.bots.iter().find(|b| b.bot_ref() == sel))
        .or_else(|| s.bots.bots.first());

    let right = if let Some(bot) = selected {
        build_overview_bot_detail(s, bot, t)
    } else {
        col()
            .grow(1.0)
            .h_full()
            .center()
            .child(
                text("Chọn một Bot bên trái để xem Home, Work Items và Workers")
                    .font(TextStyle::new(12.5, 500.0))
                    .color(t.text_muted),
            )
    };

    row()
        .key("ov-bots-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(left)
        .child(right)
}

fn build_overview_bot_detail(s: &AppState, bot: &BotSummary, t: ThemeColors) -> El {
    let bref = bot.bot_ref();
    let (st_fg, st_bg, st_lbl) = bot_status_style(bot.status, t);
    let host_info = s
        .bots
        .hosts
        .iter()
        .find(|h| h.host_name.eq_ignore_ascii_case(&bot.host_name));
    let transport_lbl = host_info.map(|h| h.transport.label()).unwrap_or("Local");

    let mut header = row()
        .key(format!("ov-bot-hdr-{bref}"))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .center_y()
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(tab_kind_badge(
            BotAgent::from_str_lossy(&bot.agent).icon_name(),
            true,
            18.0,
            t,
        ))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(bot.name.clone())
                                .font(TextStyle::new(14.0, 700.0))
                                .color(t.text),
                        )
                        .child(pill_chip(bot.host_name.clone(), t.host_remote_fg, t.host_remote_bg))
                        .child(pill_chip(transport_lbl.into(), t.text_secondary, t.chip_muted_bg))
                        .child(pill_chip(st_lbl.into(), st_fg, st_bg))
                        .child(if bot.role == BotRole::Orchestrator {
                            pill_chip("ORCHESTRATOR".into(), t.accent, t.accent.alpha(0.16))
                        } else {
                            el()
                        }),
                )
                .child(
                    text(bot.purpose.clone())
                        .font(TextStyle::new(11.5, 400.0))
                        .color(t.text_secondary)
                        .truncate()
                        .min_w(0.0),
                ),
        );

    let br_open = bref.clone();
    let home_cid = bot.home_chat_id.clone();
    header = header.child(
        row()
            .key("ov-bot-open-chat")
            .h(28.0)
            .px(10.0)
            .gap(5.0)
            .radius(6.0)
            .center()
            .cursor(Cursor::Pointer)
            .fill(t.accent.alpha(0.18))
            .border(1.0, t.accent.alpha(0.45))
            .hover_fill(t.accent.alpha(0.28))
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                if !s.demo_mode {
                    s.send(AppToBridge::BotOpenChat {
                        bot_ref: br_open.clone(),
                        chat_id: home_cid.clone(),
                        new_chat: false,
                    });
                }
            })
            .child(icons::svg(&icons::MESSAGE, 12.0, t.accent))
            .child(
                text("Mở Chat")
                    .font(TextStyle::new(11.5, 600.0))
                    .color(t.accent),
            ),
    );

    let br_pause = bref.clone();
    let next_pause = !bot.paused;
    header = header.child(
        row()
            .key("ov-bot-pause")
            .h(28.0)
            .px(10.0)
            .gap(5.0)
            .radius(6.0)
            .center()
            .cursor(Cursor::Pointer)
            .fill(t.chip_muted_bg)
            .border(1.0, t.border_subtle)
            .hover_fill(t.surface_hover)
            .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                s.toggle_bot_pause(&br_pause, next_pause);
            })
            .child(icons::svg(
                if bot.paused { &icons::PLAY } else { &icons::PAUSE },
                11.5,
                t.text_secondary,
            ))
            .child(
                text(if bot.paused { "Tiếp tục" } else { "Tạm dừng" })
                    .font(TextStyle::new(11.0, 500.0))
                    .color(t.text_secondary),
            ),
    );

    let bot_auto_count = s.automations_for_bot(&bref).len();
    let tabs = row()
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(detail_tab_pill(
            "Work Items",
            BotDetailTab::Items,
            s.bot_detail_tab == BotDetailTab::Items,
            &bref,
            t,
        ))
        .child(detail_tab_pill(
            "Workers & Fleet",
            BotDetailTab::Workers,
            s.bot_detail_tab == BotDetailTab::Workers,
            &bref,
            t,
        ))
        .child(detail_tab_pill(
            &format!("Automations ({bot_auto_count})"),
            BotDetailTab::Automations,
            s.bot_detail_tab == BotDetailTab::Automations,
            &bref,
            t,
        ))
        .child(detail_tab_pill(
            "SOUL & MEMORY",
            BotDetailTab::SoulMemory,
            s.bot_detail_tab == BotDetailTab::SoulMemory,
            &bref,
            t,
        ))
        .child(detail_tab_pill(
            "Settings",
            BotDetailTab::Settings,
            s.bot_detail_tab == BotDetailTab::Settings,
            &bref,
            t,
        ));

    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .gap(10.0)
        .scroll(ScrollSpec { stick_bottom: false });

    match s.bot_detail_tab {
        BotDetailTab::Items => {
            let br_new = bref.clone();
            let br_sub = bref.clone();
            body = body.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        row()
                            .key("ov-wi-add-btn")
                            .h(26.0)
                            .px(10.0)
                            .gap(5.0)
                            .radius(6.0)
                            .center()
                            .cursor(Cursor::Pointer)
                            .fill(t.accent.alpha(0.16))
                            .border(1.0, t.accent.alpha(0.42))
                            .hover_fill(t.accent.alpha(0.26))
                            .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                                s.new_item_open = !s.new_item_open;
                                if s.new_item_open {
                                    tx.focus("ov-wi-new-title", false);
                                }
                            })
                            .child(icons::svg(&icons::PLUS, 11.5, t.accent))
                            .child(
                                text("Thêm Work Item")
                                    .font(TextStyle::new(11.0, 600.0))
                                    .color(t.accent),
                            ),
                    )
                    .child(spacer()),
            );

            if s.new_item_open {
                let title_in = text_input(&s.new_item_title, TextStyle::new(11.5, 500.0).lh(18.0))
                    .key("ov-wi-new-title")
                    .label("Tiêu đề Work Item")
                    .single_line()
                    .w_full()
                    .color(t.text)
                    .placeholder("Tiêu đề công việc…", t.text_muted)
                    .on_edit(|s: &mut AppState| &mut s.new_item_title)
                    .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                        s.submit_add_work_item(&br_sub);
                    });
                let done_in =
                    text_input(&s.new_item_done_means, TextStyle::new(11.0, 400.0).lh(17.0))
                        .key("ov-wi-new-done")
                        .label("Tiêu chí hoàn thành")
                        .single_line()
                        .w_full()
                        .color(t.text)
                        .placeholder("Done means (tùy chọn)…", t.text_muted)
                        .on_edit(|s: &mut AppState| &mut s.new_item_done_means);
                body = body.child(
                    col()
                        .key("ov-wi-create-box")
                        .w_full()
                        .padding(10.0)
                        .gap(7.0)
                        .radius(8.0)
                        .fill(t.surface)
                        .border(1.0, t.accent.alpha(0.40))
                        .child(
                            row()
                                .w_full()
                                .px(8.0)
                                .py(5.0)
                                .radius(6.0)
                                .fill(t.bg)
                                .border(1.0, t.border)
                                .child(title_in),
                        )
                        .child(
                            row()
                                .w_full()
                                .px(8.0)
                                .py(5.0)
                                .radius(6.0)
                                .fill(t.bg)
                                .border(1.0, t.border)
                                .child(done_in),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(6.0)
                                .child(spacer())
                                .child(
                                    row()
                                        .key("ov-wi-cancel")
                                        .h(24.0)
                                        .px(10.0)
                                        .radius(5.0)
                                        .center()
                                        .cursor(Cursor::Pointer)
                                        .fill(t.chip_muted_bg)
                                        .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                                            s.new_item_open = false;
                                        })
                                        .child(
                                            text("Hủy")
                                                .font(TextStyle::new(11.0, 500.0))
                                                .color(t.text_secondary),
                                        ),
                                )
                                .child(
                                    row()
                                        .key("ov-wi-save")
                                        .h(24.0)
                                        .px(12.0)
                                        .radius(5.0)
                                        .center()
                                        .cursor(Cursor::Pointer)
                                        .fill(t.accent.alpha(0.22))
                                        .border(1.0, t.accent.alpha(0.50))
                                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                                            s.submit_add_work_item(&br_new);
                                        })
                                        .child(
                                            text("Tạo")
                                                .font(TextStyle::new(11.0, 600.0))
                                                .color(t.accent),
                                        ),
                                ),
                        ),
                );
            }

            let items: Vec<&WorkItemSummary> = s
                .bots
                .items
                .iter()
                .filter(|it| it.bot_ref == bref)
                .collect();
            if items.is_empty() {
                body = body.child(
                    text("Bot này chưa có Work Item nào.")
                        .font(TextStyle::new(12.0, 400.0))
                        .color(t.text_muted),
                );
            } else {
                for it in items {
                    body = body.child(build_work_item_card(s, it, t));
                }
            }
        }
        BotDetailTab::Workers => {
            let matching_runs: Vec<&RunSummary> = s
                .bots
                .runs
                .iter()
                .filter(|r| r.bot_ref == bref || bot.role == BotRole::Orchestrator)
                .collect();
            if !matching_runs.is_empty() {
                body = body.child(
                    text("ORCHESTRATOR RUNS & TASK DAG")
                        .font(TextStyle::new(10.0, 700.0).tracking(0.6))
                        .color(t.text_muted),
                );
                for run in matching_runs {
                    body = body.child(build_run_dag_card(run, t));
                }
            }

            body = body.child(
                text("WORKERS ĐANG GẮN")
                    .font(TextStyle::new(10.0, 700.0).tracking(0.6))
                    .color(t.text_muted),
            );
            if bot.workers.is_empty() {
                body = body.child(
                    text("Chưa có worker đang chạy dưới Bot này.")
                        .font(TextStyle::new(12.0, 400.0))
                        .color(t.text_muted),
                );
            } else {
                for w in &bot.workers {
                    let whost = w.host_name.clone();
                    let wsess = w.tern_session_name.clone();
                    let wpane = w.tern_pane_id;
                    let did_stop = w.dispatch_id.clone();
                    let whost_stop = w.host_name.clone();
                    let did_rel = w.dispatch_id.clone();
                    let whost_rel = w.host_name.clone();
                    body = body.child(
                        row()
                            .key(format!("ov-bot-wrk-{}", w.dispatch_id))
                            .w_full()
                            .padding(10.0)
                            .gap(8.0)
                            .radius(8.0)
                            .center_y()
                            .fill(t.surface)
                            .border(1.0, t.border_subtle)
                            .child(icons::svg(&icons::GIT_BRANCH, 14.0, t.info))
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(2.0)
                                    .child(
                                        text(w.title.clone())
                                            .font(TextStyle::new(12.0, 600.0))
                                            .color(t.text),
                                    )
                                    .child(
                                        text(format!(
                                            "{} · {} · {}",
                                            w.dispatch_id,
                                            w.worktree_branch.as_deref().unwrap_or("pane"),
                                            w.progress_note.as_deref().unwrap_or(&w.status)
                                        ))
                                        .font(TextStyle::new(11.0, 400.0))
                                        .color(t.text_muted),
                                    ),
                            )
                            .child(pill_chip(w.host_name.clone(), t.host_remote_fg, t.host_remote_bg))
                            .child(pill_chip(w.status.clone(), t.working_fg, t.working_bg))
                            .child(
                                row()
                                    .key(format!("wrk-open-{}", w.dispatch_id))
                                    .h(22.0)
                                    .px(8.0)
                                    .radius(5.0)
                                    .center()
                                    .cursor(Cursor::Pointer)
                                    .fill(t.accent.alpha(0.16))
                                    .border(1.0, t.accent.alpha(0.38))
                                    .hover_fill(t.accent.alpha(0.28))
                                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                                        if !s.demo_mode {
                                            s.send(AppToBridge::BotOpenWorker {
                                                host: whost.clone(),
                                                session_name: wsess.clone(),
                                                pane_id: wpane,
                                            });
                                        }
                                    })
                                    .child(
                                        text("Mở")
                                            .font(TextStyle::new(10.5, 600.0))
                                            .color(t.accent),
                                    ),
                            )
                            .child(
                                row()
                                    .key(format!("wrk-stop-{}", w.dispatch_id))
                                    .h(22.0)
                                    .px(8.0)
                                    .radius(5.0)
                                    .center()
                                    .cursor(Cursor::Pointer)
                                    .fill(t.waiting_bg)
                                    .border(1.0, t.waiting_fg.alpha(0.38))
                                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                                        s.stop_worker(&whost_stop, &did_stop);
                                    })
                                    .child(
                                        text("Dừng")
                                            .font(TextStyle::new(10.5, 600.0))
                                            .color(t.waiting_fg),
                                    ),
                            )
                            .child(
                                row()
                                    .key(format!("wrk-rel-{}", w.dispatch_id))
                                    .h(22.0)
                                    .px(8.0)
                                    .radius(5.0)
                                    .center()
                                    .cursor(Cursor::Pointer)
                                    .fill(t.chip_muted_bg)
                                    .border(1.0, t.border_subtle)
                                    .hover_fill(t.danger_bg)
                                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                                        s.release_worker(&whost_rel, &did_rel);
                                    })
                                    .child(
                                        text("Release")
                                            .font(TextStyle::new(10.5, 500.0))
                                            .color(t.text_secondary),
                                    ),
                            ),
                    );
                }
            }
        }
        BotDetailTab::Automations => {
            body = populate_automations_list(body, s, Some(&bref), "bot-auto", t);
        }
        BotDetailTab::SoulMemory => {
            let br_reload = bref.clone();
            let br_save_soul = bref.clone();
            let br_save_mem = bref.clone();

            let soul_input = text_input(&s.soul_edit, TextStyle::new(11.5, 400.0).lh(17.0))
                .key(format!("ov-soul-edit-{bref}"))
                .label("SOUL.md editor")
                .w_full()
                .min_h(120.0)
                .color(t.text)
                .placeholder("# Bot SOUL.md...", t.text_muted)
                .on_edit(|s: &mut AppState| &mut s.soul_edit);

            let mem_input = text_input(&s.memory_edit, TextStyle::new(11.5, 400.0).lh(17.0))
                .key(format!("ov-mem-edit-{bref}"))
                .label("MEMORY.md editor")
                .w_full()
                .min_h(140.0)
                .color(t.text)
                .placeholder("- [YYYY-MM-DD] Ghi nhớ...", t.text_muted)
                .on_edit(|s: &mut AppState| &mut s.memory_edit);

            body = body
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("Sửa trực tiếp SOUL.md & MEMORY.md (tự động đồng bộ vào preamble.md)")
                                .font(TextStyle::new(11.0, 400.0))
                                .color(t.text_muted),
                        )
                        .child(spacer())
                        .child(
                            row()
                                .key("ov-home-reload")
                                .h(24.0)
                                .px(9.0)
                                .gap(4.0)
                                .radius(5.0)
                                .center()
                                .cursor(Cursor::Pointer)
                                .fill(t.chip_muted_bg)
                                .border(1.0, t.border_subtle)
                                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                                    s.home_edit_bot_ref = None;
                                    if !s.demo_mode {
                                        s.send(AppToBridge::BotRequestHomeFiles {
                                            bot_ref: br_reload.clone(),
                                        });
                                    } else {
                                        s.sync_home_editors_for(&br_reload);
                                    }
                                })
                                .child(icons::svg(&icons::REFRESH, 11.0, t.text_secondary))
                                .child(
                                    text("Tải lại")
                                        .font(TextStyle::new(10.5, 500.0))
                                        .color(t.text_secondary),
                                ),
                        ),
                )
                .child(home_editor_card(
                    "SOUL.md",
                    soul_input,
                    "Lưu SOUL.md",
                    "save-soul",
                    move |s: &mut AppState| s.save_home_file(&br_save_soul, "SOUL.md"),
                    t,
                ))
                .child(home_editor_card(
                    "MEMORY.md",
                    mem_input,
                    "Lưu MEMORY.md",
                    "save-memory",
                    move |s: &mut AppState| s.save_home_file(&br_save_mem, "MEMORY.md"),
                    t,
                ));
        }
        BotDetailTab::Settings => {
            let br_del = bref.clone();
            body = body
                .child(
                    col()
                        .w_full()
                        .padding(12.0)
                        .gap(6.0)
                        .radius(8.0)
                        .fill(t.surface)
                        .border(1.0, t.border_subtle)
                        .child(setting_kv("Bot Ref", &bref, t))
                        .child(setting_kv("Host", &bot.host_name, t))
                        .child(setting_kv("Transport", transport_lbl, t))
                        .child(setting_kv("Agent", &bot.agent, t))
                        .child(setting_kv("Model", bot.model.as_deref().unwrap_or("default"), t))
                        .child(setting_kv("Role", bot.role.as_str(), t)),
                )
                .child(
                    row()
                        .key("ov-bot-delete")
                        .h(28.0)
                        .px(12.0)
                        .gap(6.0)
                        .radius(6.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.danger_bg)
                        .border(1.0, t.danger.alpha(0.45))
                        .hover_fill(t.danger.alpha(0.26))
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            s.delete_bot(&br_del);
                        })
                        .child(icons::svg(&icons::TRASH, 12.0, t.danger))
                        .child(
                            text("Xóa Bot khỏi danh sách")
                                .font(TextStyle::new(11.5, 600.0))
                                .color(t.danger),
                        ),
                );
        }
    }

    col()
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(t.bg)
        .child(header)
        .child(tabs)
        .child(body)
}

fn detail_tab_pill(
    label: &str,
    tab: BotDetailTab,
    active: bool,
    bot_ref: &str,
    t: ThemeColors,
) -> El {
    let br = bot_ref.to_string();
    let tab_key = match tab {
        BotDetailTab::Items => "items",
        BotDetailTab::Workers => "workers",
        BotDetailTab::Automations => "automations",
        BotDetailTab::SoulMemory => "soul",
        BotDetailTab::Settings => "settings",
    };
    row()
        .key(format!("ov-bdt-{tab_key}"))
        .h(24.0)
        .px(10.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if active {
            t.accent.alpha(0.18)
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if active {
                t.accent.alpha(0.45)
            } else {
                t.border_subtle
            },
        )
        .hover_fill(t.surface_hover)
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.bot_detail_tab = tab;
            if tab == BotDetailTab::SoulMemory
                && !s.demo_mode
                && !s.bot_home_files.contains_key(&br)
            {
                s.send(AppToBridge::BotRequestHomeFiles {
                    bot_ref: br.clone(),
                });
            }
        })
        .child(
            text(label.to_string())
                .font(TextStyle::new(11.0, if active { 600.0 } else { 500.0 }))
                .color(if active { t.accent } else { t.text_secondary }),
        )
}

fn home_editor_card<F>(
    title: &str,
    editor: El,
    save_label: &str,
    save_key: &str,
    on_save: F,
    t: ThemeColors,
) -> El
where
    F: Fn(&mut AppState) + Send + Sync + 'static,
{
    col()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.border_subtle)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(title.to_string())
                        .font(TextStyle::new(11.5, 700.0))
                        .color(t.accent),
                )
                .child(spacer())
                .child(
                    row()
                        .key(save_key.to_string())
                        .h(24.0)
                        .px(10.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.accent.alpha(0.18))
                        .border(1.0, t.accent.alpha(0.42))
                        .hover_fill(t.accent.alpha(0.28))
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            on_save(s);
                        })
                        .child(
                            text(save_label.to_string())
                                .font(TextStyle::new(10.5, 600.0))
                                .color(t.accent),
                        ),
                ),
        )
        .child(
            col()
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(editor),
        )
}

fn build_run_dag_card(run: &RunSummary, t: ThemeColors) -> El {
    let mut tasks_col = col().w_full().gap(5.0);
    for task in &run.tasks {
        let (tfg, tbg) = match task.status.as_str() {
            "succeeded" => (t.unread_fg, t.read_bg),
            "running" => (t.working_fg, t.working_bg),
            "ready" => (t.info, t.info_bg),
            "failed" | "canceled" => (t.danger, t.danger_bg),
            _ => (t.text_muted, t.chip_muted_bg),
        };
        let mut trow = row()
            .key(format!("dag-task-{}", task.id))
            .w_full()
            .px(8.0)
            .py(5.0)
            .gap(6.0)
            .radius(6.0)
            .center_y()
            .fill(t.bg)
            .border(1.0, t.border_subtle)
            .child(pill_chip(task.id.clone(), t.text_muted, t.chip_muted_bg))
            .child(
                text(task.title.clone())
                    .font(TextStyle::new(11.5, 500.0))
                    .color(t.text)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            );
        if !task.deps.is_empty() {
            trow = trow.child(pill_chip(
                format!("← {}", task.deps.join(", ")),
                t.text_secondary,
                t.chip_muted_bg,
            ));
        }
        trow = trow
            .child(pill_chip(task.target_host.clone(), t.host_remote_fg, t.host_remote_bg))
            .child(pill_chip(task.status.clone(), tfg, tbg));
        tasks_col = tasks_col.child(trow);
    }

    col()
        .key(format!("dag-run-{}", run.id))
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.accent.alpha(0.32))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(pill_chip(run.id.clone(), t.accent, t.accent.alpha(0.16)))
                .child(
                    text(run.objective.clone())
                        .font(TextStyle::new(12.0, 600.0))
                        .color(t.text)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                )
                .child(pill_chip(
                    run.status.clone(),
                    if run.status == "active" { t.working_fg } else { t.unread_fg },
                    if run.status == "active" { t.working_bg } else { t.read_bg },
                )),
        )
        .child(tasks_col)
}

fn setting_kv(k: &str, v: &str, t: ThemeColors) -> El {
    row()
        .w_full()
        .gap(10.0)
        .child(
            text(k.to_string())
                .w(110.0)
                .font(TextStyle::new(11.5, 600.0))
                .color(t.text_muted),
        )
        .child(
            text(v.to_string())
                .font(TextStyle::new(11.5, 500.0))
                .color(t.text),
        )
}

pub fn build_overview_needs_you_view(s: &AppState, t: ThemeColors) -> El {
    let ny_items: Vec<&WorkItemSummary> = s
        .bots
        .items
        .iter()
        .filter(|it| it.status == WorkItemStatus::NeedsYou)
        .collect();

    let mut list = col()
        .key("ov-ny-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .gap(12.0)
        .scroll(ScrollSpec { stick_bottom: false });

    if ny_items.is_empty() {
        list = list.child(
            col()
                .w_full()
                .padding(24.0)
                .gap(6.0)
                .radius(10.0)
                .fill(t.group_bg)
                .border(1.0, t.border_subtle)
                .child(
                    text("Không có yêu cầu nào đang chờ bạn duyệt")
                        .font(TextStyle::new(13.0, 600.0))
                        .color(t.text),
                )
                .child(
                    text("Khi bất kỳ Bot nào (local hoặc remote) cần quyết định, câu hỏi và lựa chọn nhanh sẽ hiện tại đây.")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(t.text_muted),
                ),
        );
    } else {
        for it in ny_items {
            list = list.child(build_work_item_card(s, it, t));
        }
    }

    col()
        .key("ov-ny-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(t.bg)
        .child(list)
}

fn build_work_item_card(s: &AppState, it: &WorkItemSummary, t: ThemeColors) -> El {
    let (st_fg, st_bg) = match it.status {
        WorkItemStatus::NeedsYou => (t.waiting_fg, t.waiting_bg),
        WorkItemStatus::InProgress => (t.working_fg, t.working_bg),
        WorkItemStatus::Waiting => (t.info, t.info_bg),
        WorkItemStatus::Done => (t.unread_fg, t.read_bg),
        _ => (t.text_muted, t.chip_muted_bg),
    };

    let br_done = it.bot_ref.clone();
    let iid_done = it.id;
    let br_cancel = it.bot_ref.clone();
    let iid_cancel = it.id;

    let mut hdr_row = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(pill_chip(format!("#{}", it.id), t.text_muted, t.chip_muted_bg))
        .child(pill_chip(it.bot_name.clone(), t.accent, t.accent.alpha(0.15)))
        .child(pill_chip(it.host_name.clone(), t.host_remote_fg, t.host_remote_bg))
        .child(
            text(it.title.clone())
                .font(TextStyle::new(12.5, 600.0))
                .color(t.text)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(pill_chip(it.status.label().into(), st_fg, st_bg));

    if !it.status.is_closed() {
        hdr_row = hdr_row
            .child(
                row()
                    .key(format!("wi-done-{}-{}", it.bot_ref, it.id))
                    .h(20.0)
                    .px(7.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(t.read_bg)
                    .hover_fill(t.unread_fg.alpha(0.28))
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.update_work_item_status(&br_done, iid_done, "done", None, false);
                    })
                    .child(
                        text("Xong")
                            .font(TextStyle::new(10.0, 600.0))
                            .color(t.unread_fg),
                    ),
            )
            .child(
                row()
                    .key(format!("wi-cancel-{}-{}", it.bot_ref, it.id))
                    .h(20.0)
                    .px(7.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(t.chip_muted_bg)
                    .hover_fill(t.danger_bg)
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.update_work_item_status(
                            &br_cancel,
                            iid_cancel,
                            "canceled",
                            Some("Canceled from UI".into()),
                            false,
                        );
                    })
                    .child(
                        text("Hủy")
                            .font(TextStyle::new(10.0, 500.0))
                            .color(t.text_muted),
                    ),
            );
    }

    let mut card = col()
        .key(format!("wi-card-{}-{}", it.bot_ref, it.id))
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(9.0)
        .fill(t.surface)
        .border(
            1.0,
            if it.status == WorkItemStatus::NeedsYou {
                t.waiting_fg.alpha(0.45)
            } else {
                t.border_subtle
            },
        )
        .child(hdr_row);

    if let Some(ask) = &it.pending_ask {
        if !ask.context.trim().is_empty() {
            card = card.child(
                text(ask.context.clone())
                    .font(TextStyle::new(11.5, 400.0).lh(16.0))
                    .color(t.text_secondary),
            );
        }
        card = card.child(
            text(ask.question.clone())
                .font(TextStyle::new(12.0, 700.0))
                .color(t.waiting_fg),
        );

        if !ask.options.is_empty() {
            let mut opts_row = row().w_full().flex_wrap().gap(6.0);
            for (idx, opt) in ask.options.iter().enumerate() {
                let is_rec = ask.recommended == Some(idx + 1);
                let br = it.bot_ref.clone();
                let iid = it.id;
                let cid = Some(ask.comment_id.clone());
                let ans = opt.label.clone();
                opts_row = opts_row.child(
                    row()
                        .key(format!("wi-opt-{}-{}-{idx}", it.bot_ref, it.id))
                        .px(10.0)
                        .py(6.0)
                        .gap(5.0)
                        .radius(6.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .fill(if is_rec {
                            t.accent.alpha(0.20)
                        } else {
                            t.chip_muted_bg
                        })
                        .border(
                            1.0,
                            if is_rec {
                                t.accent.alpha(0.55)
                            } else {
                                t.border
                            },
                        )
                        .hover_fill(t.accent.alpha(0.30))
                        .help(opt.detail.clone().unwrap_or_default())
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            s.answer_bot_item(&br, iid, cid.clone(), ans.clone());
                        })
                        .child(if is_rec {
                            icons::svg(&icons::CHECK, 11.5, t.accent)
                        } else {
                            el()
                        })
                        .child(
                            text(if is_rec {
                                format!("{} (Đề xuất)", opt.label)
                            } else {
                                opt.label.clone()
                            })
                            .font(TextStyle::new(11.0, 600.0))
                            .color(if is_rec { t.accent } else { t.text }),
                        ),
                );
            }
            card = card.child(opts_row);
        }

        let edit_key = format!("{}:{}", it.bot_ref, it.id);
        let edit_ref = s.item_reply_edits.get(&edit_key).unwrap_or(&s.empty_reply_edit);
        let ek_edit = edit_key.clone();
        let br_sub = it.bot_ref.clone();
        let iid_sub = it.id;
        let cid_sub = Some(ask.comment_id.clone());
        let ek_sub = edit_key.clone();

        let reply_input = text_input(edit_ref, TextStyle::new(11.5, 400.0).lh(18.0))
            .key(format!("wi-input-{}-{}", it.bot_ref, it.id))
            .label(format!("Trả lời Work Item #{}", it.id))
            .single_line()
            .grow(1.0)
            .min_w(0.0)
            .color(t.text)
            .placeholder("Hoặc nhập câu trả lời tùy chỉnh…", t.text_muted)
            .on_edit(move |s: &mut AppState| {
                s.item_reply_edits
                    .entry(ek_edit.clone())
                    .or_insert_with(|| rune::TextEdit::new(""))
            })
            .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
                let msg = s
                    .item_reply_edits
                    .get(&ek_sub)
                    .map(|e| e.text.clone())
                    .unwrap_or_default();
                s.answer_bot_item(&br_sub, iid_sub, cid_sub.clone(), msg);
            });

        let br_btn = it.bot_ref.clone();
        let iid_btn = it.id;
        let cid_btn = Some(ask.comment_id.clone());
        let ek_btn = edit_key;

        card = card.child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .px(8.0)
                        .py(5.0)
                        .radius(6.0)
                        .fill(t.bg)
                        .border(1.0, t.border)
                        .child(reply_input),
                )
                .child(
                    row()
                        .key(format!("wi-send-{}-{}", it.bot_ref, it.id))
                        .h(28.0)
                        .px(10.0)
                        .gap(4.0)
                        .radius(6.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.accent.alpha(0.20))
                        .border(1.0, t.accent.alpha(0.45))
                        .hover_fill(t.accent.alpha(0.30))
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            let msg = s
                                .item_reply_edits
                                .get(&ek_btn)
                                .map(|e| e.text.clone())
                                .unwrap_or_default();
                            s.answer_bot_item(&br_btn, iid_btn, cid_btn.clone(), msg);
                        })
                        .child(icons::svg(&icons::SEND, 11.5, t.accent))
                        .child(
                            text("Gửi")
                                .font(TextStyle::new(11.0, 600.0))
                                .color(t.accent),
                        ),
                ),
        );
    } else if let Some(desc) = &it.description {
        card = card.child(
            text(desc.clone())
                .font(TextStyle::new(11.5, 400.0))
                .color(t.text_secondary),
        );
    }

    card
}

pub fn build_overview_automations_groups_view(s: &AppState, t: ThemeColors) -> El {
    let pending_members = s.bots.members.iter().filter(|m| !m.allowed).count() as u32;
    let sub_bar = row()
        .key("ov-ag-subbar")
        .w_full()
        .px(16.0)
        .py(9.0)
        .gap(8.0)
        .center_y()
        .fill(t.header_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(ag_subtab_pill(
            &format!("Lịch & Tự động ({})", s.bots.automations.len()),
            &icons::CLOCK,
            AutoGroupsSubTab::Automations,
            s.auto_groups_subtab == AutoGroupsSubTab::Automations,
            0,
            t,
        ))
        .child(ag_subtab_pill(
            &format!("Bot Groups ({})", s.bots.groups.len()),
            &icons::USERS,
            AutoGroupsSubTab::Groups,
            s.auto_groups_subtab == AutoGroupsSubTab::Groups,
            0,
            t,
        ))
        .child(ag_subtab_pill(
            &format!("Connectors & Allowlist ({})", s.bots.connectors.len()),
            &icons::GLOBE,
            AutoGroupsSubTab::Connectors,
            s.auto_groups_subtab == AutoGroupsSubTab::Connectors,
            pending_members,
            t,
        ))
        .child(spacer());

    let sub_body = match s.auto_groups_subtab {
        AutoGroupsSubTab::Automations => build_automations_subview(s, t),
        AutoGroupsSubTab::Groups => build_groups_subview(s, t),
        AutoGroupsSubTab::Connectors => build_connectors_subview(s, t),
    };

    col()
        .key("ov-auto-groups-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(t.bg)
        .child(sub_bar)
        .child(sub_body)
}

fn ag_subtab_pill(
    label: &str,
    icon: &'static rune::Icon,
    tab: AutoGroupsSubTab,
    active: bool,
    badge: u32,
    t: ThemeColors,
) -> El {
    let mut r = row()
        .key(format!("ag-sub-{label}"))
        .h(26.0)
        .px(10.0)
        .gap(6.0)
        .radius(6.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if active { t.accent.alpha(0.18) } else { Color::TRANSPARENT })
        .border(1.0, if active { t.accent.alpha(0.45) } else { t.border_subtle })
        .hover_fill(t.surface_hover)
        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
            s.auto_groups_subtab = tab;
        })
        .child(icons::svg(icon, 12.0, if active { t.accent } else { t.text_muted }))
        .child(
            text(label.to_string())
                .font(TextStyle::new(11.5, if active { 600.0 } else { 500.0 }))
                .color(if active { t.accent } else { t.text_secondary }),
        );
    if badge > 0 {
        r = r.child(pill_chip(format!("{badge} chờ"), t.waiting_fg, t.waiting_bg));
    }
    r
}

fn build_automations_subview(s: &AppState, t: ThemeColors) -> El {
    let list = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .gap(10.0)
        .scroll(ScrollSpec { stick_bottom: false });
    populate_automations_list(list, s, None, "ag-auto", t)
}

fn populate_automations_list(
    mut list: El,
    s: &AppState,
    scope_bot_ref: Option<&str>,
    key_prefix: &str,
    t: ThemeColors,
) -> El {
    let items: Vec<&AutomationSummary> = if let Some(bref) = scope_bot_ref {
        s.automations_for_bot(bref)
    } else {
        s.bots.automations.iter().collect()
    };

    let scope_owned = scope_bot_ref.map(ToString::to_string);
    let create_name_key = format!("{key_prefix}-create-name");
    let count_label = if let Some(bref) = scope_bot_ref {
        format!("{} automation của {bref}", items.len())
    } else {
        format!("{} automation trên toàn hệ thống", items.len())
    };

    list = list.child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                row()
                    .key(format!("{key_prefix}-new-btn"))
                    .h(26.0)
                    .px(10.0)
                    .gap(5.0)
                    .radius(6.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(t.accent.alpha(0.16))
                    .border(1.0, t.accent.alpha(0.42))
                    .hover_fill(t.accent.alpha(0.26))
                    .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                        if s.auto_form_mode == Some(AutoFormMode::Create) {
                            s.close_automation_editor();
                        } else {
                            s.open_create_automation(scope_owned.as_deref());
                            tx.focus(create_name_key.clone(), false);
                        }
                    })
                    .child(icons::svg(&icons::PLUS, 12.0, t.accent))
                    .child(
                        text("Tạo Automation")
                            .font(TextStyle::new(11.0, 600.0))
                            .color(t.accent),
                    ),
            )
            .child(spacer())
            .child(
                text(count_label)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(t.text_muted),
            ),
    );

    if s.auto_form_mode == Some(AutoFormMode::Create) {
        list = list.child(build_automation_form(
            s,
            scope_bot_ref,
            &format!("{key_prefix}-create"),
            false,
            t,
        ));
    }

    if items.is_empty() {
        let empty_msg = if scope_bot_ref.is_some() {
            "Bot này chưa có automation nào. Bấm 'Tạo Automation' để thêm lịch chạy tự động."
        } else {
            "Chưa có lịch/automation nào. Bấm 'Tạo Automation' hoặc dùng `tern-bot auto add`."
        };
        list = list.child(
            text(empty_msg)
                .font(TextStyle::new(12.0, 400.0))
                .color(t.text_muted),
        );
    } else {
        let show_bot_badge = scope_bot_ref.is_none();
        for a in items {
            let editing_this = matches!(
                &s.auto_form_mode,
                Some(AutoFormMode::Edit { automation_id, .. }) if automation_id == &a.id
            );
            if editing_this {
                list = list.child(build_automation_form(
                    s,
                    Some(&a.bot_ref),
                    &format!("{key_prefix}-ed-{}", a.id),
                    true,
                    t,
                ));
            } else {
                list = list.child(build_automation_card(a, show_bot_badge, key_prefix, t));
            }
        }
    }

    list
}

fn build_automation_form(
    s: &AppState,
    scope_bot_ref: Option<&str>,
    form_prefix: &str,
    is_edit: bool,
    t: ThemeColors,
) -> El {
    let target_ref = if !s.auto_form_bot_ref.is_empty() {
        s.auto_form_bot_ref.clone()
    } else {
        scope_bot_ref.unwrap_or("local/orch").to_string()
    };

    let mut form = col()
        .key(format!("{form_prefix}-drawer"))
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(9.0)
        .fill(t.surface)
        .border(1.0, t.accent.alpha(0.45))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icons::svg(
                    if is_edit { &icons::PENCIL } else { &icons::PLUS },
                    12.5,
                    t.accent,
                ))
                .child(
                    text(if is_edit {
                        "Chỉnh sửa Automation"
                    } else {
                        "Tạo Automation mới"
                    })
                    .font(TextStyle::new(12.0, 600.0))
                    .color(t.text),
                )
                .child(pill_chip(target_ref, t.accent, t.accent.alpha(0.14)))
                .child(spacer()),
        );

    if !is_edit && scope_bot_ref.is_none() && !s.bots.bots.is_empty() {
        let mut bot_row = row().w_full().flex_wrap().gap(5.0).center_y().child(
            text("Bot:")
                .font(TextStyle::new(10.5, 600.0))
                .color(t.text_muted),
        );
        for b in &s.bots.bots {
            let bref = b.bot_ref();
            let active = s.auto_form_bot_ref.eq_ignore_ascii_case(&bref);
            let bv = bref.clone();
            bot_row = bot_row.child(
                row()
                    .key(format!("{form_prefix}-bot-{bref}"))
                    .h(22.0)
                    .px(8.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(if active {
                        t.accent.alpha(0.20)
                    } else {
                        t.chip_muted_bg
                    })
                    .border(1.0, if active { t.accent } else { t.border_subtle })
                    .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                        s.auto_form_bot_ref = bv.clone();
                    })
                    .child(
                        text(format!("{} ({bref})", b.name))
                            .font(TextStyle::new(10.5, 600.0))
                            .color(if active { t.accent } else { t.text_secondary }),
                    ),
            );
        }
        form = form.child(bot_row);
    }

    let mut kind_row = row().w_full().flex_wrap().gap(5.0).center_y().child(
        text("Trigger:")
            .font(TextStyle::new(10.5, 600.0))
            .color(t.text_muted),
    );
    for k in [
        "cron",
        "interval",
        "once",
        "look_around",
        "memory_upkeep",
        "tern_event",
    ] {
        let active = s.auto_form_kind == k;
        let kv = k.to_string();
        kind_row = kind_row.child(
            row()
                .key(format!("{form_prefix}-k-{k}"))
                .h(22.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.20)
                } else {
                    t.chip_muted_bg
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.set_auto_form_kind(&kv);
                })
                .child(
                    text(k.to_string())
                        .font(TextStyle::new(10.5, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }

    let mut chat_row = row().w_full().gap(5.0).center_y().child(
        text("Chế độ Chat:")
            .font(TextStyle::new(10.5, 600.0))
            .color(t.text_muted),
    );
    for (mode_val, mode_lbl) in [("home", "Home Chat"), ("new", "Chat mới")] {
        let active = s.auto_form_chat_mode == mode_val;
        let mv = mode_val.to_string();
        chat_row = chat_row.child(
            row()
                .key(format!("{form_prefix}-chat-{mode_val}"))
                .h(22.0)
                .px(8.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.20)
                } else {
                    t.chip_muted_bg
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.auto_form_chat_mode = mv.clone();
                })
                .child(
                    text(mode_lbl)
                        .font(TextStyle::new(10.5, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }

    let (spec_label, spec_ph) = trigger_spec_meta(&s.auto_form_kind);
    let n_in = text_input(&s.auto_form_name, TextStyle::new(11.5, 500.0).lh(18.0))
        .key(format!("{form_prefix}-name"))
        .label("Tên Automation")
        .single_line()
        .w_full()
        .color(t.text)
        .placeholder("Tên lịch (vd: Nightly Audit)…", t.text_muted)
        .on_edit(|s: &mut AppState| &mut s.auto_form_name)
        .on_input_key(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                s.close_automation_editor();
                tx.blur();
                return true;
            }
            false
        });
    let sp_in = text_input(&s.auto_form_spec, TextStyle::new(11.0, 400.0).lh(17.0))
        .key(format!("{form_prefix}-spec"))
        .label(spec_label)
        .single_line()
        .w_full()
        .color(t.text)
        .placeholder(spec_ph, t.text_muted)
        .on_edit(|s: &mut AppState| &mut s.auto_form_spec)
        .on_input_key(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                s.close_automation_editor();
                tx.blur();
                return true;
            }
            false
        });
    let pr_in = text_input(&s.auto_form_prompt, TextStyle::new(11.0, 400.0).lh(17.0))
        .key(format!("{form_prefix}-prompt"))
        .label("Prompt Automation")
        .w_full()
        .min_h(56.0)
        .color(t.text)
        .placeholder("Prompt hướng dẫn bot khi chạy…", t.text_muted)
        .on_edit(|s: &mut AppState| &mut s.auto_form_prompt);

    let schedule_section = if is_cron_trigger_kind(&s.auto_form_kind) {
        build_cron_picker(s, form_prefix, t)
    } else {
        let mut quick_row = row().w_full().flex_wrap().gap(5.0).center_y().child(
            text("Chọn nhanh:")
                .font(TextStyle::new(10.5, 600.0))
                .color(t.text_muted),
        );
        let presets: &[(&str, &str)] = match s.auto_form_kind.as_str() {
            "interval" | "look_around" => &[
                ("5m", "5m"),
                ("10m", "10m"),
                ("15m", "15m"),
                ("30m", "30m"),
                ("1h", "1h"),
                ("2h", "2h"),
                ("6h", "6h"),
                ("1d", "1d"),
            ],
            "once" => &[
                ("5m", "5m"),
                ("15m", "15m"),
                ("30m", "30m"),
                ("1h", "1h"),
                ("2h", "2h"),
                ("6h", "6h"),
                ("1d", "1d"),
            ],
            _ => &[
                ("agent_finished", "agent_finished"),
                ("command_finished", "command_finished"),
                ("pane_closed", "pane_closed"),
                ("*", "* (tất cả)"),
            ],
        };
        let cur_spec = s.auto_form_spec.text.trim();
        for (val, lbl) in presets {
            let active = cur_spec == *val;
            let vv = (*val).to_string();
            quick_row = quick_row.child(cron_chip(
                format!("{form_prefix}-qp-{val}"),
                lbl,
                active,
                t,
                move |s: &mut AppState, _tx: &mut Tx| {
                    s.auto_form_spec = rune::TextEdit::new(&vv);
                    s.auto_form_error = None;
                },
            ));
        }
        col()
            .w_full()
            .gap(6.0)
            .child(quick_row)
            .child(
                row()
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .radius(6.0)
                    .fill(t.bg)
                    .border(1.0, t.border)
                    .child(sp_in),
            )
    };

    form = form
        .child(kind_row)
        .child(chat_row)
        .child(
            row()
                .w_full()
                .px(8.0)
                .py(5.0)
                .radius(6.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(n_in),
        )
        .child(schedule_section)
        .child(
            row()
                .w_full()
                .px(8.0)
                .py(6.0)
                .radius(6.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(pr_in),
        );

    if let Some(err) = &s.auto_form_error {
        form = form.child(
            text(err.clone())
                .font(TextStyle::new(11.0, 500.0))
                .color(t.danger),
        );
    }

    form.child(
        row()
            .w_full()
            .gap(6.0)
            .child(spacer())
            .child(
                row()
                    .key(format!("{form_prefix}-cancel"))
                    .h(24.0)
                    .px(10.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(t.chip_muted_bg)
                    .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                        s.close_automation_editor();
                    })
                    .child(
                        text("Hủy")
                            .font(TextStyle::new(11.0, 500.0))
                            .color(t.text_secondary),
                    ),
            )
            .child(
                row()
                    .key(format!("{form_prefix}-save"))
                    .h(24.0)
                    .px(12.0)
                    .radius(5.0)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(t.accent.alpha(0.22))
                    .border(1.0, t.accent.alpha(0.48))
                    .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                        s.submit_automation_form();
                    })
                    .child(
                        text(if is_edit { "Cập nhật" } else { "Lưu Lịch" })
                            .font(TextStyle::new(11.0, 600.0))
                            .color(t.accent),
                    ),
            ),
    )
}

fn cron_chip(
    key: String,
    label: &str,
    active: bool,
    t: ThemeColors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .h(22.0)
        .px(8.0)
        .radius(5.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(if active {
            t.accent.alpha(0.20)
        } else {
            t.chip_muted_bg
        })
        .border(1.0, if active { t.accent } else { t.border_subtle })
        .hover_fill(if active {
            t.accent.alpha(0.28)
        } else {
            t.surface_hover
        })
        .on_press_tx(on_press)
        .child(
            text(label.to_string())
                .font(TextStyle::new(10.5, 600.0))
                .color(if active { t.accent } else { t.text_secondary }),
        )
}

fn cron_stepper_btn(
    key: String,
    label: &str,
    t: ThemeColors,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .size(22.0, 22.0)
        .radius(5.0)
        .center()
        .cursor(Cursor::Pointer)
        .fill(t.chip_muted_bg)
        .border(1.0, t.border_subtle)
        .hover_fill(t.surface_hover)
        .on_press_tx(on_press)
        .child(
            text(label.to_string())
                .font(TextStyle::new(12.0, 700.0))
                .color(t.text),
        )
}

fn build_cron_hour_grid(s: &AppState, form_prefix: &str, t: ThemeColors) -> El {
    let cur = s.auto_cron_picker.hour;
    let mut grid = row().w_full().flex_wrap().gap(4.0);
    for h in 0u8..24 {
        let active = cur == h;
        grid = grid.child(
            row()
                .key(format!("{form_prefix}-hg-{h}"))
                .w(32.0)
                .h(22.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.22)
                } else {
                    t.surface
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .hover_fill(t.surface_hover)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.set_cron_hour(h);
                })
                .child(
                    text(format!("{h:02}"))
                        .font(TextStyle::new(10.5, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }
    col()
        .w_full()
        .padding(7.0)
        .gap(4.0)
        .radius(6.0)
        .fill(t.group_bg)
        .border(1.0, t.border_subtle)
        .child(
            text("Chọn giờ (00–23):")
                .font(TextStyle::new(10.0, 600.0))
                .color(t.text_muted),
        )
        .child(grid)
}

fn build_cron_minute_grid(s: &AppState, form_prefix: &str, t: ThemeColors) -> El {
    let cur = s.auto_cron_picker.minute;
    let mut grid = row().w_full().flex_wrap().gap(4.0);
    for step in 0u8..12 {
        let m = step * 5;
        let active = cur == m;
        grid = grid.child(
            row()
                .key(format!("{form_prefix}-mg-{m}"))
                .w(38.0)
                .h(22.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.22)
                } else {
                    t.surface
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .hover_fill(t.surface_hover)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.set_cron_minute(m);
                })
                .child(
                    text(format!(":{m:02}"))
                        .font(TextStyle::new(10.5, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }
    col()
        .w_full()
        .padding(7.0)
        .gap(4.0)
        .radius(6.0)
        .fill(t.group_bg)
        .border(1.0, t.border_subtle)
        .child(
            text("Chọn phút nhanh (dùng nút -/+ để chỉnh lẻ từng phút):")
                .font(TextStyle::new(10.0, 600.0))
                .color(t.text_muted),
        )
        .child(grid)
}

fn build_cron_day_grid(s: &AppState, form_prefix: &str, t: ThemeColors) -> El {
    let cur = s.auto_cron_picker.day_of_month;
    let mut grid = row().w_full().flex_wrap().gap(4.0);
    for d in 1u8..=31 {
        let active = cur == d;
        grid = grid.child(
            row()
                .key(format!("{form_prefix}-dg-{d}"))
                .w(30.0)
                .h(22.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    t.accent.alpha(0.22)
                } else {
                    t.surface
                })
                .border(1.0, if active { t.accent } else { t.border_subtle })
                .hover_fill(t.surface_hover)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.set_cron_day_of_month(d);
                })
                .child(
                    text(format!("{d}"))
                        .font(TextStyle::new(10.5, 600.0))
                        .color(if active { t.accent } else { t.text_secondary }),
                ),
        );
    }
    col()
        .w_full()
        .padding(7.0)
        .gap(4.0)
        .radius(6.0)
        .fill(t.group_bg)
        .border(1.0, t.border_subtle)
        .child(
            text("Chọn ngày trong tháng (1–31):")
                .font(TextStyle::new(10.0, 600.0))
                .color(t.text_muted),
        )
        .child(grid)
}

fn build_cron_time_picker_rows(s: &AppState, form_prefix: &str, t: ThemeColors) -> El {
    let p = &s.auto_cron_picker;
    let hour_open = s.auto_cron_grid == Some(CronPopupGrid::Hour);
    let min_open = s.auto_cron_grid == Some(CronPopupGrid::Minute);

    let time_row = row()
        .w_full()
        .flex_wrap()
        .gap(6.0)
        .center_y()
        .child(
            text("Giờ chạy:")
                .font(TextStyle::new(10.5, 600.0))
                .color(t.text_muted),
        )
        .child(
            row()
                .gap(3.0)
                .center_y()
                .child(cron_stepper_btn(
                    format!("{form_prefix}-hr-dec"),
                    "-",
                    t,
                    |s: &mut AppState, _tx: &mut Tx| s.step_cron_hour(-1),
                ))
                .child(
                    row()
                        .key(format!("{form_prefix}-hr-val"))
                        .h(22.0)
                        .px(9.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(if hour_open {
                            t.accent.alpha(0.20)
                        } else {
                            t.surface
                        })
                        .border(1.0, if hour_open { t.accent } else { t.border })
                        .hover_fill(t.surface_hover)
                        .help("Bấm để chọn nhanh giờ (00–23)")
                        .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                            s.toggle_cron_grid(CronPopupGrid::Hour);
                        })
                        .child(
                            text(format!("{:02} giờ ▾", p.hour))
                                .font(TextStyle::new(11.0, 600.0))
                                .color(if hour_open { t.accent } else { t.text }),
                        ),
                )
                .child(cron_stepper_btn(
                    format!("{form_prefix}-hr-inc"),
                    "+",
                    t,
                    |s: &mut AppState, _tx: &mut Tx| s.step_cron_hour(1),
                )),
        )
        .child(
            text(":")
                .font(TextStyle::new(12.0, 700.0))
                .color(t.text_muted),
        )
        .child(
            row()
                .gap(3.0)
                .center_y()
                .child(cron_stepper_btn(
                    format!("{form_prefix}-min-dec"),
                    "-",
                    t,
                    |s: &mut AppState, _tx: &mut Tx| s.step_cron_minute(-1),
                ))
                .child(
                    row()
                        .key(format!("{form_prefix}-min-val"))
                        .h(22.0)
                        .px(9.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(if min_open {
                            t.accent.alpha(0.20)
                        } else {
                            t.surface
                        })
                        .border(1.0, if min_open { t.accent } else { t.border })
                        .hover_fill(t.surface_hover)
                        .help("Bấm để chọn nhanh phút (:00–:55)")
                        .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                            s.toggle_cron_grid(CronPopupGrid::Minute);
                        })
                        .child(
                            text(format!("{:02} phút ▾", p.minute))
                                .font(TextStyle::new(11.0, 600.0))
                                .color(if min_open { t.accent } else { t.text }),
                        ),
                )
                .child(cron_stepper_btn(
                    format!("{form_prefix}-min-inc"),
                    "+",
                    t,
                    |s: &mut AppState, _tx: &mut Tx| s.step_cron_minute(1),
                )),
        );

    let mut presets_row = row().w_full().flex_wrap().gap(5.0).center_y().child(
        text("Chọn nhanh:")
            .font(TextStyle::new(10.5, 600.0))
            .color(t.text_muted),
    );
    for (hh, mm) in [
        (3u8, 15u8),
        (7, 0),
        (8, 0),
        (9, 0),
        (12, 0),
        (18, 0),
        (21, 0),
        (23, 0),
    ] {
        let active = p.hour == hh && p.minute == mm;
        presets_row = presets_row.child(cron_chip(
            format!("{form_prefix}-tp-{hh:02}{mm:02}"),
            &format!("{hh:02}:{mm:02}"),
            active,
            t,
            move |s: &mut AppState, _tx: &mut Tx| s.apply_cron_time_preset(hh, mm),
        ));
    }

    let mut box_col = col().w_full().gap(6.0).child(time_row);
    if hour_open {
        box_col = box_col.child(build_cron_hour_grid(s, form_prefix, t));
    } else if min_open {
        box_col = box_col.child(build_cron_minute_grid(s, form_prefix, t));
    }
    box_col.child(presets_row)
}

fn build_cron_picker(s: &AppState, form_prefix: &str, t: ThemeColors) -> El {
    let p = &s.auto_cron_picker;
    let mut mode_row = row().w_full().flex_wrap().gap(5.0).center_y().child(
        text("Kiểu lịch:")
            .font(TextStyle::new(10.5, 600.0))
            .color(t.text_muted),
    );
    for (mode, lbl) in [
        (CronMode::EveryMinutes, "Mỗi phút"),
        (CronMode::Hourly, "Mỗi giờ"),
        (CronMode::Daily, "Hằng ngày"),
        (CronMode::Weekly, "Hằng tuần"),
        (CronMode::Monthly, "Hằng tháng"),
        (CronMode::Custom, "Tùy chỉnh"),
    ] {
        mode_row = mode_row.child(cron_chip(
            format!("{form_prefix}-cm-{mode:?}"),
            lbl,
            p.mode == mode,
            t,
            move |s: &mut AppState, _tx: &mut Tx| s.set_cron_mode(mode),
        ));
    }

    let mut panel = col()
        .key(format!("{form_prefix}-cron-picker"))
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(7.0)
        .fill(t.bg)
        .border(1.0, t.border)
        .child(mode_row);

    match p.mode {
        CronMode::EveryMinutes => {
            let mut r = row()
                .w_full()
                .flex_wrap()
                .gap(5.0)
                .center_y()
                .child(
                    text("Lặp mỗi:")
                        .font(TextStyle::new(10.5, 600.0))
                        .color(t.text_muted),
                )
                .child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-em-dec"),
                            "-",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_every_minutes(-1),
                        ))
                        .child(
                            row()
                                .h(22.0)
                                .px(9.0)
                                .radius(5.0)
                                .center()
                                .fill(t.surface)
                                .border(1.0, t.border)
                                .child(
                                    text(format!("{} phút", p.every_minutes))
                                        .font(TextStyle::new(11.0, 600.0))
                                        .color(t.text),
                                ),
                        )
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-em-inc"),
                            "+",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_every_minutes(1),
                        )),
                );
            for n in [5u8, 10, 15, 20, 30, 45] {
                r = r.child(cron_chip(
                    format!("{form_prefix}-em-{n}"),
                    &format!("{n}p"),
                    p.every_minutes == n,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_every_minutes(n),
                ));
            }
            panel = panel.child(r);
        }
        CronMode::Hourly => {
            let mut hr_row = row()
                .w_full()
                .flex_wrap()
                .gap(5.0)
                .center_y()
                .child(
                    text("Lặp mỗi:")
                        .font(TextStyle::new(10.5, 600.0))
                        .color(t.text_muted),
                )
                .child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-eh-dec"),
                            "-",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_every_hours(-1),
                        ))
                        .child(
                            row()
                                .h(22.0)
                                .px(9.0)
                                .radius(5.0)
                                .center()
                                .fill(t.surface)
                                .border(1.0, t.border)
                                .child(
                                    text(format!("{} giờ", p.every_hours))
                                        .font(TextStyle::new(11.0, 600.0))
                                        .color(t.text),
                                ),
                        )
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-eh-inc"),
                            "+",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_every_hours(1),
                        )),
                );
            for h in [1u8, 2, 3, 4, 6, 8, 12] {
                hr_row = hr_row.child(cron_chip(
                    format!("{form_prefix}-eh-{h}"),
                    &format!("{h}h"),
                    p.every_hours == h,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_every_hours(h),
                ));
            }

            let min_open = s.auto_cron_grid == Some(CronPopupGrid::Minute);
            let mut min_row = row()
                .w_full()
                .flex_wrap()
                .gap(5.0)
                .center_y()
                .child(
                    text("Tại phút:")
                        .font(TextStyle::new(10.5, 600.0))
                        .color(t.text_muted),
                )
                .child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-hm-dec"),
                            "-",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_minute(-1),
                        ))
                        .child(
                            row()
                                .key(format!("{form_prefix}-hm-val"))
                                .h(22.0)
                                .px(9.0)
                                .radius(5.0)
                                .center()
                                .cursor(Cursor::Pointer)
                                .fill(if min_open {
                                    t.accent.alpha(0.20)
                                } else {
                                    t.surface
                                })
                                .border(1.0, if min_open { t.accent } else { t.border })
                                .hover_fill(t.surface_hover)
                                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                                    s.toggle_cron_grid(CronPopupGrid::Minute);
                                })
                                .child(
                                    text(format!(":{:02} ▾", p.minute))
                                        .font(TextStyle::new(11.0, 600.0))
                                        .color(if min_open { t.accent } else { t.text }),
                                ),
                        )
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-hm-inc"),
                            "+",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_minute(1),
                        )),
                );
            for m in [0u8, 15, 30, 45] {
                min_row = min_row.child(cron_chip(
                    format!("{form_prefix}-hm-{m}"),
                    &format!(":{m:02}"),
                    p.minute == m,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_minute(m),
                ));
            }

            panel = panel.child(hr_row).child(min_row);
            if min_open {
                panel = panel.child(build_cron_minute_grid(s, form_prefix, t));
            }
        }
        CronMode::Daily => {
            panel = panel.child(build_cron_time_picker_rows(s, form_prefix, t));
        }
        CronMode::Weekly => {
            let mut wd_row = row().w_full().flex_wrap().gap(5.0).center_y().child(
                text("Các thứ:")
                    .font(TextStyle::new(10.5, 600.0))
                    .color(t.text_muted),
            );
            for (idx, lbl) in [
                (1usize, "T2"),
                (2, "T3"),
                (3, "T4"),
                (4, "T5"),
                (5, "T6"),
                (6, "T7"),
                (0, "CN"),
            ] {
                wd_row = wd_row.child(cron_chip(
                    format!("{form_prefix}-wd-{idx}"),
                    lbl,
                    p.weekdays[idx],
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.toggle_cron_weekday(idx),
                ));
            }
            let mon_fri = [false, true, true, true, true, true, false];
            let weekend = [true, false, false, false, false, false, true];
            let all_days = [true; 7];
            wd_row = wd_row
                .child(cron_chip(
                    format!("{form_prefix}-wd-mf"),
                    "T2–T6",
                    p.weekdays == mon_fri,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_weekdays(mon_fri),
                ))
                .child(cron_chip(
                    format!("{form_prefix}-wd-we"),
                    "Cuối tuần",
                    p.weekdays == weekend,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_weekdays(weekend),
                ))
                .child(cron_chip(
                    format!("{form_prefix}-wd-all"),
                    "Cả tuần",
                    p.weekdays == all_days,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_weekdays(all_days),
                ));

            panel = panel
                .child(wd_row)
                .child(build_cron_time_picker_rows(s, form_prefix, t));
        }
        CronMode::Monthly => {
            let day_open = s.auto_cron_grid == Some(CronPopupGrid::DayOfMonth);
            let mut day_row = row()
                .w_full()
                .flex_wrap()
                .gap(5.0)
                .center_y()
                .child(
                    text("Ngày:")
                        .font(TextStyle::new(10.5, 600.0))
                        .color(t.text_muted),
                )
                .child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-dom-dec"),
                            "-",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_day_of_month(-1),
                        ))
                        .child(
                            row()
                                .key(format!("{form_prefix}-dom-val"))
                                .h(22.0)
                                .px(9.0)
                                .radius(5.0)
                                .center()
                                .cursor(Cursor::Pointer)
                                .fill(if day_open {
                                    t.accent.alpha(0.20)
                                } else {
                                    t.surface
                                })
                                .border(1.0, if day_open { t.accent } else { t.border })
                                .hover_fill(t.surface_hover)
                                .help("Bấm để chọn nhanh ngày (1–31)")
                                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                                    s.toggle_cron_grid(CronPopupGrid::DayOfMonth);
                                })
                                .child(
                                    text(format!("Ngày {} ▾", p.day_of_month))
                                        .font(TextStyle::new(11.0, 600.0))
                                        .color(if day_open { t.accent } else { t.text }),
                                ),
                        )
                        .child(cron_stepper_btn(
                            format!("{form_prefix}-dom-inc"),
                            "+",
                            t,
                            |s: &mut AppState, _tx: &mut Tx| s.step_cron_day_of_month(1),
                        )),
                );
            for d in [1u8, 5, 10, 15, 25, 28] {
                day_row = day_row.child(cron_chip(
                    format!("{form_prefix}-dom-{d}"),
                    &format!("Ngày {d}"),
                    p.day_of_month == d,
                    t,
                    move |s: &mut AppState, _tx: &mut Tx| s.set_cron_day_of_month(d),
                ));
            }
            panel = panel.child(day_row);
            if day_open {
                panel = panel.child(build_cron_day_grid(s, form_prefix, t));
            }
            panel = panel.child(build_cron_time_picker_rows(s, form_prefix, t));
        }
        CronMode::Custom => {
            let (spec_label, spec_ph) = trigger_spec_meta(&s.auto_form_kind);
            let custom_in = text_input(&s.auto_form_spec, TextStyle::new(11.0, 400.0).lh(17.0))
                .key(format!("{form_prefix}-spec"))
                .label(spec_label)
                .single_line()
                .w_full()
                .color(t.text)
                .placeholder(spec_ph, t.text_muted)
                .on_edit(|s: &mut AppState| &mut s.auto_form_spec)
                .on_input_key(|s: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
                    if ev.key == Key::Escape {
                        s.close_automation_editor();
                        tx.blur();
                        return true;
                    }
                    false
                });
            panel = panel
                .child(
                    row()
                        .w_full()
                        .px(8.0)
                        .py(5.0)
                        .radius(6.0)
                        .fill(t.surface)
                        .border(1.0, t.border)
                        .child(custom_in),
                )
                .child(
                    text("Định dạng 5 trường: phút (0-59) · giờ (0-23) · ngày (1-31) · tháng (1-12) · thứ (0-6, 0=CN)")
                        .font(TextStyle::new(10.0, 400.0))
                        .color(t.text_muted),
                );
        }
    }

    let raw_expr = s.auto_form_spec.text.trim().to_string();
    let human_summary =
        describe_cron_human(&raw_expr).unwrap_or_else(|| "Cron tùy chỉnh".to_string());
    panel.child(
        row()
            .w_full()
            .pt(6.0)
            .gap(6.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
            .child(icons::svg(&icons::CLOCK, 11.5, t.accent))
            .child(
                text(human_summary)
                    .font(TextStyle::new(11.0, 600.0))
                    .color(t.text),
            )
            .child(spacer())
            .child(pill_chip(raw_expr, t.text_secondary, t.chip_muted_bg)),
    )
}

fn build_automation_card(
    a: &AutomationSummary,
    show_bot_badge: bool,
    key_prefix: &str,
    t: ThemeColors,
) -> El {
    let br_tog = a.bot_ref.clone();
    let aid_tog = a.id.clone();
    let next_en = !a.enabled;
    let br_run = a.bot_ref.clone();
    let aid_run = a.id.clone();
    let br_del = a.bot_ref.clone();
    let aid_del = a.id.clone();
    let a_edit = a.clone();
    let edit_focus_key = format!("{key_prefix}-ed-{}-name", a.id);
    let spec_lbl = format_trigger_spec_display(&a.trigger_kind, &a.trigger_spec);
    let spec_chip = if let Some(raw_cron) = raw_cron_expr(&a.trigger_kind, &a.trigger_spec) {
        pill_chip(spec_lbl, t.text_secondary, t.chip_muted_bg).help(format!("Cron: {raw_cron}"))
    } else {
        pill_chip(spec_lbl, t.text_secondary, t.chip_muted_bg)
    };

    col()
        .key(format!("{key_prefix}-card-{}", a.id))
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(9.0)
        .fill(t.surface)
        .border(1.0, t.border_subtle)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icons::svg(
                    &icons::CLOCK,
                    13.0,
                    if a.enabled { t.accent } else { t.text_muted },
                ))
                .child(text(a.name.clone()).font(TextStyle::new(12.5, 600.0)).color(t.text))
                .child(if show_bot_badge {
                    pill_chip(a.bot_ref.clone(), t.accent, t.accent.alpha(0.14))
                } else {
                    el()
                })
                .child(pill_chip(a.trigger_kind.clone(), t.info, t.info_bg))
                .child(spec_chip)
                .child(if a.target_chat_mode == "new" {
                    pill_chip("Chat mới".into(), t.waiting_fg, t.waiting_bg)
                } else {
                    el()
                })
                .child(spacer())
                .child(
                    row()
                        .key(format!("{key_prefix}-run-{}", a.id))
                        .h(22.0)
                        .px(8.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.accent.alpha(0.16))
                        .border(1.0, t.accent.alpha(0.38))
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            if !s.demo_mode {
                                s.send(AppToBridge::BotAutoRunNow {
                                    bot_ref: br_run.clone(),
                                    automation_id: aid_run.clone(),
                                });
                            }
                        })
                        .child(
                            text("Chạy ngay")
                                .font(TextStyle::new(10.5, 600.0))
                                .color(t.accent),
                        ),
                )
                .child(
                    row()
                        .key(format!("{key_prefix}-tog-{}", a.id))
                        .h(22.0)
                        .px(8.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(if a.enabled { t.read_bg } else { t.chip_muted_bg })
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            if s.demo_mode {
                                if let Some(it) = s.bots.automations.iter_mut().find(|x| x.id == aid_tog) {
                                    it.enabled = next_en;
                                }
                            } else {
                                s.send(AppToBridge::BotAutoToggle {
                                    bot_ref: br_tog.clone(),
                                    automation_id: aid_tog.clone(),
                                    enabled: next_en,
                                });
                            }
                        })
                        .child(
                            text(if a.enabled { "Đang bật" } else { "Đang tắt" })
                                .font(TextStyle::new(10.5, 600.0))
                                .color(if a.enabled { t.unread_fg } else { t.text_muted }),
                        ),
                )
                .child(
                    row()
                        .key(format!("{key_prefix}-edit-{}", a.id))
                        .h(22.0)
                        .px(8.0)
                        .gap(4.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.chip_muted_bg)
                        .border(1.0, t.border_subtle)
                        .hover_fill(t.surface_hover)
                        .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                            s.open_edit_automation(&a_edit);
                            tx.focus(edit_focus_key.clone(), false);
                        })
                        .child(icons::svg(&icons::PENCIL, 10.5, t.text_secondary))
                        .child(
                            text("Sửa")
                                .font(TextStyle::new(10.5, 600.0))
                                .color(t.text_secondary),
                        ),
                )
                .child(
                    row()
                        .key(format!("{key_prefix}-del-{}", a.id))
                        .size(22.0, 22.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.chip_muted_bg)
                        .hover_fill(t.danger_bg)
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            if matches!(
                                &s.auto_form_mode,
                                Some(AutoFormMode::Edit { automation_id, .. }) if automation_id == &aid_del
                            ) {
                                s.close_automation_editor();
                            }
                            if s.demo_mode {
                                s.bots.automations.retain(|x| x.id != aid_del);
                            } else {
                                s.send(AppToBridge::BotAutoDelete {
                                    bot_ref: br_del.clone(),
                                    automation_id: aid_del.clone(),
                                });
                            }
                        })
                        .child(icons::svg(&icons::TRASH, 11.0, t.danger)),
                ),
        )
        .child(
            text(a.prompt.clone())
                .font(TextStyle::new(11.5, 400.0))
                .color(t.text_secondary),
        )
        .child(if let Some(sum) = &a.last_summary {
            text(format!(
                "Lần chạy gần nhất [{}]: {}",
                a.last_status.as_deref().unwrap_or("done"),
                sum
            ))
            .font(TextStyle::new(10.5, 400.0))
            .color(t.text_muted)
        } else {
            el()
        })
}

fn build_groups_subview(s: &AppState, t: ThemeColors) -> El {
    let mut left = col()
        .key("ag-grp-left")
        .w(290.0)
        .h_full()
        .min_h(0.0)
        .padding(10.0)
        .gap(8.0)
        .fill(t.group_bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border_subtle)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(
            row()
                .w_full()
                .center_y()
                .child(text("BOT GROUPS").font(TextStyle::new(10.5, 700.0).tracking(0.6)).color(t.text))
                .child(spacer())
                .child(
                    row()
                        .key("ag-grp-new-btn")
                        .h(22.0)
                        .px(8.0)
                        .gap(4.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.accent.alpha(0.18))
                        .border(1.0, t.accent.alpha(0.40))
                        .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                            s.group_create_open = !s.group_create_open;
                            if s.group_create_open {
                                tx.focus("ag-grp-name", false);
                            }
                        })
                        .child(icons::svg(&icons::PLUS, 10.5, t.accent))
                        .child(text("Tạo").font(TextStyle::new(10.5, 600.0)).color(t.accent)),
                ),
        );

    if s.group_create_open {
        let gn_in = text_input(&s.group_create_name, TextStyle::new(11.5, 500.0).lh(17.0))
            .key("ag-grp-name")
            .label("Tên Group")
            .single_line()
            .w_full()
            .color(t.text)
            .placeholder("Tên nhóm (vd: Release Squad)…", t.text_muted)
            .on_edit(|s: &mut AppState| &mut s.group_create_name);
        let gm_in = text_input(&s.group_create_members, TextStyle::new(10.5, 400.0).lh(16.0))
            .key("ag-grp-members")
            .label("Thành viên")
            .single_line()
            .w_full()
            .color(t.text)
            .placeholder("host/slug, host2/slug2 (trống = mặc định)…", t.text_muted)
            .on_edit(|s: &mut AppState| &mut s.group_create_members);
        left = left.child(
            col()
                .w_full()
                .padding(8.0)
                .gap(6.0)
                .radius(7.0)
                .fill(t.surface)
                .border(1.0, t.accent.alpha(0.38))
                .child(row().w_full().px(6.0).py(4.0).radius(5.0).fill(t.bg).border(1.0, t.border).child(gn_in))
                .child(row().w_full().px(6.0).py(4.0).radius(5.0).fill(t.bg).border(1.0, t.border).child(gm_in))
                .child(
                    row()
                        .w_full()
                        .gap(5.0)
                        .child(spacer())
                        .child(
                            row()
                                .key("ag-grp-create-submit")
                                .h(22.0)
                                .px(10.0)
                                .radius(5.0)
                                .center()
                                .cursor(Cursor::Pointer)
                                .fill(t.accent.alpha(0.22))
                                .on_press_tx(|s: &mut AppState, _tx: &mut Tx| {
                                    s.submit_create_group();
                                })
                                .child(text("Lưu").font(TextStyle::new(10.5, 600.0)).color(t.accent)),
                        ),
                ),
        );
    }

    for g in &s.bots.groups {
        let active = s.selected_group_id.as_deref() == Some(g.id.as_str());
        let gid = g.id.clone();
        left = left.child(
            col()
                .key(format!("ag-grp-item-{}", g.id))
                .w_full()
                .padding(9.0)
                .gap(4.0)
                .radius(8.0)
                .cursor(Cursor::Pointer)
                .fill(if active { t.accent.alpha(0.14) } else { t.surface })
                .border(1.0, if active { t.accent.alpha(0.45) } else { t.border_subtle })
                .hover_fill(t.surface_hover)
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    s.selected_group_id = Some(gid.clone());
                })
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .child(text(g.name.clone()).font(TextStyle::new(12.0, 600.0)).color(t.text).grow(1.0).min_w(0.0))
                        .child(pill_chip(format!("{} bot", g.members.len()), t.info, t.info_bg)),
                )
                .child(
                    text(
                        g.members
                            .iter()
                            .map(|m| format!("{}/{}", m.host_name, m.bot_slug))
                            .collect::<Vec<_>>()
                            .join(" · "),
                    )
                    .font(TextStyle::new(10.0, 400.0))
                    .color(t.text_muted)
                    .truncate()
                    .min_w(0.0),
                ),
        );
    }

    let selected = s
        .selected_group_id
        .as_deref()
        .and_then(|gid| s.bots.groups.iter().find(|g| g.id == gid))
        .or_else(|| s.bots.groups.first());

    let right = if let Some(grp) = selected {
        build_group_room_detail(s, grp, t)
    } else {
        col().grow(1.0).h_full().center().child(
            text("Chưa có Bot Group nào. Tạo một Group để gom bot trên nhiều host phối hợp qua @mention.")
                .font(TextStyle::new(12.5, 500.0))
                .color(t.text_muted),
        )
    };

    row()
        .key("ag-grp-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(left)
        .child(right)
}

fn build_group_room_detail(s: &AppState, grp: &BotGroupSummary, t: ThemeColors) -> El {
    let mut mem_chips = row().w_full().flex_wrap().gap(5.0);
    for m in &grp.members {
        mem_chips = mem_chips.child(pill_chip(
            format!("@{} ({})", m.bot_slug, m.host_name),
            if m.is_remote { t.host_remote_fg } else { t.accent },
            if m.is_remote { t.host_remote_bg } else { t.accent.alpha(0.14) },
        ));
    }

    let mut timeline = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(14.0)
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: true });
    if grp.messages.is_empty() {
        timeline = timeline.child(
            text("Nhắc @slug hoặc @host/slug để gọi bot tham gia thảo luận đa host.")
                .font(TextStyle::new(11.5, 400.0))
                .color(t.text_muted),
        );
    } else {
        for m in &grp.messages {
            let is_owner = m.author_kind == "owner";
            timeline = timeline.child(
                col()
                    .key(format!("ag-gmsg-{}", m.id))
                    .w_full()
                    .padding(10.0)
                    .gap(5.0)
                    .radius(8.0)
                    .fill(t.surface)
                    .border(1.0, if is_owner { t.accent.alpha(0.32) } else { t.border_subtle })
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(pill_chip(
                                m.author_ref.clone(),
                                if is_owner { t.accent } else { t.info },
                                if is_owner { t.accent.alpha(0.16) } else { t.info_bg },
                            ))
                            .child(if m.handoff_depth > 0 {
                                pill_chip(format!("hop {}/4", m.handoff_depth), t.text_muted, t.chip_muted_bg)
                            } else {
                                el()
                            })
                            .child(spacer())
                            .child(
                                text(format!("#{}", m.seq))
                                    .font(TextStyle::new(10.0, 500.0).features("'tnum' 1"))
                                    .color(t.text_muted),
                            ),
                    )
                    .child(
                        text(m.text.clone())
                            .font(TextStyle::new(12.0, 400.0).lh(17.0))
                            .color(t.text),
                    ),
            );
        }
    }

    let gid_sub = grp.id.clone();
    let gid_btn = grp.id.clone();
    let msg_in = text_input(&s.group_msg_edit, TextStyle::new(11.5, 400.0).lh(18.0))
        .key(format!("ag-grp-input-{}", grp.id))
        .label("Tin nhắn Bot Group")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(t.text)
        .placeholder("Nhắn tin vào group (@slug, @host/slug, @all)…", t.text_muted)
        .on_edit(|s: &mut AppState| &mut s.group_msg_edit)
        .on_submit(move |s: &mut AppState, _tx: &mut Tx| {
            s.submit_group_message(&gid_sub);
        });

    col()
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .padding(12.0)
                .gap(6.0)
                .fill(t.header_bg)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
                .child(text(grp.name.clone()).font(TextStyle::new(13.5, 700.0)).color(t.text))
                .child(mem_chips),
        )
        .child(timeline)
        .child(
            row()
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .px(10.0)
                        .py(6.0)
                        .radius(6.0)
                        .fill(t.surface)
                        .border(1.0, t.border)
                        .child(msg_in),
                )
                .child(
                    row()
                        .key("ag-grp-send")
                        .h(30.0)
                        .px(12.0)
                        .gap(5.0)
                        .radius(6.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(t.accent.alpha(0.22))
                        .border(1.0, t.accent.alpha(0.45))
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            s.submit_group_message(&gid_btn);
                        })
                        .child(icons::svg(&icons::SEND, 12.0, t.accent))
                        .child(text("Gửi").font(TextStyle::new(11.0, 600.0)).color(t.accent)),
                ),
        )
}

fn build_connectors_subview(s: &AppState, t: ThemeColors) -> El {
    let mut left = col()
        .key("ag-con-left")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .gap(10.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(
            text("EXTERNAL CONNECTORS (OUTBOUND-ONLY · SECRET ĐƯỢC CHE)")
                .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                .color(t.text_muted),
        );
    if s.bots.connectors.is_empty() {
        left = left.child(
            text("Chưa có connector nào. Dùng `tern-bot connector add --bot local/orch --kind telegram|slack|discord|github|webhook`.")
                .font(TextStyle::new(11.5, 400.0))
                .color(t.text_muted),
        );
    } else {
        for c in &s.bots.connectors {
            left = left.child(build_connector_card(c, t));
        }
    }

    let mut right = col()
        .key("ag-con-right")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .padding(16.0)
        .gap(10.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_subtle)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(
            text("ALLOWLIST THÀNH VIÊN EXTERNAL")
                .font(TextStyle::new(10.5, 700.0).tracking(0.6))
                .color(t.text_muted),
        );
    if s.bots.members.is_empty() {
        right = right.child(
            text("Khi có người lạ nhắn qua connector, họ sẽ xuất hiện ở đây ở trạng thái chờ duyệt.")
                .font(TextStyle::new(11.5, 400.0))
                .color(t.text_muted),
        );
    } else {
        for m in &s.bots.members {
            right = right.child(build_member_card(m, t));
        }
    }

    row()
        .key("ag-con-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(left)
        .child(right)
}

fn build_connector_card(c: &ConnectorSummary, t: ThemeColors) -> El {
    let (sfg, sbg) = match c.status.as_str() {
        "connected" => (t.unread_fg, t.read_bg),
        "connecting" => (t.working_fg, t.working_bg),
        "error" => (t.danger, t.danger_bg),
        _ => (t.text_muted, t.chip_muted_bg),
    };
    let br = c.bot_ref.clone();
    let cid = c.id.clone();
    let next_en = !c.enabled;

    col()
        .key(format!("ag-con-{}", c.id))
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.border_subtle)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(icons::svg(&icons::GLOBE, 13.0, t.accent))
                .child(pill_chip(c.kind.to_uppercase(), t.accent, t.accent.alpha(0.16)))
                .child(pill_chip(c.bot_ref.clone(), t.text_secondary, t.chip_muted_bg))
                .child(pill_chip(c.status.clone(), sfg, sbg))
                .child(spacer())
                .child(
                    row()
                        .key(format!("ag-con-tog-{}", c.id))
                        .h(22.0)
                        .px(9.0)
                        .radius(5.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(if c.enabled { t.read_bg } else { t.chip_muted_bg })
                        .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                            if s.demo_mode {
                                if let Some(x) = s.bots.connectors.iter_mut().find(|x| x.id == cid) {
                                    x.enabled = next_en;
                                    x.status = if next_en { "connected".into() } else { "disconnected".into() };
                                }
                            } else {
                                s.send(AppToBridge::BotConnectorToggle {
                                    bot_ref: br.clone(),
                                    connector_id: cid.clone(),
                                    enabled: next_en,
                                });
                            }
                        })
                        .child(
                            text(if c.enabled { "Bật" } else { "Tắt" })
                                .font(TextStyle::new(10.5, 600.0))
                                .color(if c.enabled { t.unread_fg } else { t.text_muted }),
                        ),
                ),
        )
        .child(
            text(c.redacted_config.to_string())
                .font(TextStyle::new(10.5, 400.0))
                .color(t.text_muted),
        )
        .child(if let Some(err) = &c.last_error {
            text(err.clone()).font(TextStyle::new(10.5, 500.0)).color(t.danger)
        } else {
            el()
        })
}

fn build_member_card(m: &BotMemberSummary, t: ThemeColors) -> El {
    let br = m.bot_ref.clone();
    let mid = m.id.clone();
    let next_allowed = !m.allowed;

    row()
        .key(format!("ag-mem-{}", m.id))
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(8.0)
        .center_y()
        .fill(t.surface)
        .border(
            1.0,
            if m.allowed {
                t.border_subtle
            } else {
                t.waiting_fg.alpha(0.45)
            },
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(5.0)
                        .center_y()
                        .child(text(m.display_name.clone()).font(TextStyle::new(12.0, 600.0)).color(t.text))
                        .child(pill_chip(m.source.clone(), t.info, t.info_bg))
                        .child(pill_chip(m.bot_ref.clone(), t.text_secondary, t.chip_muted_bg)),
                )
                .child(
                    text(format!("ID: {}", m.external_user_id))
                        .font(TextStyle::new(10.5, 400.0))
                        .color(t.text_muted),
                ),
        )
        .child(pill_chip(
            if m.allowed { "Đã duyệt".into() } else { "Chờ duyệt".into() },
            if m.allowed { t.unread_fg } else { t.waiting_fg },
            if m.allowed { t.read_bg } else { t.waiting_bg },
        ))
        .child(
            row()
                .key(format!("ag-mem-btn-{}", m.id))
                .h(24.0)
                .px(9.0)
                .radius(5.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if m.allowed { t.danger_bg } else { t.accent.alpha(0.20) })
                .border(
                    1.0,
                    if m.allowed { t.danger.alpha(0.45) } else { t.accent.alpha(0.45) },
                )
                .on_press_tx(move |s: &mut AppState, _tx: &mut Tx| {
                    if s.demo_mode {
                        if let Some(x) = s.bots.members.iter_mut().find(|x| x.id == mid) {
                            x.allowed = next_allowed;
                        }
                    } else {
                        s.send(AppToBridge::BotMemberSetAllowed {
                            bot_ref: br.clone(),
                            member_id: mid.clone(),
                            allowed: next_allowed,
                        });
                    }
                })
                .child(
                    text(if m.allowed { "Chặn" } else { "Cho phép" })
                        .font(TextStyle::new(10.5, 600.0))
                        .color(if m.allowed { t.danger } else { t.accent }),
                ),
        )
}
