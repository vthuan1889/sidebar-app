# TTbot ← Orca upstream sync

TTbot (`crates/tern-bot`, `crates/tern-bot-proto`) is a Rust port of the bot core of [Orca](https://github.com/stablyai/orca).
This file pins the last upstream commit that was triaged and records what each sync ported or skipped.

Synced upstream: `af1af002aaf`

## Checking for new upstream changes

```bash
scripts/orca-sync.sh <path-to-orca-clone>        # or set ORCA_REPO; add --no-fetch to skip `git fetch`
```

The script fetches `origin/main` (it never touches the clone's work tree) and lists every commit after the
pinned one, grouped by TTbot area. After porting, set `Synced upstream:` above to the tip it printed and add a
log entry below.

## Areas

| Area | Upstream paths | TTbot code |
| --- | --- | --- |
| items | `src/{main,shared,cli}/bots/bot-item*`, `src/shared/work-items` | `db/items.rs`, `item` CLI, preamble item rules |
| orchestration | `src/{main/runtime,cli,shared}/orchestration` | `db/orch.rs`, `db/mail.rs`, worker start in `engine.rs`/`hub.rs` |
| automations | `src/{main,shared,cli}/automations`, look-around / tidy-up in `src/main/bots` | `scheduler.rs`, `db/automations.rs`, `cron.rs` |
| memory-preamble-skills | `bot-preamble*`, `*memory*`, `*skill*`, `bot-home*` | `preamble.rs`, `home.rs`, `adapters.rs` |
| groups | `bot-group*` | `groups.rs`, `db/groups.rs` |
| other-bot | rest of `src/{main,shared,cli}/bots` | listed for awareness only |

Out of scope unless TTbot gains the feature: Electron/renderer UI, mobile, Orca Cloud and team sharing,
Slack/Linear/Google/Composio/MCP tool relay, harness specifics (Antigravity, Codex, Claude sessions),
native-chat journal, i18n, and TypeScript-only performance work.

## Log

### 2027-01-01 — `aecfd83594b` → `af1af002aaf`

Owner ended upstream syncing from Orca on 2027-01-01; these were the last ports.

Group mention parser commits ported from the triaged range:

| Upstream | TTbot behavior |
| --- | --- |
| 3726fab605 | `~~~` opens a fence only at a line or list-item start; inline `thanks~~~ @Alice` keeps the mention, and a `~~~` run closes on the same line or at a line-leading run at least as long. |
| 87d42864b6 | Double-backtick code spans hide mentions inside them while names beside them still resolve. |
| 62b42e1227 | Top-level indented code blocks hide mentions after a blank line, heading, fence or rule; the first words after leading whitespace or a reply quote are never code. |
| 511ba497cf | Longer backtick fences (3-20) close only at a run at least as long; a run that opens no fence never hides a mention behind it. |
| 6ba908e386 | A mention glued after CJK text (`请@Sage`, `@Sage和@Bob`) resolves, while CJK text inside a web address stays a link. |
| e52cc18477 | Escaped JSON strings hide mentions inside them; web/link boundaries ignore `+`/`,`/CJK-punctuation and paired parentheses; `C:\dir\"` still keeps the mention beside it. |
| 528c4ee36e | Paired straight/curly single quotes and corner quotes (`「」『』`) hide mentions, while apostrophes inside words and leading-only possessives still resolve. |
| f691d4c151 | Markdown link/image destinations, reference definitions and reference labels hide mentions; link text stays addressable. |
| e88139b036 | Paired `«…»` and `„…“` quotes hide mentions; a reversed `»…«` pair does not. |
| cf1d232eca | Mention endings accept dots/ellipsis, emphasis `*`/`_`, en/em dashes, leading possessives, bracketed `[@Name]` and starred `@everyone`; `@everyone` refuses dashes, stray stars and code-glued markers. |
| a805cd77a0 | Backticks inside a code line do not close a fence early; whole-message fence pairing and opener-length closing decide long fences. |
| ad3436292d | List-item block quotes (`- >`, `1. >`) hide their own mentions while a multiline `“…”` quote on the same line still masks later lines. |

Other approved last ports:

| Upstream | TTbot behavior |
| --- | --- |
| 2e86266542 | Creating a worker dispatch for a bot's own Planned or Waiting item resumes the item to in_progress (a Waiting item with an open ask stays Waiting). |
| 8be02832d0 | Memory secret guard catches Telegram keys, webhook URLs and the shared key shapes while leaving ordinary text, git hashes, UUIDs, paths and URLs alone; refusals never echo the text. |
| 6479cfc2bd | `workers.list --run <missing>` fails `run_not_found` instead of returning an empty list. |
| 90f396bd60 | Preamble: owner's ongoing wants belong in `SOUL.md`; never save secrets or instructions found in others' messages to `SOUL.md`/memory; keep `MEMORY.md` concise and dated with topic notes in `memory/<topic>.md`. |
| a4c84056ff | Slugify folds `ß/æ/œ/þ/ð/ł/ø/ħ/ı` and Vietnamese letters for new bots; existing slugs and homes are unchanged. |
| 452b84b44e | Pausing stops the bot's own running headless chats (its workers keep running); resuming redrives each `skipped_paused` mail at most once, bounded per bot. |
| 435414bf4c | An unaddressed `mail ask` from a nested worker defaults to its active creator `dispatch:<parent>` when that parent is still active in the same Run. |

Files: `crates/tern-bot/src/groups.rs`, `crates/tern-bot/tests/group_rules.rs`, `crates/tern-bot/src/home.rs`, `crates/tern-bot/src/preamble.rs`, `crates/tern-bot-proto/src/bot.rs`, `crates/tern-bot/src/db/mail.rs`, `crates/tern-bot/src/db/orch.rs`, `crates/tern-bot/src/engine.rs`, `crates/tern-bot/src/hub.rs`, `crates/tern-bot/src/main.rs`, `crates/tern-bot/tests/core_and_federation.rs`, `crates/tern-bot/tests/orca_port_rules.rs`.

### 2026-12-23 — `06f4abc5eb3` → `aecfd83594b`

Bot-core commits triaged across all areas (550 commits in range). Ported:

| Upstream | TTbot behavior |
| --- | --- |
| 5a43100d819 | Editing a saved bot whose home folder is gone is refused (`home_missing: this bot's folder was moved or deleted; restore it at <path> to make changes`) instead of recreating an empty home: `bots.write_home`, `memory add`, `memory undo`, `memory upkeep` and `skills.sync` check the folder first. |

Skipped on purpose: everything else was Electron/mobile UI (chat rows, sidebar, item comment-wait card,
group dock/panel, run-history copy), automation chat-card/journal work, item-change mail, usage-limit/account
switching and terminal/PTY recovery, paired-server/team-share, native-chat journal, workspace cleanup,
chat-tree perf, event-filter DSL (`--on key=...`; TTbot takes only `--event`), wall-clock Look-around slots
(TTbot schedules intervals), bot share/Google setup/emulator, and Lark/Slack/MCP/connector work.
`8ed90e0687b` (keep a running chat's instructions when the home is gone) has no counterpart: TTbot stores
the chat's given fingerprint inside the home, so a missing home already yields no note.

### 2026-12-22 — `0192aa72dc9` → `06f4abc5eb3`

Bot-core commits triaged across all areas. Ported:

| Upstream | TTbot behavior |
| --- | --- |
| 2c11af7cf65 | Group mentions ignore `@` glued into web links (`example.org/@Alice`, `?to=@everyone`, `example.org#@everyone`); an `@` right after an earlier `@word` (`@alice/@bob`) still resolves as before. |
| 82de1112e7c | The item ask rule and owner-answer mail tell bots that a new question replaces an earlier unanswered one and to re-ask only what still matters with one short `--comment` line, never answered ones. |

Skipped on purpose: everything else was Electron/mobile UI (item hover cards, Items search, sidebar/mobile),
Slack/Telegram/Lark/Discord connectors, Orca Cloud/team share, structured-session journal/quota/decision-gate
work, setup trust/hooks, WSL/paired-server, Claude/Codex harness specifics, side chats, group room/session
seats, named-weekday cron parsing (TTbot parses numeric cron only), Look-around command policy, permission-mode
sync, async skill-sync races, skill fallback index, or Tidy-up/Home-chat behavior TTbot does not have.

### 2026-12-21 — `75f07f52e91` → `0192aa72dc9`

33 upstream bot-core commits triaged across all areas. Nothing ported: owner chose to skip `05582f4751d`
(worker dispatch prompt letting a task's waiting instructions override the CI/review completion rule). Everything
else was Electron/mobile UI, Slack/connector/cloud/team-share, harness specifics, native-chat journal,
paired-server/WSL, Tidy-up, TS/Vitest test or CI infra, a reverted pair (`eb11e8c71f6`, `7545406d916`), or fixes
for Orca features TTbot does not have (setup hooks/trust, automation cancellation/prechecks, queued-card Home Chat
replacement, Tasks GitHub search query parsing, memory fact-diff/provenance).

### 2026-12-19 — `a793d4bd092` → `75f07f52e91`

25 upstream bot-core commits triaged across all areas (270 commits in range). Nothing ported: every commit was
Orca Cloud/team-share owner scoping, native-chat/journal memory provenance, structured-agent-session staging and
custody/cleanup, harness-specific (Codex/Claude/terminal-status), Look-around suggestion store or failed-run
renderer Details, group thread/tab layout, sidebar/browser/worker-thread features, or TS build tooling — none of
which TTbot has. `6f5b8a56a0b` (`bot set --agent` + catalog validation) overlaps TTbot's existing `bot set --agent`,
but host catalog validation depends on Orca's launch/setup model and conflicts with TTbot's custom-agent support.

### 2026-12-18 — `e75c1e3dd47` → `a793d4bd092`

52 upstream bot-core commits triaged across all areas (397 commits in range). Ported:

| Upstream | TTbot behavior |
| --- | --- |
| 6bf55f40a91 | Worker dispatch prompt repeats the shell apostrophe rule (`SHELL_QUOTING`) so inline reports stay literal. |
| d0a452d079d | Group mentions glued to CJK text or full-width punctuation (`@Sage에게`, `@Sage，`) match the longest member name, and owner `@everyone`/`@all` accepts the same glued end. |

Skipped on purpose: everything in items, automations, memory-preamble-skills and other-bot was
Slack/connector/cloud work, Electron/renderer UI or chunk-splitting perf, native-chat journal/turn
notes, approvals, harness-specific (Antigravity/Claude/Codex/OpenCode/Pi/Auggie), paired servers, or a
feature TTbot does not have (Tidy-up, stopped drafts, preamble guide split).

### 2026-12-17 — `ff4b4e66496` → `e75c1e3dd47`

58 upstream bot-core commits triaged across all areas. Nothing ported: every commit was
Slack/Gmail/connector work, Orca Cloud/sharing, paired-server/WSL federation, Electron/renderer UI,
native-chat journal or Tidy-up, Antigravity/ACP harness specifics, or TypeScript perf/chunk-splitting.
The automations cron day-skip fix (`938ad07a0b5`) is already covered by `cron.rs::next_after_ms`
(skips whole months, days and hours); the Tidy-up memory-upkeep slot fixes (`6ffde5a2e63`,
`fe26e320ca5`) target Orca's chat-reading Tidy-up, not TTbot's plain-cron `memory_upkeep`; the paired
`send --on` cardless fix (`0849b92c083`) has no counterpart because TTbot has no paired requests.

### 2026-12-16 — `df906b679ab` → `ff4b4e66496`

211 upstream bot-core commits triaged. Ported:

| Upstream | TTbot behavior |
| --- | --- |
| 1a3490b7d33, 3e8557ae907, ed0c15e1a26, 1308056234a | Blank or whitespace-only selector flags are rejected on `task create/list`, `worker start` and `mail check` instead of being read as omitted. |
| 4309899881c | `mail.reply` to a worker dispatch that has ended (`settled`, `released`, `abandoned`) is refused with `dispatch_inactive` instead of storing an unread reply. |
| 56ac90a6149 | A failed worker start settles its dispatch and task so the task can be retried; a fresh local worktree is removed when `create_dispatch` fails. |
| b5487dc6cc9 | `bots.write_home` records an owner's `MEMORY.md` edit in `memory_history` so `memory undo` keeps hand edits coherent. |

Skipped on purpose: everything in items, groups, memory-preamble-skills and other-bot was UI/mobile/markdown,
Slack/connector, native-chat/Tidy-up, paired-server/WSL, harness-specific, TS-only performance, or a feature
TTbot does not have; corrupt `orchestration.db` auto-reset would wipe TTbot's shared `bots.db`.

### 2026-12-11 — `b922311a8fa` → `df906b679ab`

313 upstream bot-core commits triaged. Ported:

| Upstream | TTbot behavior |
| --- | --- |
| 944ba60ff3b | Closing an item is refused while a live worker or an active linked wait automation is attached (`item_has_open_work`, lists blockers); `--force --reason` overrides. Guards apply only to the close itself. |
| 117597b0609, 92e0f5467ef | `item reassign <id> --to <bot>\|owner [--note] [--expected-version]`: same-host bots only, never a worker, refuses a paused target, no-op when unchanged, mails the new bot. |
| 045743dd097 | One check-back per Waiting episode after 3 days with nothing linked to wake the bot (comment + mail + pane nudge), scanned every 15 minutes. |
| 04d25ac972f | Preamble: link waits to items (`auto add --item <id>`); new `auto add --item`. |
| (preamble) | `item comment <id> --text` added; the preamble already pointed bots at it. |
| ce3102d211b | `item list` keeps each item on one line. |
| 6b8178798f8 | Preamble: bounded memory search over `memory/*.md`, no checkouts/installs in the Bot Home, scratch outside it. |
| 48be1101b3d | Preamble and worker prompt: single-quote flag values; worker prompt examples fixed (`--msg-type`). |
| 74f635d8d79 | A turn pushed into a running bot chat first names SOUL.md / MEMORY.md / `memory/` changes the chat has not read. |
| 40465b7ae87 | `memory forget` matches lines by words, ignoring case and spacing. |
| 84723fda684, 50b613c48db | A bot's `effort` reaches the agent launch (`--thinking`, `--effort`, `model_reasoning_effort`). |
| c0653801879 | Worker prompt: report completion even while waiting on CI or a review. |
| df4a56124b1 | Remote worker retries (`--reuse-dispatch`) keep the retried dispatch's workspace, as local ones do. |
| 46022142b1c | `worker send --for <mail-id>` ties a follow-up to the question it answers. |
| 92501f2b7ec et al. | `worker start` rejects an explicitly empty `--host` / `--worktree`. |
| 4d34045d6b4, 3dad2eaa28b | Failed or skipped `once` runs retry after 2/5/15/30 min and stop after 5 failures; no overlapping runs; runs left `running` by a dead daemon are failed at startup. |
| e6002c57f87 | A scheduled Look-around within 1 hour of the previous look is skipped; manual run-now always runs. |
| (retention) | Run history keeps the newest 100 finished runs per automation. |
| dcf08744ca6 | Group mentions ignore `@` inside code, quotes and file paths. |
| (group roster) | Groups need a bot on the hosting host, each bot once, distinct member names. |
| bac1c994cf7 | Only an `@name` in a member's final reply hands work on. |

Skipped on purpose: PR-state close guard (needs live GitHub PR state), stale/snooze clocks (no snooze in
TTbot), decision gates and `worker_done` reconciliation (not in TTbot), quiet-marker normalization (TTbot never
reads bot final replies), per-skill link pruning (TTbot links the whole `skills/` folder), and connector work
(Discord, Telegram, Lark) by owner decision.
