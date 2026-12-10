use rune::{Color, El, Icon};

const fn lucide(name: &'static str, inner: &'static str) -> Icon {
    Icon {
        name,
        view: 24.0,
        body: inner,
    }
}

pub fn svg(ic: &'static Icon, size: f32, color: Color) -> El {
    rune::icon(ic, size).color(color)
}

pub static KANBAN: Icon = lucide(
    "sb-kanban",
    r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M9 4v16M15 4v11" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static SEARCH: Icon = lucide(
    "sb-search",
    r#"<circle cx="11" cy="11" r="6.5" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="m20 20-4.2-4.2" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);

pub static LAYOUT_GRID: Icon = lucide(
    "sb-layout-grid",
    r#"<rect x="3.5" y="3.5" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.9"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.9"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.9"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.9"/>"#,
);

pub static DOCK_INSIDE: Icon = lucide(
    "sb-dock-inside",
    r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M9 4v16" fill="none" stroke="currentColor" stroke-width="1.9"/><rect x="4" y="5" width="4.5" height="14" rx="1" fill="currentColor" fill-opacity="0.28"/>"#,
);

pub static DOCK_BESIDE: Icon = lucide(
    "sb-dock-beside",
    r#"<rect x="3" y="4" width="5.5" height="16" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.9"/><rect x="11.5" y="4" width="9.5" height="16" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.9"/>"#,
);

pub static DOCK_FLOAT: Icon = lucide(
    "sb-dock-float",
    r#"<rect x="3" y="7" width="13" height="13" rx="2" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M9 7V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);

pub static PANEL_LEFT: Icon = lucide(
    "sb-panel-left",
    r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M8.5 4v16M17.5 12H12M14.5 9.5 12 12l2.5 2.5" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static PANEL_RIGHT: Icon = lucide(
    "sb-panel-right",
    r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M15.5 4v16M6.5 12H12M9.5 9.5 12 12l-2.5 2.5" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static CHEVRONS_COLLAPSE: Icon = lucide(
    "sb-chevrons-collapse",
    r#"<path d="m7 19.5 5-4.5 5 4.5M7 4.5 12 9l5-4.5" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static CHEVRONS_EXPAND: Icon = lucide(
    "sb-chevrons-expand",
    r#"<path d="m7 15 5 4.5 5-4.5M7 9l5-4.5L17 9" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static REFRESH: Icon = lucide(
    "sb-refresh",
    r#"<path d="M20 12a8 8 0 1 1-2.34-5.66M20 4.5V9.5h-5" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static CLOSE: Icon = lucide(
    "sb-close",
    r#"<path d="M17.5 6.5 6.5 17.5M6.5 6.5l11 11" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round"/>"#,
);

pub static GRIP: Icon = lucide(
    "sb-grip",
    r#"<circle cx="9" cy="6.5" r="1.4" fill="currentColor"/><circle cx="15" cy="6.5" r="1.4" fill="currentColor"/><circle cx="9" cy="12" r="1.4" fill="currentColor"/><circle cx="15" cy="12" r="1.4" fill="currentColor"/><circle cx="9" cy="17.5" r="1.4" fill="currentColor"/><circle cx="15" cy="17.5" r="1.4" fill="currentColor"/>"#,
);

pub static CHEVRON_RIGHT: Icon = lucide(
    "sb-chevron-right",
    r#"<path d="m9.5 6.5 5.5 5.5-5.5 5.5" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static CHEVRON_DOWN: Icon = lucide(
    "sb-chevron-down",
    r#"<path d="m6.5 9.5 5.5 5.5 5.5-5.5" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static PLUS: Icon = lucide(
    "sb-plus",
    r#"<path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round"/>"#,
);

pub static FLAG: Icon = lucide(
    "sb-flag",
    r#"<path d="M5 21V4h12l-1.8 4.5L17 13H5" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static FLAG_FILLED: Icon = lucide(
    "sb-flag-filled",
    r#"<path d="M5 13V4h12l-1.8 4.5L17 13H5Z" fill="currentColor" fill-opacity="0.32"/><path d="M5 21V4h12l-1.8 4.5L17 13H5" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static MOVE_HORIZ: Icon = lucide(
    "sb-move-horiz",
    r#"<path d="m17 7 4 4-4 4M7 17l-4-4 4-4M21 11H8M3 13h13" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static COLUMNS: Icon = lucide(
    "sb-columns",
    r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M12 4v16" fill="none" stroke="currentColor" stroke-width="1.9"/>"#,
);

pub static SLIDERS: Icon = lucide(
    "sb-sliders",
    r#"<path d="M4 6.5h16M7 12h10M10 17.5h4" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);

pub static CHECK: Icon = lucide(
    "sb-check",
    r#"<path d="M5 12.5 9.5 17 19 7" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static ALERT_DOT: Icon = lucide(
    "sb-alert-dot",
    r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M12 7.5v5.5M12 16.2v.4" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>"#,
);

pub static SPARKLE: Icon = lucide(
    "sb-sparkle",
    r#"<path d="M12 3.5 14.3 9.7 20.5 12 14.3 14.3 12 20.5 9.7 14.3 3.5 12 9.7 9.7Z" fill="currentColor" fill-opacity="0.22" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/>"#,
);

pub static TERMINAL: Icon = lucide(
    "sb-terminal",
    r#"<path d="m6 8 5 4-5 4M12.5 16H18" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static AGENT_OMP: Icon = lucide(
    "sb-agent-omp",
    r#"<circle cx="12" cy="12" r="7.5" fill="none" stroke="currentColor" stroke-width="1.9"/><circle cx="12" cy="12" r="2.6" fill="currentColor"/>"#,
);

pub static AGENT_CLAUDE: Icon = lucide(
    "sb-agent-claude",
    r#"<path d="M12 3v18M4.2 7.5l15.6 9M19.8 7.5 4.2 16.5" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>"#,
);

pub static AGENT_CODEX: Icon = lucide(
    "sb-agent-codex",
    r#"<circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" stroke-width="1.9"/><circle cx="12" cy="12" r="3.2" fill="none" stroke="currentColor" stroke-width="1.9"/>"#,
);

pub static AGENT_GEMINI: Icon = lucide(
    "sb-agent-gemini",
    r#"<path d="M12 3c.7 4.3 4.7 8.3 9 9-4.3.7-8.3 4.7-9 9-.7-4.3-4.7-8.3-9-9 4.3-.7 8.3-4.7 9-9Z" fill="currentColor" fill-opacity="0.24" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"/>"#,
);

pub static AGENT_OPENCODE: Icon = lucide(
    "sb-agent-opencode",
    r#"<path d="m8 8-4 4 4 4M16 8l4 4-4 4M13.5 6l-3 12" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static AGENT_AGY: Icon = lucide(
    "sb-agent-agy",
    r#"<path d="M5.5 18.5 11.1 5.2a1 1 0 0 1 1.8 0l5.6 13.3" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/><path d="M7.5 14.5c2.2-1.8 6.8-1.8 9 0" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);

pub static GIT_BRANCH: Icon = lucide(
    "sb-git-branch",
    r#"<circle cx="6.5" cy="6" r="2.5" fill="none" stroke="currentColor" stroke-width="1.9"/><circle cx="17.5" cy="8" r="2.5" fill="none" stroke="currentColor" stroke-width="1.9"/><circle cx="6.5" cy="18" r="2.5" fill="none" stroke="currentColor" stroke-width="1.9"/><path d="M6.5 8.5v7M17.5 10.5c0 3.8-5.5 3.3-11 5" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);

pub static FILE_CODE: Icon = lucide(
    "sb-file-code",
    r#"<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8Z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M14 3v5h5M10 12.5l-2 2 2 2M14 12.5l2 2-2 2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

pub static GLOBE: Icon = lucide(
    "sb-globe",
    r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M3.5 12h17M12 3.5a11.5 11.5 0 0 1 0 17M12 3.5a11.5 11.5 0 0 0 0 17" fill="none" stroke="currentColor" stroke-width="1.6"/>"#,
);

pub static DATABASE: Icon = lucide(
    "sb-database",
    r#"<ellipse cx="12" cy="6.5" rx="7.5" ry="3" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M4.5 6.5v11c0 1.66 3.36 3 7.5 3s7.5-1.34 7.5-3v-11M4.5 12c0 1.66 3.36 3 7.5 3s7.5-1.34 7.5-3" fill="none" stroke="currentColor" stroke-width="1.8"/>"#,
);

pub static CPU: Icon = lucide(
    "sb-cpu",
    r#"<rect x="6" y="6" width="12" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M9.5 2.5V6M14.5 2.5V6M9.5 18v3.5M14.5 18v3.5M2.5 9.5H6M2.5 14.5H6M18 9.5h3.5M18 14.5h3.5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);

pub static MONITOR: Icon = lucide(
    "sb-monitor",
    r#"<rect x="3" y="4" width="18" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M8 20h8M12 16v4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);

pub static NOTEBOOK: Icon = lucide(
    "sb-notebook",
    r#"<path d="M6 4h11a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1Z" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M9 4v16M12.5 9h3M12.5 13h3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
);
