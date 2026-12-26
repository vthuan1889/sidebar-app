//! Embedded OMP Persistent Mode extension materializer, launch stub generator,
//! and lifecycle event handler for `BotAgent::Omp` only.
//!
//! To remove this feature completely, see `docs/OMP_PERSISTENT_MODE.md`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::{Value, json};
use tern_bot_proto::{
    AskOption, NeedsYouAsk, OmpPersistentConfig, WorkItemLink, WorkItemStatus, WorkItemSummary,
};

use crate::db::items::{NewItemInput, UpdateItemInput};
use crate::db::mail::NewMailInput;
use crate::engine::LocalEngine;
use crate::paths::{Paths, atomic_write_text};

pub const DISABLE_ENV: &str = "TERN_OMP_PERSISTENT_DISABLE";
const STAMP_FILE: &str = ".stamp";
const ITEM_LINK_KIND: &str = "omp_persistent";
const MAX_LAUNCH_STUBS: usize = 200;
const LAUNCH_STUB_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const EMBEDDED_FILES: &[(&str, &str)] = &[
    ("LICENSE", include_str!("../omp-persistent/LICENSE")),
    ("index.ts", include_str!("../omp-persistent/index.ts")),
    ("lib/types.ts", include_str!("../omp-persistent/lib/types.ts")),
    ("lib/config.ts", include_str!("../omp-persistent/lib/config.ts")),
    ("lib/state.ts", include_str!("../omp-persistent/lib/state.ts")),
    ("lib/activity.ts", include_str!("../omp-persistent/lib/activity.ts")),
    ("lib/team.ts", include_str!("../omp-persistent/lib/team.ts")),
    (
        "lib/omp-team-runner.ts",
        include_str!("../omp-persistent/lib/omp-team-runner.ts"),
    ),
    ("lib/verify.ts", include_str!("../omp-persistent/lib/verify.ts")),
    (
        "lib/tern-bridge.ts",
        include_str!("../omp-persistent/lib/tern-bridge.ts"),
    ),
];

pub fn is_globally_disabled() -> bool {
    match std::env::var(DISABLE_ENV) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

pub fn runtime_dir(paths: &Paths) -> PathBuf {
    paths.root.join("runtime").join("omp-persistent")
}

/// Write the embedded OMP persistent-mode extension files into
/// `<data_dir>/runtime/omp-persistent/` when missing or when `BUILD_ID` changed.
pub fn ensure_materialized(paths: &Paths) -> Result<PathBuf, String> {
    let dir = runtime_dir(paths);
    let stamp_path = dir.join(STAMP_FILE);
    let index_path = dir.join("index.ts");
    let expected_stamp = crate::version::BUILD_ID;

    if index_path.is_file()
        && let Ok(current) = fs::read_to_string(&stamp_path)
        && current.trim() == expected_stamp
    {
        return Ok(dir);
    }

    for (rel, content) in EMBEDDED_FILES {
        let dest = dir.join(rel);
        atomic_write_text(&dest, content, false)
            .map_err(|e| format!("materialize omp-persistent/{rel} failed: {e}"))?;
    }
    atomic_write_text(&stamp_path, expected_stamp, false)
        .map_err(|e| format!("write omp-persistent stamp failed: {e}"))?;
    Ok(dir)
}

#[derive(Clone, Debug, Default)]
pub struct OmpLaunchContext {
    pub host: Option<String>,
    pub bot_slug: Option<String>,
    pub chat_id: Option<String>,
    pub arun_id: Option<String>,
    pub run_id: Option<String>,
    pub dispatch_id: Option<String>,
    pub linked_item_id: Option<i64>,
    pub auto_start: bool,
    pub objective: Option<String>,
    pub verify_cwd: Option<String>,
    pub tern_bot_bin: Option<String>,
}

fn sanitize_launch_key(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "launch".into()
    } else {
        out
    }
}

fn clean_opt(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Generate a per-session `.ts` extension stub pointing at the materialized
/// `omp-persistent/index.ts`. Returns `Ok(None)` when disabled globally or via config.
pub fn prepare_launch_extension(
    paths: &Paths,
    launch_key: &str,
    cfg: &OmpPersistentConfig,
    ctx: OmpLaunchContext,
) -> Result<Option<PathBuf>, String> {
    if is_globally_disabled() || cfg.enabled == Some(false) {
        return Ok(None);
    }

    let base_dir = ensure_materialized(paths)?;
    let launches_dir = base_dir.join("launches");
    fs::create_dir_all(&launches_dir)
        .map_err(|e| format!("create omp-persistent launches dir failed: {e}"))?;

    let norm = cfg.normalized();
    let auto_start = ctx.auto_start && norm.enabled == Some(true);
    let tern_bot_bin = clean_opt(ctx.tern_bot_bin.as_deref())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "tern-bot".into());

    let mut payload = serde_json::Map::new();
    payload.insert("ternBotBin".into(), json!(tern_bot_bin));
    payload.insert("dataDir".into(), json!(paths.root.to_string_lossy()));
    if let Some(v) = clean_opt(ctx.host.as_deref()) {
        payload.insert("host".into(), json!(v));
    }
    if let Some(v) = clean_opt(ctx.bot_slug.as_deref()) {
        payload.insert("botSlug".into(), json!(v));
    }
    if let Some(v) = clean_opt(ctx.chat_id.as_deref()) {
        payload.insert("chatId".into(), json!(v));
    }
    if let Some(v) = clean_opt(ctx.arun_id.as_deref()) {
        payload.insert("arunId".into(), json!(v));
    }
    if let Some(v) = clean_opt(ctx.run_id.as_deref()) {
        payload.insert("runId".into(), json!(v));
    }
    if let Some(v) = clean_opt(ctx.dispatch_id.as_deref()) {
        payload.insert("dispatchId".into(), json!(v));
    }
    if let Some(id) = ctx.linked_item_id {
        payload.insert("linkedItemId".into(), json!(id));
    }
    payload.insert("autoStart".into(), json!(auto_start));
    if auto_start
        && let Some(obj) = clean_opt(ctx.objective.as_deref())
    {
        payload.insert("objective".into(), json!(obj));
    }
    if let Some(v) = norm.max_rounds {
        payload.insert("maxRounds".into(), json!(v));
    }
    if let Some(v) = norm.max_minutes {
        payload.insert("maxMinutes".into(), json!(v));
    }
    if let Some(v) = norm.max_agents {
        payload.insert("maxAgents".into(), json!(v));
    }
    if let Some(v) = clean_opt(norm.verify_cmd.as_deref()) {
        payload.insert("verifyCommand".into(), json!(v));
        if auto_start {
            payload.insert("lockedVerify".into(), json!(true));
        }
    }
    if let Some(v) = clean_opt(ctx.verify_cwd.as_deref()) {
        payload.insert("verifyCwd".into(), json!(v));
    }
    if let Some(v) = norm.verify_timeout_s {
        payload.insert("verifyTimeoutSeconds".into(), json!(v));
    }

    let payload_json = serde_json::to_string_pretty(&Value::Object(payload))
        .map_err(|e| format!("serialize omp-persistent launch payload failed: {e}"))?;
    let stub = format!(
        "// Auto-generated by tern-bot (omp-persistent). Safe to delete.\n\
         import {{ createTernPersistentExtension }} from \"../index.ts\";\n\
         export default createTernPersistentExtension({payload_json});\n"
    );

    let safe_key = sanitize_launch_key(launch_key);
    let stub_path = launches_dir.join(format!("{safe_key}.ts"));
    atomic_write_text(&stub_path, &stub, false)
        .map_err(|e| format!("write omp-persistent launch stub failed: {e}"))?;

    prune_old_launch_stubs(&launches_dir, &stub_path);
    Ok(Some(stub_path))
}

fn prune_old_launch_stubs(dir: &Path, keep_path: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("ts") {
                return None;
            }
            if p == keep_path {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, p))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (idx, (mtime, path)) in files.into_iter().enumerate() {
        let too_old = now
            .duration_since(mtime)
            .map(|age| age > LAUNCH_STUB_MAX_AGE)
            .unwrap_or(false);
        if idx >= MAX_LAUNCH_STUBS || too_old {
            let _ = fs::remove_file(path);
        }
    }
}

/// Parse optional persistent settings from RPC params (`omp_persistent` nested object
/// or flat flags `persistent`, `max_rounds`, `max_minutes`, `max_agents`, `verify_cmd`, `verify_timeout_s`).
pub fn parse_persistent_params(params: &Value) -> OmpPersistentConfig {
    let mut cfg = params
        .get("omp_persistent")
        .and_then(|v| serde_json::from_value::<OmpPersistentConfig>(v.clone()).ok())
        .unwrap_or_default();

    let explicit_enabled = params.get("persistent").and_then(Value::as_bool);
    if explicit_enabled.is_some() {
        cfg.enabled = explicit_enabled;
    }
    if let Some(v) = params.get("max_rounds").and_then(Value::as_u64) {
        cfg.max_rounds = Some(v.min(u32::MAX as u64) as u32);
    }
    if let Some(v) = params.get("max_minutes").and_then(Value::as_u64) {
        cfg.max_minutes = Some(v.min(u32::MAX as u64) as u32);
    }
    if let Some(v) = params.get("max_agents").and_then(Value::as_u64) {
        cfg.max_agents = Some(v.min(u32::MAX as u64) as u32);
    }
    if let Some(v) = params.get("verify_cmd").and_then(Value::as_str) {
        cfg.verify_cmd = Some(v.to_string());
    }
    if let Some(v) = params.get("verify_timeout_s").and_then(Value::as_u64) {
        cfg.verify_timeout_s = Some(v.min(u32::MAX as u64) as u32);
    }

    let mut norm = cfg.normalized();
    let has_budget_or_verify = norm.max_rounds.is_some()
        || norm.max_minutes.is_some()
        || norm.max_agents.is_some()
        || norm.verify_cmd.is_some();
    if has_budget_or_verify && norm.enabled.is_none() {
        norm.enabled = Some(true);
    }
    norm
}

/// Render a concise prompt section for auto-armed OMP persistent automations/workers.
pub fn render_prompt_section(cfg: &OmpPersistentConfig, is_worker: bool) -> String {
    let norm = cfg.normalized();
    if !norm.is_auto_armed() || is_globally_disabled() {
        return String::new();
    }
    let mut details = Vec::new();
    if let Some(r) = norm.max_rounds {
        details.push(format!("max_rounds: {r}"));
    }
    if let Some(m) = norm.max_minutes {
        details.push(format!("max_minutes: {m}"));
    }
    if let Some(a) = norm.max_agents {
        details.push(format!("max_agents (read-only persistent_team): {a}"));
    }
    if let Some(cmd) = &norm.verify_cmd {
        details.push(format!("operator verify gate (locked): `{cmd}`"));
    }
    let summary = if details.is_empty() {
        "defaults from plugin config".to_string()
    } else {
        details.join(", ")
    };
    let after_finish = if is_worker {
        "then report completion with `tern-bot mail done`."
    } else {
        "then record the final outcome with `tern-bot auto report`."
    };
    format!(
        "## OMP Persistent Mode (Auto-Armed)\n\n\
         - Persistent mode is already **active** for this OMP session ({summary}).\n\
         - Do **NOT** call `persistent_start` again.\n\
         - When the objective is complete and verified, call `persistent_finish` with concise evidence, {after_finish}\n\
         - If blocked on an owner decision, call `persistent_stop` with the exact question and context.\n\n"
    )
}

#[derive(Clone, Debug, Default, Deserialize)]
struct VerificationPayload {
    #[serde(default)]
    passed: bool,
    #[serde(default)]
    exit_code: i64,
    #[serde(default)]
    output: String,
    #[serde(default)]
    timed_out: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct PersistentEventPayload {
    #[serde(default)]
    event: String,
    #[serde(default)]
    bot_slug: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    arun_id: Option<String>,
    #[serde(default)]
    dispatch_id: Option<String>,
    #[serde(default)]
    linked_item_id: Option<i64>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    objective: Option<String>,
    #[serde(default)]
    round: u64,
    #[serde(default)]
    max_rounds: u64,
    #[serde(default)]
    elapsed_minutes: u64,
    #[serde(default)]
    max_minutes: u64,
    #[serde(default)]
    verify_command: Option<String>,
    #[serde(default)]
    last_verification: Option<VerificationPayload>,
}

fn truncate_chars(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn is_attention_event(ev: &PersistentEventPayload) -> bool {
    let reason = ev
        .reason
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match ev.event.as_str() {
        "paused" => reason != "paused by user" && reason != "cancelled",
        "stopped" => reason != "stopped by user",
        _ => false,
    }
}

fn format_progress_note(ev: &PersistentEventPayload) -> String {
    let reason = clean_opt(ev.reason.as_deref()).unwrap_or_else(|| ev.event.clone());
    let note = match ev.event.as_str() {
        "started" | "round" | "resumed" => format!(
            "persistent r{}/{} ({}/{}m)",
            ev.round, ev.max_rounds, ev.elapsed_minutes, ev.max_minutes
        ),
        "verify_failed" => {
            let code = ev.last_verification.as_ref().map(|v| v.exit_code).unwrap_or(-1);
            format!(
                "persistent verify failed (exit {code}) at r{}/{}",
                ev.round, ev.max_rounds
            )
        }
        "paused" => format!(
            "persistent paused ({reason}) at r{}/{}",
            ev.round, ev.max_rounds
        ),
        "stopped" => format!("persistent stopped: {reason}"),
        "done" => format!("persistent done: {reason}"),
        other => format!("persistent {other}: {reason}"),
    };
    truncate_chars(&note, 220)
}

fn find_auto_item(engine: &LocalEngine, bot_slug: &str, ref_key: &str) -> Option<WorkItemSummary> {
    let items = engine.db.list_items(Some(bot_slug), false).ok()?;
    items.into_iter().find(|item| {
        item.links
            .iter()
            .any(|l| l.kind == ITEM_LINK_KIND && l.ref_value == ref_key)
    })
}

fn build_ask(context: String, ev: &PersistentEventPayload) -> NeedsYouAsk {
    let reason = clean_opt(ev.reason.as_deref()).unwrap_or_else(|| ev.event.clone());
    let question = if ev.event == "stopped" {
        format!("OMP Persistent đã dừng ({reason}). Bạn muốn xử lý thế nào?")
    } else {
        format!("OMP Persistent đang tạm dừng ({reason}). Bạn muốn tiếp tục hay dừng hẳn?")
    };
    NeedsYouAsk {
        comment_id: String::new(),
        context,
        question,
        options: vec![
            AskOption {
                label: "Tiếp tục (/persistent resume)".into(),
                detail: None,
            },
            AskOption {
                label: "Dừng hẳn (/persistent stop)".into(),
                detail: None,
            },
        ],
        recommended: Some(1),
        multi: false,
    }
}

fn escalate_needs_you(
    engine: &LocalEngine,
    bot_id: &str,
    bot_slug: &str,
    chat_id: Option<&str>,
    preferred_item_id: Option<i64>,
    ref_key: &str,
    label: &str,
    context: &str,
    ev: &PersistentEventPayload,
) -> Option<i64> {
    let ask = build_ask(context.to_string(), ev);
    if let Some(item_id) = preferred_item_id
        && let Ok(Some(detail)) = engine.db.get_item_detail(item_id)
        && !detail.item.status.is_closed()
    {
        if engine
            .db
            .update_item(UpdateItemInput {
                item_id,
                expected_version: None,
                origin_chat_id: chat_id.map(ToString::to_string),
                title: None,
                description: None,
                done_means: None,
                status: Some(WorkItemStatus::NeedsYou),
                wait_note: None,
                comment_body: Some(context.to_string()),
                ask: Some(ask.clone()),
                force: false,
                reason: None,
            })
            .is_ok()
        {
            return Some(item_id);
        }
    }

    if let Some(existing) = find_auto_item(engine, bot_slug, ref_key) {
        if engine
            .db
            .update_item(UpdateItemInput {
                item_id: existing.id,
                expected_version: None,
                origin_chat_id: chat_id.map(ToString::to_string),
                title: None,
                description: None,
                done_means: None,
                status: Some(WorkItemStatus::NeedsYou),
                wait_note: None,
                comment_body: Some(context.to_string()),
                ask: Some(ask.clone()),
                force: false,
                reason: None,
            })
            .is_ok()
        {
            return Some(existing.id);
        }
        return Some(existing.id);
    }

    let obj = clean_opt(ev.objective.as_deref())
        .map(|s| truncate_chars(&s, 80))
        .unwrap_or_else(|| label.to_string());
    let title = truncate_chars(&format!("[OMP Persistent] {obj}"), 120);
    let created = engine
        .db
        .add_item(NewItemInput {
            bot_id: bot_id.to_string(),
            origin_chat_id: chat_id.map(ToString::to_string),
            title,
            description: ev.objective.clone(),
            done_means: ev
                .verify_command
                .as_deref()
                .map(|cmd| format!("Verify exit 0: `{cmd}`")),
            status: WorkItemStatus::NeedsYou,
            links: vec![WorkItemLink {
                kind: ITEM_LINK_KIND.into(),
                ref_value: ref_key.to_string(),
                label: Some(label.to_string()),
            }],
        })
        .ok()?;
    let _ = engine.db.update_item(UpdateItemInput {
        item_id: created.id,
        expected_version: None,
        origin_chat_id: chat_id.map(ToString::to_string),
        title: None,
        description: None,
        done_means: None,
        status: Some(WorkItemStatus::NeedsYou),
        wait_note: None,
        comment_body: Some(context.to_string()),
        ask: Some(ask),
        force: false,
        reason: None,
    });
    Some(created.id)
}

fn clear_or_comment_items(
    engine: &LocalEngine,
    bot_slug: &str,
    ref_key: &str,
    user_item_id: Option<i64>,
    is_done: bool,
    note: &str,
) {
    if let Some(auto_item) = find_auto_item(engine, bot_slug, ref_key) {
        if is_done {
            let close_res = engine.db.update_item(UpdateItemInput {
                item_id: auto_item.id,
                expected_version: None,
                origin_chat_id: None,
                title: None,
                description: None,
                done_means: None,
                status: Some(WorkItemStatus::Done),
                wait_note: None,
                comment_body: Some(note.to_string()),
                ask: None,
                force: false,
                reason: Some(note.to_string()),
            });
            if close_res.is_err() {
                let _ = engine.db.update_item(UpdateItemInput {
                    item_id: auto_item.id,
                    expected_version: None,
                    origin_chat_id: None,
                    title: None,
                    description: None,
                    done_means: None,
                    status: None,
                    wait_note: None,
                    comment_body: Some(note.to_string()),
                    ask: None,
                    force: false,
                    reason: None,
                });
            }
        } else if auto_item.status == WorkItemStatus::NeedsYou {
            let _ = engine.db.update_item(UpdateItemInput {
                item_id: auto_item.id,
                expected_version: None,
                origin_chat_id: None,
                title: None,
                description: None,
                done_means: None,
                status: Some(WorkItemStatus::InProgress),
                wait_note: None,
                comment_body: Some(note.to_string()),
                ask: None,
                force: false,
                reason: None,
            });
        }
    }

    if is_done
        && let Some(item_id) = user_item_id
        && let Ok(Some(detail)) = engine.db.get_item_detail(item_id)
        && !detail.item.status.is_closed()
    {
        let _ = engine.db.update_item(UpdateItemInput {
            item_id,
            expected_version: None,
            origin_chat_id: None,
            title: None,
            description: None,
            done_means: None,
            status: None,
            wait_note: None,
            comment_body: Some(note.to_string()),
            ask: None,
            force: false,
            reason: None,
        });
    }
}

fn format_event_context(label: &str, ev: &PersistentEventPayload) -> String {
    let reason = clean_opt(ev.reason.as_deref()).unwrap_or_else(|| ev.event.clone());
    let mut parts = vec![format!(
        "{label} — status: {} ({reason}), round {}/{}, elapsed {}/{}m.",
        ev.event, ev.round, ev.max_rounds, ev.elapsed_minutes, ev.max_minutes
    )];
    if let Some(cmd) = clean_opt(ev.verify_command.as_deref()) {
        parts.push(format!("Verify gate: `{cmd}`."));
    }
    if let Some(v) = &ev.last_verification {
        let state_lbl = if v.passed {
            "passed"
        } else if v.timed_out {
            "timed_out"
        } else {
            "failed"
        };
        parts.push(format!("Last verification: {state_lbl} (exit {}).", v.exit_code));
        if let Some(err) = clean_opt(v.error.as_deref()) {
            parts.push(format!("Error: {}", truncate_chars(&err, 280)));
        }
        if !v.output.trim().is_empty() {
            parts.push(format!("Output tail: {}", truncate_chars(&v.output, 360)));
        }
    }
    parts.join("\n")
}

/// Handle a lifecycle event emitted by the embedded OMP persistent-mode extension.
pub fn handle_event(engine: &LocalEngine, params: &Value) -> Result<Value, String> {
    let ev: PersistentEventPayload = serde_json::from_value(params.clone())
        .map_err(|e| format!("invalid_params: omp_persistent event: {e}"))?;
    if ev.event.trim().is_empty() {
        return Err("invalid_params: missing 'event'".into());
    }

    let note = format_progress_note(&ev);
    let mut escalated_item_id: Option<i64> = None;
    let mut handled = false;

    // 1. Worker dispatch lifecycle (local dispatch DB record).
    if let Some(did) = clean_opt(ev.dispatch_id.as_deref())
        && let Ok(Some(dispatch)) = engine.db.get_dispatch(&did)
    {
        handled = true;
        let _ = engine.db.update_dispatch_progress(&did, None, Some(&note));
        let run = engine.db.get_run_detail(&dispatch.run_id).ok().flatten();
        let task = engine.db.get_task(&dispatch.task_id).ok().flatten();
        let bot = run.as_ref().and_then(|r| {
            engine
                .db
                .list_bot_records()
                .ok()
                .and_then(|v| v.into_iter().find(|b| b.id == r.bot_id))
        });
        let preferred_item = task.as_ref().and_then(|t| t.item_id).or(ev.linked_item_id);
        let label = format!("Worker dispatch `{did}` ({})", dispatch.task_title);
        let context = format_event_context(&label, &ev);

        if is_attention_event(&ev) {
            let reason = clean_opt(ev.reason.as_deref()).unwrap_or_else(|| ev.event.clone());
            let to_addr = if let Some(cid) = &dispatch.creator_dispatch_id {
                format!("dispatch:{cid}")
            } else if let Some(r) = &run {
                format!("bot:{}", r.bot_ref)
            } else {
                "bot:local/orch".to_string()
            };
            let _ = engine.db.send_mail(NewMailInput {
                from_addr: format!("dispatch:{did}"),
                to_addr,
                to_chat_id: None,
                run_id: Some(dispatch.run_id.clone()),
                dispatch_id: Some(did.clone()),
                item_id: preferred_item,
                msg_type: "note".into(),
                subject: format!("OMP Persistent worker {} ({})", ev.event, truncate_chars(&reason, 48)),
                body: context.clone(),
                payload_json: None,
                reply_to_id: None,
                thread_key: preferred_item.map(|id| format!("item:{id}")),
                wake_state: None,
                wake_mode: None,
            });
            if let Some(b) = &bot {
                escalated_item_id = escalate_needs_you(
                    engine,
                    &b.id,
                    &b.slug,
                    None,
                    preferred_item,
                    &did,
                    &label,
                    &context,
                    &ev,
                );
            }
        } else if let Some(b) = &bot {
            if ev.event == "resumed" {
                clear_or_comment_items(engine, &b.slug, &did, preferred_item, false, "OMP Persistent run resumed.");
            } else if ev.event == "done" {
                clear_or_comment_items(engine, &b.slug, &did, preferred_item, true, &context);
            }
        }

        return Ok(json!({
            "ok": true,
            "handled": handled,
            "escalated_item_id": escalated_item_id,
        }));
    }

    // 2. Automation run lifecycle.
    if let Some(arun_id) = clean_opt(ev.arun_id.as_deref()) {
        handled = true;
        let bot = clean_opt(ev.bot_slug.as_deref())
            .and_then(|slug| engine.db.get_bot_by_slug(&slug).ok().flatten());
        let label = format!("Automation run `{arun_id}`");
        let context = format_event_context(&label, &ev);
        let ref_key = clean_opt(ev.chat_id.as_deref()).unwrap_or_else(|| arun_id.clone());

        if ev.event == "done" {
            let summary = truncate_chars(
                &clean_opt(ev.reason.as_deref()).unwrap_or_else(|| "persistent finished".into()),
                300,
            );
            let _ = engine.db.report_automation_run(&arun_id, "succeeded", &summary);
            if let Some(b) = &bot {
                clear_or_comment_items(engine, &b.slug, &ref_key, ev.linked_item_id, true, &context);
            }
        } else if is_attention_event(&ev) {
            if let Some(b) = &bot {
                escalated_item_id = escalate_needs_you(
                    engine,
                    &b.id,
                    &b.slug,
                    ev.chat_id.as_deref(),
                    ev.linked_item_id,
                    &ref_key,
                    &label,
                    &context,
                    &ev,
                );
            }
        } else if ev.event == "resumed"
            && let Some(b) = &bot
        {
            clear_or_comment_items(engine, &b.slug, &ref_key, ev.linked_item_id, false, "OMP Persistent run resumed.");
        }

        return Ok(json!({
            "ok": true,
            "handled": handled,
            "escalated_item_id": escalated_item_id,
        }));
    }

    // 3. Interactive OMP bot chat lifecycle.
    if let (Some(bot_slug), Some(chat_id)) = (
        clean_opt(ev.bot_slug.as_deref()),
        clean_opt(ev.chat_id.as_deref()),
    ) && let Ok(Some(bot)) = engine.db.get_bot_by_slug(&bot_slug)
    {
        handled = true;
        let label = format!("Bot chat `{}` ({chat_id})", bot.name);
        let context = format_event_context(&label, &ev);

        if is_attention_event(&ev) {
            escalated_item_id = escalate_needs_you(
                engine,
                &bot.id,
                &bot.slug,
                Some(&chat_id),
                ev.linked_item_id,
                &chat_id,
                &label,
                &context,
                &ev,
            );
        } else if ev.event == "resumed" {
            clear_or_comment_items(engine, &bot.slug, &chat_id, ev.linked_item_id, false, "OMP Persistent run resumed.");
        } else if ev.event == "done" {
            clear_or_comment_items(engine, &bot.slug, &chat_id, ev.linked_item_id, true, &context);
        }
    }

    Ok(json!({
        "ok": true,
        "handled": handled,
        "escalated_item_id": escalated_item_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::orch::NewTaskInput;
    use tern_bot_proto::{BotRole, CreateBotInput};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "tern-omp-persistent-test-{}",
                uuid::Uuid::new_v4().simple()
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_engine() -> (TempDir, LocalEngine) {
        let dir = TempDir::new();
        let paths = Paths {
            root: dir.0.clone(),
        };
        let eng = LocalEngine::open_in_memory(paths).unwrap();
        (dir, eng)
    }

    #[test]
    fn materialize_and_prepare_launch_stub_respect_enabled_flag() {
        let (_dir, eng) = test_engine();
        let base_dir = ensure_materialized(&eng.paths).unwrap();
        assert!(base_dir.join("index.ts").is_file());
        assert!(base_dir.join("lib/tern-bridge.ts").is_file());
        assert!(base_dir.join("LICENSE").is_file());
        assert_eq!(
            fs::read_to_string(base_dir.join(STAMP_FILE)).unwrap().trim(),
            crate::version::BUILD_ID
        );

        let disabled = OmpPersistentConfig {
            enabled: Some(false),
            ..Default::default()
        };
        assert!(
            prepare_launch_extension(
                &eng.paths,
                "chat_disabled",
                &disabled,
                OmpLaunchContext::default()
            )
            .unwrap()
            .is_none()
        );

        let enabled = OmpPersistentConfig {
            enabled: Some(true),
            max_rounds: Some(12),
            max_minutes: Some(30),
            max_agents: Some(2),
            verify_cmd: Some("cargo test".into()),
            verify_timeout_s: Some(45),
        };
        let stub = prepare_launch_extension(
            &eng.paths,
            "auto:arun_1/test",
            &enabled,
            OmpLaunchContext {
                host: Some("TT-PC-2".into()),
                bot_slug: Some("coder".into()),
                chat_id: Some("chat_1".into()),
                arun_id: Some("arun_1".into()),
                auto_start: true,
                objective: Some("Fix tests".into()),
                verify_cwd: Some("D:/repo".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .expect("expected launch stub");
        assert!(stub.is_file());
        let src = fs::read_to_string(&stub).unwrap();
        assert!(src.contains("import { createTernPersistentExtension } from \"../index.ts\";"));
        assert!(src.contains("\"autoStart\": true"));
        assert!(src.contains("\"lockedVerify\": true"));
        assert!(src.contains("\"verifyCommand\": \"cargo test\""));
        assert!(src.contains("\"verifyCwd\": \"D:/repo\""));
    }

    #[test]
    fn handle_event_escalates_dedups_resumes_and_closes_auto_item_only() {
        let (_dir, eng) = test_engine();
        let bot = eng
            .create_bot(CreateBotInput {
                name: "Coder".into(),
                slug: Some("coder".into()),
                host: "local".into(),
                agent: Some("omp".into()),
                role: Some(BotRole::WorkerBot),
                purpose: "Code".into(),
                template: None,
                model: None,
                effort: None,
                default_cwd: None,
            })
            .unwrap();

        let chat_id = bot.home_chat_id.clone().unwrap();

        // Paused by user should NOT escalate.
        let r_user = handle_event(
            &eng,
            &json!({
                "event": "paused",
                "bot_slug": "coder",
                "chat_id": chat_id,
                "reason": "paused by user",
                "round": 1,
                "max_rounds": 10,
            }),
        )
        .unwrap();
        assert_eq!(r_user["escalated_item_id"], Value::Null);
        assert!(eng.db.list_items(Some("coder"), false).unwrap().is_empty());

        // Round-limit pause escalates to Needs You and creates one auto item.
        let r1 = handle_event(
            &eng,
            &json!({
                "event": "paused",
                "bot_slug": "coder",
                "chat_id": chat_id,
                "reason": "round-limit",
                "objective": "Ship feature X",
                "round": 10,
                "max_rounds": 10,
                "elapsed_minutes": 15,
                "max_minutes": 60,
                "verify_command": "cargo test",
                "last_verification": {
                    "passed": false,
                    "exit_code": 1,
                    "output": "test foo failed"
                }
            }),
        )
        .unwrap();
        let item_id = r1["escalated_item_id"].as_i64().unwrap();

        // Second pause on same chat deduplicates into same item.
        let r2 = handle_event(
            &eng,
            &json!({
                "event": "paused",
                "bot_slug": "coder",
                "chat_id": chat_id,
                "reason": "verify-failed",
                "round": 10,
                "max_rounds": 10,
            }),
        )
        .unwrap();
        assert_eq!(r2["escalated_item_id"].as_i64(), Some(item_id));
        assert_eq!(eng.db.list_items(Some("coder"), false).unwrap().len(), 1);

        // Resumed moves auto item back to in_progress.
        handle_event(
            &eng,
            &json!({
                "event": "resumed",
                "bot_slug": "coder",
                "chat_id": chat_id,
                "round": 10,
                "max_rounds": 10,
            }),
        )
        .unwrap();
        assert_eq!(
            eng.db.get_item_detail(item_id).unwrap().unwrap().item.status,
            WorkItemStatus::InProgress
        );

        // Done closes auto item.
        handle_event(
            &eng,
            &json!({
                "event": "done",
                "bot_slug": "coder",
                "chat_id": chat_id,
                "reason": "finished (verified): all green",
                "round": 10,
                "max_rounds": 10,
            }),
        )
        .unwrap();
        assert_eq!(
            eng.db.get_item_detail(item_id).unwrap().unwrap().item.status,
            WorkItemStatus::Done
        );

        // User-owned item linked to a worker dispatch is escalated on pause,
        // NOT closed on done (only commented).
        let user_item = eng
            .db
            .add_item(NewItemInput {
                bot_id: bot.id.clone(),
                origin_chat_id: None,
                title: "Owner task".into(),
                description: None,
                done_means: None,
                status: WorkItemStatus::InProgress,
                links: vec![],
            })
            .unwrap();
        let run = eng
            .db
            .create_run(&bot.id, None, "Obj", ".")
            .unwrap();
        let task = eng
            .db
            .create_task(NewTaskInput {
                run_id: run.id.clone(),
                title: "Fix bug".into(),
                spec: "Fix".into(),
                target_host: "local".into(),
                repo_path: Some(".".into()),
                agent: Some("omp".into()),
                worktree_mode: "keep".into(),
                deps: vec![],
                depth: 0,
                auto_dispatch: false,
                item_id: Some(user_item.id),
            })
            .unwrap();
        let disp = eng
            .db
            .create_dispatch(crate::db::orch::NewDispatchInput {
                id: "dsp_test1".into(),
                run_id: run.id.clone(),
                task_id: task.id.clone(),
                creator_dispatch_id: None,
                target_host: "local".into(),
                ownership: "local".into(),
                remote_dispatch_id: None,
                agent: "omp".into(),
                model: None,
                effort: None,
                execution_mode: "tern_pane".into(),
                tern_session_name: None,
                tern_pane_id: None,
                worktree_path: None,
                git_branch: None,
                prompt_file: None,
            })
            .unwrap();

        handle_event(
            &eng,
            &json!({
                "event": "paused",
                "dispatch_id": disp.id,
                "reason": "restarted",
                "round": 2,
                "max_rounds": 8,
            }),
        )
        .unwrap();
        let d_after_pause = eng.db.get_dispatch(&disp.id).unwrap().unwrap();
        assert!(
            d_after_pause
                .progress_note
                .as_deref()
                .unwrap_or("")
                .contains("restarted")
        );
        assert_eq!(
            eng.db.get_item_detail(user_item.id).unwrap().unwrap().item.status,
            WorkItemStatus::NeedsYou
        );

        handle_event(
            &eng,
            &json!({
                "event": "done",
                "dispatch_id": disp.id,
                "reason": "finished (verified): ok",
                "round": 3,
                "max_rounds": 8,
            }),
        )
        .unwrap();
        let d_after_done = eng.db.get_dispatch(&disp.id).unwrap().unwrap();
        assert!(d_after_done.settled_at.is_none(), "must not settle dispatch before mail done");
        let ui_after_done = eng.db.get_item_detail(user_item.id).unwrap().unwrap();
        assert!(!ui_after_done.item.status.is_closed(), "must not auto-close user-owned item");
        assert!(ui_after_done.comments.iter().any(|c| c.body.contains("finished (verified): ok")));
    }
}
