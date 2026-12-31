use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Local;
use serde_json::Value;
use tern_bot_proto::{AutomationSummary, resolve_automation_exec_config};

use crate::adapters::LaunchOverrides;
use crate::cron::{next_cron_run_ms, parse_duration_ms};
use crate::db::Db;
use crate::db::bots::BotRecord;
use crate::db::mail::NewMailInput;
use crate::engine::LocalEngine;
use crate::home::{assert_bot_home_present, read_home_files};
use crate::hub::{Hub, WakeMode, WakePolicy, WakeRequest};
use crate::paths::{atomic_write_text, now_unix_ms};
use crate::preamble::{MEMORY_INDEX_LINE_CAP, materialize_preamble};

pub fn compute_initial_next_run(
    trigger_kind: &str,
    trigger_spec: &Value,
    now_ms: i64,
) -> Result<Option<i64>, String> {
    match trigger_kind {
        "cron" | "memory_upkeep" => {
            let expr = trigger_spec
                .get("expr")
                .and_then(Value::as_str)
                .unwrap_or(if trigger_kind == "memory_upkeep" {
                    "15 3 * * *"
                } else {
                    ""
                });
            if expr.trim().is_empty() {
                return Err("invalid_params: cron trigger requires 'expr'".into());
            }
            Ok(Some(next_cron_run_ms(expr, now_ms)?))
        }
        "interval" | "look_around" => {
            let every = trigger_spec
                .get("every")
                .and_then(Value::as_str)
                .unwrap_or(if trigger_kind == "look_around" {
                    "15m"
                } else {
                    ""
                });
            if every.trim().is_empty() {
                return Err("invalid_params: interval trigger requires 'every'".into());
            }
            let ms = parse_duration_ms(every)?;
            Ok(Some(now_ms + ms))
        }
        "once" => {
            if let Some(at_ms) = trigger_spec.get("at_ms").and_then(Value::as_i64) {
                Ok(Some(at_ms))
            } else if let Some(in_dur) = trigger_spec.get("in").and_then(Value::as_str) {
                let ms = parse_duration_ms(in_dur)?;
                Ok(Some(now_ms + ms))
            } else {
                Err("invalid_params: once trigger requires 'in' or 'at_ms'".into())
            }
        }
        "tern_event" => Ok(None),
        other => Err(format!("invalid_trigger_kind: '{other}'")),
    }
}

pub fn run_memory_upkeep(engine: &LocalEngine, bot_slug: &str) -> Result<String, String> {
    let rec = engine
        .db
        .get_bot_by_slug(bot_slug)?
        .ok_or_else(|| format!("bot_not_found: '{bot_slug}'"))?;
    let home_dir = engine.paths.bot_home(&rec.slug);
    assert_bot_home_present(&home_dir)?;
    let (_, before) = read_home_files(&home_dir);

    let mut seen = HashSet::new();
    let mut header_lines = Vec::new();
    let mut fact_lines = Vec::new();
    for line in before.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') || !trimmed.starts_with("- ") {
            if fact_lines.is_empty() {
                header_lines.push(line.to_string());
            } else {
                fact_lines.push(line.to_string());
            }
            continue;
        }
        let norm = trimmed.to_ascii_lowercase();
        if seen.insert(norm) {
            fact_lines.push(line.to_string());
        }
    }

    let max_facts = MEMORY_INDEX_LINE_CAP.saturating_sub(header_lines.len() + 2);
    let mut archived_count = 0usize;
    let kept_facts = if fact_lines.len() > max_facts && max_facts > 0 {
        let split_idx = fact_lines.len() - max_facts;
        let to_archive = &fact_lines[..split_idx];
        archived_count = to_archive.len();
        let mem_dir = home_dir.join("memory");
        fs::create_dir_all(&mem_dir).map_err(|e| format!("create memory dir failed: {e}"))?;
        let month_tag = Local::now().format("%Y-%m").to_string();
        let archive_path = mem_dir.join(format!("archive-{month_tag}.md"));
        let mut prev_arch = fs::read_to_string(&archive_path).unwrap_or_default();
        if !prev_arch.is_empty() && !prev_arch.ends_with('\n') {
            prev_arch.push('\n');
        }
        for l in to_archive {
            prev_arch.push_str(l);
            prev_arch.push('\n');
        }
        atomic_write_text(&archive_path, &prev_arch, false)
            .map_err(|e| format!("write memory archive failed: {e}"))?;
        fact_lines[split_idx..].to_vec()
    } else {
        fact_lines
    };

    let mut next_lines = Vec::new();
    next_lines.extend(header_lines);
    if !next_lines.is_empty() && !kept_facts.is_empty() {
        next_lines.push(String::new());
    }
    next_lines.extend(kept_facts);
    let mut after = next_lines.join("\n");
    if !after.ends_with('\n') {
        after.push('\n');
    }

    let removed_dups = before.lines().filter(|l| !l.trim().is_empty()).count()
        .saturating_sub(after.lines().filter(|l| !l.trim().is_empty()).count() + archived_count);
    let summary = format!("upkeep: archived {archived_count} lines, deduplicated {removed_dups}");

    if after != before {
        engine.db.record_memory_change(
            &rec.id,
            "upkeep",
            &before,
            &after,
            &summary,
        )?;
        atomic_write_text(&home_dir.join("MEMORY.md"), &after, false)
            .map_err(|e| format!("write MEMORY.md after upkeep failed: {e}"))?;
        let _ = materialize_preamble(&home_dir, &rec);
    }

    Ok(summary)
}

pub fn build_look_around_digest(hub: &Hub, bot_slug: &str) -> (String, String) {
    let snap = hub.build_bots_snapshot();
    let online_hosts = snap.hosts.iter().filter(|h| h.online).count();
    let offline_hosts: Vec<String> = snap
        .hosts
        .iter()
        .filter(|h| !h.online)
        .map(|h| h.host_name.clone())
        .collect();
    let open_items = snap
        .items
        .iter()
        .filter(|i| i.bot_ref.ends_with(&format!("/{bot_slug}")))
        .count();
    let active_workers = snap.active_workers_total;
    let fleet = hub.fleet_snapshot();
    let waiting_panes: usize = fleet
        .sessions
        .iter()
        .flat_map(|s| s.tabs.iter())
        .flat_map(|t| t.panes.iter())
        .filter(|p| p.agent_state.as_deref() == Some("waiting_input"))
        .count();

    let fp = format!(
        "{}:{:?}:{}:{}:{}",
        online_hosts, offline_hosts, open_items, active_workers, waiting_panes
    );
    let text = format!(
        "Look-Around: {online_hosts}/{} hosts online, {waiting_panes} agent pane(s) waiting, {active_workers} active workers, {open_items} open work items.",
        snap.hosts.len()
    );
    (fp, text)
}

#[derive(Default)]
pub struct SchedulerState {
    look_around_fps: HashMap<String, String>,
    event_last_fired: HashMap<String, i64>,
}

impl SchedulerState {
    pub fn clear_look_around_fp(&mut self, automation_id: &str) {
        self.look_around_fps.remove(automation_id);
    }
}

/// A scheduled look this soon after the previous one is redundant.
const LOOK_RECENT_MS: i64 = 60 * 60 * 1000;
/// Backoff before a one-shot automation is retried after a failed or skipped attempt.
const ONCE_RETRY_DELAYS_MS: [i64; 4] = [2 * 60_000, 5 * 60_000, 15 * 60_000, 30 * 60_000];
/// Consecutive failed attempts after which a one-shot automation is disabled.
const ONCE_MAX_FAILED_ATTEMPTS: usize = 5;

/// Run-now: always runs, and refuses to start while another run of the automation is in flight.
pub fn execute_automation_now(
    hub: &Arc<Hub>,
    state: &Mutex<SchedulerState>,
    auto: &AutomationSummary,
) -> Result<String, String> {
    run_automation(hub, state, auto, false)
}

/// A due tick or event: skips (instead of erroring on) a run already in flight, skips a look
/// right after another look, and keeps a one-shot automation alive until it succeeds.
pub fn execute_scheduled_automation(
    hub: &Arc<Hub>,
    state: &Mutex<SchedulerState>,
    auto: &AutomationSummary,
) -> Result<String, String> {
    run_automation(hub, state, auto, true)
}

fn run_automation(
    hub: &Arc<Hub>,
    state: &Mutex<SchedulerState>,
    auto: &AutomationSummary,
    scheduled: bool,
) -> Result<String, String> {
    let db = &hub.engine.db;
    let slug = auto
        .bot_ref
        .split_once('/')
        .map(|(_, s)| s)
        .unwrap_or(&auto.bot_ref);
    let rec = db
        .get_bot_by_slug(slug)?
        .ok_or_else(|| format!("bot_not_found: '{slug}'"))?;
    let now = now_unix_ms();
    if rec.paused {
        if scheduled && auto.trigger_kind == "once" {
            let _ = retry_once_later(db, auto, now, None);
        }
        return Ok("skipped_paused".into());
    }

    let init_chat_id = if auto.target_chat_mode == "new" {
        None
    } else {
        rec.home_chat_id.as_deref()
    };
    let Some(run_rec) =
        db.insert_automation_run(&auto.id, "running", init_chat_id, None)?
    else {
        return if scheduled {
            Ok("skipped_running".into())
        } else {
            Err(format!("automation_already_running: '{}'", auto.id))
        };
    };

    let looked_recently = scheduled
        && auto.trigger_kind == "look_around"
        && db
            .last_automation_look_at(&auto.id, &run_rec.id)
            .ok()
            .flatten()
            .is_some_and(|at| now - at < LOOK_RECENT_MS);
    let exec_res = if looked_recently {
        Ok(("skipped".into(), "skipped: looked within the last hour".into()))
    } else {
        run_body(hub, state, auto, &rec, &run_rec.id)
    };

    match auto.trigger_kind.as_str() {
        "once" => {
            if exec_res.is_ok() {
                let _ = db.mark_automation_ran(&auto.id, None, true);
            } else if scheduled {
                let _ = retry_once_later(db, auto, now, Some(&run_rec.id));
            }
        }
        "cron" | "memory_upkeep" | "interval" | "look_around" => {
            let next = compute_initial_next_run(&auto.trigger_kind, &auto.trigger_spec, now)
                .ok()
                .flatten();
            let _ = db.mark_automation_ran(&auto.id, next, false);
        }
        _ => {
            let _ = db.mark_automation_ran(&auto.id, None, false);
        }
    }

    match exec_res {
        Ok((status, summary)) => {
            let _ = db.finish_automation_run(&run_rec.id, &status, Some(&summary));
            hub.broadcast_snapshot();
            Ok(summary)
        }
        Err(err) => {
            let _ = db.finish_automation_run(&run_rec.id, "failed", Some(&err));
            hub.broadcast_snapshot();
            Err(err)
        }
    }
}

fn run_body(
    hub: &Arc<Hub>,
    state: &Mutex<SchedulerState>,
    auto: &AutomationSummary,
    rec: &BotRecord,
    arun_id: &str,
) -> Result<(String, String), String> {
    match auto.trigger_kind.as_str() {
        "memory_upkeep" => {
            let summary = run_memory_upkeep(&hub.engine, &rec.slug)?;
            Ok(("succeeded".into(), summary))
        }
        "look_around" => {
            let (fp, digest) = build_look_around_digest(hub, &rec.slug);
            let unchanged = state.lock().unwrap().look_around_fps.get(&auto.id).map(String::as_str)
                == Some(fp.as_str());
            if unchanged {
                return Ok(("quiet".into(), "quiet".into()));
            }
            let prompt_body = if auto.prompt.trim().is_empty() {
                digest.clone()
            } else {
                format!("{digest}\nPrompt: {}", auto.prompt)
            };
            let mail = hub.engine.db.send_mail(NewMailInput {
                from_addr: format!("auto:{}", auto.id),
                from_chat_id: None,
                to_addr: format!("bot:{}", auto.bot_ref),
                to_chat_id: rec.home_chat_id.clone(),
                run_id: None,
                dispatch_id: None,
                item_id: auto.linked_item_id,
                msg_type: "automation".into(),
                subject: format!("Look-Around: {}", auto.name),
                body: prompt_body.clone(),
                payload_json: None,
                reply_to_id: None,
                thread_key: auto.linked_item_id.map(|id| format!("item:{id}")),
                wake_state: None,
                wake_mode: None,
                urgency: tern_bot_proto::MailUrgency::Normal,
            })?;
            let _ = crate::headless::write_mail_file(
                &hub.engine.paths.bot_home(&rec.slug),
                &mail,
            );
            hub.notify_mail_change();
            state.lock().unwrap().look_around_fps.insert(auto.id.clone(), fp);
            dispatch_automation_execution(hub, auto, rec, arun_id, &prompt_body, &mail)?;
            Ok(("succeeded".into(), digest))
        }
        _ => {
            let body = if auto.prompt.trim().is_empty() {
                format!("Scheduled automation '{}' triggered.", auto.name)
            } else {
                auto.prompt.clone()
            };
            let mail = hub.engine.db.send_mail(NewMailInput {
                from_addr: format!("auto:{}", auto.id),
                from_chat_id: None,
                to_addr: format!("bot:{}", auto.bot_ref),
                to_chat_id: rec.home_chat_id.clone(),
                run_id: None,
                dispatch_id: None,
                item_id: auto.linked_item_id,
                msg_type: "automation".into(),
                subject: auto.name.clone(),
                body: body.clone(),
                payload_json: None,
                reply_to_id: None,
                thread_key: auto.linked_item_id.map(|id| format!("item:{id}")),
                wake_state: None,
                wake_mode: None,
                urgency: tern_bot_proto::MailUrgency::Normal,
            })?;
            let _ = crate::headless::write_mail_file(
                &hub.engine.paths.bot_home(&rec.slug),
                &mail,
            );
            hub.notify_mail_change();
            dispatch_automation_execution(hub, auto, rec, arun_id, &body, &mail)?;
            Ok(("succeeded".into(), "Đã kích hoạt".into()))
        }
    }
}

fn eval_automation_wake_receipt(
    receipt: &tern_bot_proto::WakeDeliveryReceipt,
) -> Result<(), String> {
    match receipt.status.as_str() {
        "headless_started"
        | "pushed"
        | "opened"
        | "queued_busy"
        | "queued_waiting"
        | "skipped_paused"
        | "skipped_acked" => Ok(()),
        "queued_no_bridge" => {
            let err_s = receipt.error.as_deref().unwrap_or("");
            if err_s.contains("headless_bin_unavailable")
                || err_s.contains("headless_disabled")
                || err_s.contains("gui_attached")
            {
                Ok(())
            } else {
                Err(if err_s.is_empty() {
                    "queued_no_bridge".into()
                } else {
                    err_s.to_string()
                })
            }
        }
        other => Err(receipt
            .error
            .clone()
            .unwrap_or_else(|| other.to_string())),
    }
}

fn dispatch_automation_execution(
    hub: &Arc<Hub>,
    auto: &AutomationSummary,
    rec: &BotRecord,
    arun_id: &str,
    body: &str,
    mail: &tern_bot_proto::MailMessageSummary,
) -> Result<(), String> {
    let db = &hub.engine.db;
    let defaults = db.get_automation_defaults()?;
    let resolved = resolve_automation_exec_config(
        &defaults,
        &rec.base_profile(),
        &rec.automation_config,
        &auto.exec_config,
    );

    if auto.target_chat_mode == "new" {
        let time_tag = Local::now().format("%H:%M");
        let chat_title = format!("Auto: {} ({time_tag})", auto.name);
        let run_cwd = rec
            .default_cwd
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                hub.engine
                    .paths
                    .bot_home(&rec.slug)
                    .to_string_lossy()
                    .to_string()
            });
        let orch_run = if resolved.swarm_enabled {
            Some(db.create_run_with_worker_profile(
                &rec.id,
                None,
                &auto.name,
                &run_cwd,
                Some(&resolved.worker.agent),
                resolved.worker.model.as_deref(),
                resolved.worker.effort.as_deref(),
            )?)
        } else {
            None
        };
        let orch_run_id = orch_run.as_ref().map(|r| r.id.clone());

        let eff_thread_key = auto
            .linked_item_id
            .map(|id| format!("item:{id}"))
            .unwrap_or_else(|| format!("auto:{arun_id}"));
        let chat = db.create_thread_chat(
            &rec.id,
            "automation",
            &chat_title,
            &resolved.coordinator.agent,
            Some(format!("bot:{}", rec.slug)),
            Some(&eff_thread_key),
            None,
        )?;
        if let Some(rid) = &orch_run_id {
            let _ = db.set_run_origin_chat(rid, &chat.id);
        }
        db.update_automation_run_links(arun_id, Some(&chat.id), orch_run_id.as_deref())?;

        let omp_overlay = if resolved.coordinator.agent.eq_ignore_ascii_case("omp")
            && resolved.worker.agent.eq_ignore_ascii_case("omp")
        {
            hub.engine.write_omp_swarm_config_overlay(
                &rec.slug,
                arun_id,
                resolved.worker.model.as_deref(),
                resolved.worker.effort.as_deref(),
            )?
        } else {
            None
        };

        let (_, initial_prompt) = hub.engine.write_automation_prompt_file(
            rec,
            auto,
            arun_id,
            &chat.id,
            orch_run_id.as_deref(),
            &resolved,
            body,
        )?;

        // [omp-persistent:start]
        let omp_extension_file = if resolved.coordinator.agent.eq_ignore_ascii_case("omp") {
            let host = if rec.host_name == "local" {
                hub.engine.local_host_name()
            } else {
                rec.host_name.clone()
            };
            crate::omp_persistent::prepare_launch_extension(
                &hub.engine.paths,
                &format!("auto_{arun_id}"),
                &resolved.omp_persistent,
                crate::omp_persistent::OmpLaunchContext {
                    host: Some(host),
                    bot_slug: Some(rec.slug.clone()),
                    chat_id: Some(chat.id.clone()),
                    arun_id: Some(arun_id.to_string()),
                    run_id: orch_run_id.clone(),
                    linked_item_id: auto.linked_item_id,
                    auto_start: resolved.omp_persistent.is_auto_armed(),
                    objective: Some(body.to_string()),
                    verify_cwd: Some(run_cwd.clone()),
                    ..Default::default()
                },
            )
            .ok()
            .flatten()
        } else {
            None
        };
        // [omp-persistent:end]

        let overrides = LaunchOverrides {
            agent: Some(resolved.coordinator.agent.clone()),
            model: resolved.coordinator.model.clone(),
            effort: resolved.coordinator.effort.clone(),
            omp_config_file: omp_overlay,
            // [omp-persistent]
            omp_extension_file,
            skip_permissions: true,
            is_new_session: false,
            ..Default::default()
        };
        let host = if rec.host_name == "local" {
            hub.engine.local_host_name()
        } else {
            rec.host_name.clone()
        };
        if hub.has_bridge_subscriber() {
            let prep = hub.engine.prepare_open_chat_with_options(
                &rec.slug,
                Some(&chat.id),
                false,
                "automation",
                Some(&chat_title),
                Some(initial_prompt),
                false,
                overrides,
                Some(chat_title.clone()),
            )?;
            let pid_opt = hub.dispatch_prepared_chat(&host, prep)?;
            let tag = pid_opt
                .map(|p| format!("pane:{p}"))
                .unwrap_or_else(|| "gui_open".into());
            let _ = db.mark_mail_delivered(&mail.id, &tag, true);
            return Ok(());
        }

        let armed_mail = db
            .arm_mail_for_wake(
                &mail.id,
                Some(&chat.id),
                Some(&eff_thread_key),
                Some(&initial_prompt),
                WakeMode::Auto.as_str(),
            )?
            .unwrap_or_else(|| mail.clone());
        let _ = crate::headless::write_mail_file(
            &hub.engine.paths.bot_home(&rec.slug),
            &armed_mail,
        );
        let receipt = hub.deliver_bot_wake(WakeRequest {
            host,
            bot_slug: rec.slug.clone(),
            target_chat_id: Some(chat.id.clone()),
            thread_key: Some(eff_thread_key),
            title: Some(chat_title),
            mail_id: Some(armed_mail.id.clone()),
            mail_summary: Some(armed_mail),
            msg_type: "automation".into(),
            body: initial_prompt,
            policy: WakePolicy::AutoOpen,
            wake_mode: WakeMode::Auto,
            urgency: tern_bot_proto::MailUrgency::Normal,
            ack_on_push: true,
            hop_count: 0,
            timeout: Duration::from_secs(6),
        });
        return eval_automation_wake_receipt(&receipt);
    }

    // Legacy "home" mode: route through unified wake engine so remote hosts run headless 24/7
    // and UI failures are propagated instead of reported as phantom successes.
    let host = if rec.host_name == "local" {
        hub.engine.local_host_name()
    } else {
        rec.host_name.clone()
    };
    let eff_thread_key = auto
        .linked_item_id
        .map(|id| format!("item:{id}"))
        .unwrap_or_else(|| "home".into());
    let armed_mail = db
        .arm_mail_for_wake(
            &mail.id,
            rec.home_chat_id.as_deref(),
            Some(&eff_thread_key),
            Some(body),
            WakeMode::Auto.as_str(),
        )?
        .unwrap_or_else(|| mail.clone());
    let _ = crate::headless::write_mail_file(
        &hub.engine.paths.bot_home(&rec.slug),
        &armed_mail,
    );
    let receipt = hub.deliver_bot_wake(WakeRequest {
        host,
        bot_slug: rec.slug.clone(),
        target_chat_id: rec.home_chat_id.clone(),
        thread_key: Some(eff_thread_key),
        title: Some(auto.name.clone()),
        mail_id: Some(armed_mail.id.clone()),
        mail_summary: Some(armed_mail),
        msg_type: "automation".into(),
        body: body.to_string(),
        policy: WakePolicy::AutoOpen,
        wake_mode: WakeMode::Auto,
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(6),
    });
    eval_automation_wake_receipt(&receipt)
}

/// If the bot's chat pane is open in a Tern window, routes the message through the unified wake engine.
fn nudge_home_pane(hub: &Arc<Hub>, rec: &BotRecord, _new_chat: bool, _title: &str, body: &str) {
    let host = if rec.host_name == "local" {
        hub.engine.local_host_name()
    } else {
        rec.host_name.clone()
    };
    hub.notify_mail_change();
    let _ = hub.deliver_bot_wake(WakeRequest {
        host,
        bot_slug: rec.slug.clone(),
        target_chat_id: rec.home_chat_id.clone(),
        thread_key: Some("home".into()),
        title: None,
        mail_id: None,
        mail_summary: None,
        msg_type: "item".into(),
        body: body.to_string(),
        policy: WakePolicy::NudgeIfOpen,
        wake_mode: crate::hub::WakeMode::NudgeIfOpen,
        urgency: tern_bot_proto::MailUrgency::Normal,
        ack_on_push: true,
        hop_count: 0,
        timeout: Duration::from_secs(6),
    });
}

/// Check-backs on note-only Waiting items, at most once per `WAITING_CHECK_BACK_TICK_MS`.
const WAITING_CHECK_BACK_TICK_MS: i64 = 15 * 60 * 1000;

fn run_waiting_check_backs(hub: &Arc<Hub>, now: i64) {
    let Ok(checked) = hub.engine.db.run_waiting_check_backs(now) else {
        return;
    };
    for (slug, body) in checked {
        if let Ok(Some(rec)) = hub.engine.db.get_bot_by_slug(&slug) {
            nudge_home_pane(hub, &rec, false, "Item check-back", &body);
        }
    }
}

/// A failed (`failed_run`) or skipped attempt must not consume a one-shot automation: retry it
/// with backoff until it runs out of attempts or reaches its expiry.
fn retry_once_later(
    db: &Db,
    auto: &AutomationSummary,
    now: i64,
    failed_run: Option<&str>,
) -> Result<(), String> {
    // shortcut: manual failures count too since runs carry no trigger; add a column to exclude them.
    let earlier_failures = db
        .list_automation_runs(&auto.id, ONCE_MAX_FAILED_ATTEMPTS + 1)?
        .iter()
        .filter(|r| Some(r.id.as_str()) != failed_run)
        .take_while(|r| r.status == "failed")
        .count();
    let failures = earlier_failures + usize::from(failed_run.is_some());
    let next = now + ONCE_RETRY_DELAYS_MS[earlier_failures.min(ONCE_RETRY_DELAYS_MS.len() - 1)];
    if failures >= ONCE_MAX_FAILED_ATTEMPTS || auto.expires_at.is_some_and(|at| next > at) {
        db.mark_automation_ran(&auto.id, None, true)
    } else {
        db.mark_automation_ran(&auto.id, Some(next), false)
    }
}

pub fn trigger_event_automations(
    hub: &Arc<Hub>,
    state: &Arc<Mutex<SchedulerState>>,
    event_name: &str,
) {
    let Ok(list) = hub.engine.db.list_event_automations(event_name) else {
        return;
    };
    let now = now_unix_ms();
    for auto in list {
        {
            let mut st = state.lock().unwrap();
            let last = st.event_last_fired.get(&auto.id).copied().unwrap_or(0);
            if now - last < 10_000 {
                continue;
            }
            st.event_last_fired.insert(auto.id.clone(), now);
        }
        let h = Arc::clone(hub);
        let s = Arc::clone(state);
        std::thread::spawn(move || {
            let _ = execute_scheduled_automation(&h, &s, &auto);
        });
    }
}

pub fn spawn_scheduler_thread(hub: Arc<Hub>, state: Arc<Mutex<SchedulerState>>) {
    // Runs left `running` by a previous process can never finish and would block their automation.
    let _ = hub.engine.db.fail_stale_automation_runs();
    std::thread::Builder::new()
        .name("tern-bot-scheduler".into())
        .spawn(move || {
            let mut last_check_back = 0;
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let now = now_unix_ms();
                let _ = hub.engine.db.disable_expired_once_automations(now);
                if now - last_check_back >= WAITING_CHECK_BACK_TICK_MS {
                    last_check_back = now;
                    run_waiting_check_backs(&hub, now);
                }
                let Ok(due) = hub.engine.db.list_due_automations(now) else {
                    continue;
                };
                for auto in due {
                    // Check if host is healthy / bot is not paused (already checked in SQL).
                    let h = Arc::clone(&hub);
                    let s = Arc::clone(&state);
                    std::thread::spawn(move || {
                        let _ = execute_scheduled_automation(&h, &s, &auto);
                    });
                }
            }
        })
        .ok();
}
