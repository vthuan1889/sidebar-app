# Tern Sidebar — native Kanban sidebar

A standalone native [Rune](https://github.com/anomalyco/rune) window that docks a Kanban board to the
side of [Tern](https://github.com/anomalyco/tern). No panes, no tabs in your sessions — just a sidebar
that lives next to the main window.

![Sidebar preview](preview-sidebar.png)

## Features

- **Native docked window** — borderless Win32 window that follows the Tern window position, size and DPI.
- **Kanban groups** — group sessions into columns, drag & drop to reorder or move between groups.
- **Attention overview** — a second view that collects everything that needs attention across sessions.
- **Persistent state** — sidebar layout, width, side and per-session order are stored in `sidebar_state.json`.
- **Live bridge** — talks to the Tern plugin over a JSON line protocol on stdin/stdout.
- **Zero panes** — sessions are never modified by the sidebar; it is a pure view/controller.

![Overview preview](preview-overview.png)

## Requirements

- Windows 10/11 (docking is implemented against Win32)
- Rust 1.85+ (edition 2024)
- Tern with the matching plugin from `plugin/`

## Build

```powershell
cargo build --release --workspace
```

This builds `target/release/tern-sidebar.exe` and `target/release/tern-agy-hook.exe`.

### Antigravity CLI (`agy`) hook setup

To map `agy` tabs 1:1 with conversation titles and real-time running/waiting/idle states:

```powershell
.\target\release\tern-agy-hook.exe --install-hooks
```

This safely adds the `"tern-sidebar-agy"` block to `~/.gemini/config/hooks.json` (preserving existing hooks) while `plugin/window.luau` also provides a zero-config SQLite + screen-read fallback.

## Run

```powershell
tern-sidebar.exe --window-key <key> --data-dir <dir> --parent-pid <pid>
```

| Flag | Description |
| --- | --- |
| `--window-key <key>` | Window identifier used by the Tern bridge. |
| `--data-dir <dir>` | Directory for `sidebar_state.json`. |
| `--parent-pid <pid>` | Tern process to dock to; the sidebar exits when it disappears. |
| `--demo` | Standalone demo window with sample data. |
| `--overview-demo` | Opens the overview view with sample data. |

Additional Rune arguments (`--snap`, `--tree`, `--dump`, …) are passed through unchanged.

## Project layout

| Path | Description |
| --- | --- |
| `src/main.rs` | CLI parsing, window setup, event loop and bridge plumbing. |
| `src/state.rs` | Application state, persistence and session grouping. |
| `src/ui.rs` | Main Kanban sidebar view. |
| `src/overview.rs` | Attention overview view. |
| `src/win32_dock.rs` | Win32 docking, DPI awareness and parent-window watchdog. |
| `src/protocol.rs` | JSON messages exchanged with the Tern plugin. |
| `src/theme.rs` / `src/icons.rs` | Theme tokens and vector icons. |
| `plugin/` | Tern plugin (`plugin.toml`, `window.luau`) that spawns and drives the sidebar. |
| `crates/tern-bot`, `crates/tern-bot-proto` | TTbot: the `tern-bot` engine, daemon and CLI, ported from Orca's bots. Upstream sync state and decisions live in [`crates/tern-bot/ORCA_SYNC.md`](crates/tern-bot/ORCA_SYNC.md). |
| `scripts/orca-sync.sh` | Lists Orca bot commits newer than the TTbot sync baseline, grouped by area. |

## License

No license has been chosen yet. All rights reserved by the author.
