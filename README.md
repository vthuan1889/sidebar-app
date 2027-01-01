# Tern Sidebar & Command Center (Native Plugin)

A pure native app-wide Kanban sidebar and Command Center plugin built directly on [Tern](https://github.com/stencil-hq/tern) 1.0+ UI mounts (`sidebar.panel` + `overlay.modal`). No standalone Rune window, no Win32 docking shim, and zero fake panes inside your sessions.

## Features

- **App-wide native sidebar (`sidebar.panel`)** — docked Left or Right directly inside Tern's native shell, with drag-resize, instant fold, and theme-token styling that follows every Tern theme automatically.
- **Sessions Kanban** — group live sessions across stages, reorder/move via native drag & drop, search (`Ctrl+F`), filter, mark/pin, unread indicators, and inline quick-reply for waiting agents (plan/permission prompts).
- **Native Bots tree** — manage local & remote SSH hosts (online/offline status, enable toggle, one-click update), inline Create Bot drawer, and collapsible bot cards with live Chats & Workers.
- **Command Center modal (`overlay.modal`, `Ctrl+Alt+O`)** — four unified tabs:
  - **Kanban** — full-window board paired with a collapsible attention drawer.
  - **Cần chú ý** — unified triage across live Bot Harness waits, Bot Work Items (`needs_you`), Sessions waiting panes, and unread/marked tabs.
  - **Bots** — master-detail host/bot manager with Work Items, Workers & DAG Runs, Automations, `SOUL.md` & `MEMORY.md` editor, and Settings.
  - **Tự động & Nhóm** — global automation defaults, visual 6-mode Cron Builder & prompt overrides, cross-host Bot Groups with `@slug` mention chat, and Connectors & Members allowlist.
- **Detached Kanban OS window (`[ui.popout]`, `Ctrl+Alt+P`)** — opens the Command Center / Kanban in a separate native Tern OS window you can drag onto a second monitor (via `Ctrl+Alt+P`, the expand icon in the Command Center header, or Sidebar `…` → `Mở Kanban ở cửa sổ riêng`). Clicking a session/tab in the detached window switches the main Tern window directly while keeping the Kanban window open; click **`Gắn lại`** (`dock-left` icon) in the top-right header to close the detached window and dock back into the inline modal. Native OS Minimize/Maximize/Close controls stay visible above the header.
- **Live Antigravity CLI (`agy`) integration** — maps `agy` tabs 1:1 with conversation titles, real-time states, and resume support across Tern restarts via `tern-agy-hook` and `tern-agy-shim`.
- **Zero fake panes** — sessions are never polluted with sidebar/canvas placeholder panes.
- **Persistent state** — sidebar width, side, stage folds, order, and filters are stored in `kv.json` under key `sidebar_state`; the legacy `sidebar_state.json` is kept only as a migration source / rollback copy.

## Requirements

- Windows 10/11 (plugin UI itself is pure Luau/CSS inside Tern)
- Rust 1.85+ (edition 2024) for building `tern-bot`, `tern-agy-hook`, and `tern-agy-shim`
- Tern 1.0+ with `plugin/` installed/linked in Tern's plugins directory

## Build

```powershell
cargo test --workspace
cargo build --release --workspace
```

This builds:

- `target/release/tern-bot.exe` — TTbot engine, daemon, CLI, and `bridge-stdio` server used by `plugin/lib/bot_bridge.luau`
- `target/release/tern-agy-hook.exe` — Antigravity CLI lifecycle hook binary
- `target/release/tern-agy-shim.exe` — `agy` wrapper shim for session restore & tracking

Reload the plugin inside Tern after rebuilding:

```powershell
tern plugin reload sidebar-app
tern plugin list --json
```

### Remote Host Auto-Update (`tern-bot` + `sidebar-app` plugin)

Enabled remote SSH/Relay hosts stay in sync with both your `tern-bot` binary (`BUILD_ID`) and your `sidebar-app` plugin (`plugin_stamp` = `<version>+<12hex>` computed from `plugin/` source files):

- **Plugin-only changes** (editing `plugin/` or bumping `plugin/plugin.toml`) push a lightweight `.tar.gz` and run `tern plugin install <stage> --force` directly on each remote host — **zero Rust recompile**.
- **Rust changes** build `tern-bot` once per `(BUILD_ID, os, arch)` via singleflight locking (`tar -m -xzf` + scoped `cargo clean -p tern-bot-proto -p tern-bot`), cache in `~/.tern-bots/dist/`, and fan out to all matching hosts.
- **Trigger manually or automatically**: use the update button in the Sidebar/Overview `Bots` view, or run:

```powershell
.\target\release\tern-bot.exe host ls --json
.\target\release\tern-bot.exe host update --all --json
.\target\release\tern-bot.exe plugin-stamp
```

Pushing a `v*` tag triggers [release-tern-bot.yml](.github/workflows/release-tern-bot.yml), which builds multi-platform `tern-bot` binaries plus `sidebar-app-plugin.tar.gz`, `plugin_stamp.txt`, and `SHA256SUMS.txt`.

### Antigravity CLI (`agy`) hook setup

To map `agy` tabs 1:1 with conversation titles, real-time running/waiting/idle states, and exact conversation resume across Tern restarts/crashes:

```powershell
.\target\release\tern-agy-hook.exe --install-hooks
```

This safely adds the `"tern-sidebar-agy"` block to `~/.gemini/config/hooks.json` (preserving existing hooks) and syncs `target/release/tern-agy-shim.exe` to `<plugin-data>/agy-shim/<tag>/agy.exe` (also auto-synced by `plugin/host.luau`).

## Verify Live in Tern

```powershell
tern plugin list --json
tern ctl tree "#sidebar"
tern ls --json
```

## Project layout

| Path | Description |
| --- | --- |
| `plugin/plugin.toml` | Plugin manifest declaring `styles`, `[ui.sidebar]`, `[ui.overview]`, `[ui.popout]`, and `bot-cli` lenses. |
| `plugin/host.luau` | Host background entry (`agy` shim sync & shared runtime). |
| `plugin/window.luau` | Window-owned controller: snapshot loop, `bot_bridge` routing, pop-out window lifecycle/sync, and all `bot_*` / Kanban actions. |
| `plugin/lib/` | State projection (`state.luau`), snapshot/actions (`snapshot.luau`, `actions.luau`), `agy.luau`, `bot_bridge.luau`, cross-window sync (`popout.luau`), and dynamic shell layout (`shell_css.luau`). |
| `plugin/ui/sidebar.luau` | Sidebar entry with `sb_toolbar.luau`, `sb_attention.luau`, `sb_kanban.luau`, `sb_bots.luau`, and `ui_shared.luau`. |
| `plugin/ui/overview.luau` | Command Center & detached pop-out entry with `ov_kanban.luau`, `ov_attention.luau`, `ov_bots.luau`, `ov_automations.luau`, `ov_auto_ui.luau`, and `ov_cron.luau`. |
| `plugin/styles/shell_layout.css` | Global mount sizing rules for `#sidebar`, `overlay.modal`, and `:has()` full-bleed detached pop-out framing below `.csd-ctl`. |
| `plugin/ui/sidebar.css`, `plugin/ui/overview.css` | `@scope`-wrapped, theme-token-driven stylesheets. |
| `agy-hook/` | `tern-agy-hook` and `tern-agy-shim` Rust crate. |
| `crates/tern-bot`, `crates/tern-bot-proto` | TTbot engine, daemon, CLI, and shared wire protocol. Upstream sync state lives in [`crates/tern-bot/ORCA_SYNC.md`](crates/tern-bot/ORCA_SYNC.md). |
| `scripts/orca-sync.sh` | Lists Orca bot commits newer than the TTbot sync baseline, grouped by area. |
| `scripts/sync-skills.sh` | Syncs Skill Manager bot skills to local omp/agy skill directories and enabled remote hosts over SSH. |

## License

No license has been chosen yet. All rights reserved by the author.
