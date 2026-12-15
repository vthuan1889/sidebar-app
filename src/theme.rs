use rune::Color;

use crate::protocol::{GroupId, ItemStatus};

#[derive(Clone, Copy, Debug)]
pub struct ThemeColors {
    pub dark: bool,
    pub bg: Color,
    pub header_bg: Color,
    pub surface: Color,
    pub surface_hover: Color,
    pub surface_active: Color,
    pub group_bg: Color,
    pub border: Color,
    pub border_subtle: Color,
    pub rim_top: Color,
    pub rim_bottom: Color,
    pub tree_line: Color,
    pub shadow_card: Color,
    pub chip_muted_bg: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub danger: Color,
    pub danger_bg: Color,
    pub info: Color,
    pub info_bg: Color,
    pub host_local_bg: Color,
    pub host_local_fg: Color,
    pub host_remote_bg: Color,
    pub host_remote_fg: Color,
    pub working_fg: Color,
    pub working_bg: Color,
    pub waiting_fg: Color,
    pub waiting_bg: Color,
    pub unread_fg: Color,
    pub unread_bg: Color,
    pub read_fg: Color,
    pub read_bg: Color,
    pub mark_fg: Color,
    pub mark_bg: Color,
    pub empty_sess_bg: Color,
    pub empty_sess_hover: Color,
    pub empty_sess_border: Color,
    pub empty_sess_bar: Color,
    pub empty_sess_text: Color,
    pub cmd_tab_bg: Color,
    pub cmd_tab_border: Color,
    pub agent_tab_bg: Color,
    pub agent_tab_border: Color,
}

fn c(hex: &str) -> Color {
    rune::color::hex(hex).unwrap_or(Color::WHITE)
}

impl ThemeColors {
    pub fn resolve(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                bg: c("#16171d"),
                header_bg: c("#1b1c24"),
                surface: c("#22242e"),
                surface_hover: c("#2a2d3a"),
                surface_active: c("#282a36"),
                group_bg: c("#1c1d25"),
                border: Color::WHITE.alpha(0.09),
                border_subtle: Color::WHITE.alpha(0.055),
                rim_top: Color::WHITE.alpha(0.11),
                rim_bottom: Color::WHITE.alpha(0.03),
                tree_line: Color::WHITE.alpha(0.09),
                shadow_card: Color::BLACK.alpha(0.26),
                chip_muted_bg: Color::WHITE.alpha(0.06),
                text: c("#e2e4ea"),
                text_secondary: c("#b0b4be"),
                text_muted: c("#7b8190"),
                accent: c("#58a6ff"),
                danger: c("#f85149"),
                danger_bg: c("#f85149").alpha(0.16),
                info: c("#4cc9e8"),
                info_bg: c("#4cc9e8").alpha(0.15),
                host_local_bg: Color::WHITE.alpha(0.06),
                host_local_fg: c("#a8aebc"),
                host_remote_bg: c("#4cc9e8").alpha(0.15),
                host_remote_fg: c("#66d7f2"),
                working_fg: c("#f6b93b"),
                working_bg: c("#f6b93b").alpha(0.15),
                waiting_fg: c("#ff6b6b"),
                waiting_bg: c("#ff6b6b").alpha(0.18),
                unread_fg: c("#7dd387"),
                unread_bg: c("#7dd387").alpha(0.16),
                read_fg: c("#7dd387").alpha(0.75),
                read_bg: c("#7dd387").alpha(0.09),
                mark_fg: c("#ff6b6b"),
                mark_bg: c("#ff6b6b").alpha(0.17),
                empty_sess_bg: c("#181a22"),
                empty_sess_hover: c("#20232e"),
                empty_sess_border: Color::WHITE.alpha(0.11),
                empty_sess_bar: c("#646b7d").alpha(0.55),
                empty_sess_text: c("#8e95a6"),
                cmd_tab_bg: c("#171820"),
                cmd_tab_border: Color::WHITE.alpha(0.075),
                agent_tab_bg: Color::WHITE.alpha(0.03),
                agent_tab_border: Color::WHITE.alpha(0.115),
            }
        } else {
            Self {
                dark: false,
                bg: c("#f4f5f8"),
                header_bg: c("#eff1f5"),
                surface: c("#ffffff"),
                surface_hover: c("#eaedf2"),
                surface_active: c("#e4e8f0"),
                group_bg: c("#eceef3"),
                border: c("#d4d8e0"),
                border_subtle: c("#e2e5ec"),
                rim_top: Color::BLACK.alpha(0.08),
                rim_bottom: Color::BLACK.alpha(0.04),
                tree_line: Color::BLACK.alpha(0.10),
                shadow_card: Color::BLACK.alpha(0.08),
                chip_muted_bg: Color::BLACK.alpha(0.05),
                text: c("#16181d"),
                text_secondary: c("#4d5565"),
                text_muted: c("#7d8596"),
                accent: c("#0969da"),
                danger: c("#cf222e"),
                danger_bg: c("#cf222e").alpha(0.14),
                info: c("#0598bc"),
                info_bg: c("#0598bc").alpha(0.14),
                host_local_bg: Color::BLACK.alpha(0.05),
                host_local_fg: c("#3a4252"),
                host_remote_bg: c("#0598bc").alpha(0.14),
                host_remote_fg: c("#047a98"),
                working_fg: c("#b87500"),
                working_bg: c("#febc38").alpha(0.20),
                waiting_fg: c("#cf222e"),
                waiting_bg: c("#ff6b6b").alpha(0.16),
                unread_fg: c("#1a7f37"),
                unread_bg: c("#89d281").alpha(0.20),
                read_fg: c("#1a7f37").alpha(0.72),
                read_bg: c("#89d281").alpha(0.10),
                mark_fg: c("#cf222e"),
                mark_bg: c("#ff6b6b").alpha(0.16),
                empty_sess_bg: c("#e6e9f0").alpha(0.75),
                empty_sess_hover: c("#dfe3ec"),
                empty_sess_border: c("#c5cbd8"),
                empty_sess_bar: c("#949cad").alpha(0.65),
                empty_sess_text: c("#636b7d"),
                cmd_tab_bg: Color::BLACK.alpha(0.035),
                cmd_tab_border: c("#d8dce5"),
                agent_tab_bg: Color::WHITE.alpha(0.68),
                agent_tab_border: c("#c8cedb"),
            }
        }
    }

    pub fn stage_color(&self, group: GroupId) -> Color {
        if self.dark {
            match group {
                GroupId::Todo => c("#4cc9e8"),
                GroupId::Doing => c("#f6b93b"),
                GroupId::Review => c("#a371f7"),
                GroupId::Paused => c("#8b949e"),
                GroupId::Stuck => c("#ff6b6b"),
                GroupId::Done => c("#7dd387"),
            }
        } else {
            match group {
                GroupId::Todo => c("#0598bc"),
                GroupId::Doing => c("#bf7600"),
                GroupId::Review => c("#8250df"),
                GroupId::Paused => c("#57606a"),
                GroupId::Stuck => c("#cf222e"),
                GroupId::Done => c("#1a7f37"),
            }
        }
    }

    pub fn status_colors(&self, status: ItemStatus) -> Option<(Color, Color)> {
        match status {
            ItemStatus::Working => Some((self.working_fg, self.working_bg)),
            ItemStatus::Waiting => Some((self.waiting_fg, self.waiting_bg)),
            ItemStatus::Unread => Some((self.unread_fg, self.unread_bg)),
            ItemStatus::Read => Some((self.read_fg, self.read_bg)),
            ItemStatus::None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_tab_tokens_distinct_from_cmd_tab_in_both_themes() {
        for dark in [true, false] {
            let t = ThemeColors::resolve(dark);
            assert_ne!(t.agent_tab_bg, Color::TRANSPARENT);
            assert_ne!(t.agent_tab_border, Color::TRANSPARENT);
            assert_ne!(t.agent_tab_bg, t.cmd_tab_bg);
            assert_ne!(t.agent_tab_border, t.cmd_tab_border);
        }
    }
}
