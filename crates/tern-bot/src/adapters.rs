use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tern_bot_proto::{BotAgent, BotChatSummary};

use crate::db::bots::BotRecord;

#[derive(Clone, Debug)]
pub struct AgentLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: HashMap<String, String>,
    pub use_tern_native_agent: bool,
    pub initial_prompt: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LaunchOverrides {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub omp_config_file: Option<PathBuf>,
    // [omp-persistent]
    pub omp_extension_file: Option<PathBuf>,
    pub omp_mail_extension_file: Option<PathBuf>,
    pub staff_sandbox_extension_file: Option<PathBuf>,
    pub cwd_override: Option<PathBuf>,
    pub extra_env: HashMap<String, String>,
    pub skip_permissions: bool,
    pub is_new_session: bool,
}

pub fn supports_headless(agent: &BotAgent) -> bool {
    matches!(
        agent,
        BotAgent::Omp | BotAgent::Agy | BotAgent::Claude | BotAgent::Codex
    )
}

fn clean_opt(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

fn clean_effort(v: Option<&str>) -> Option<&str> {
    clean_opt(v).filter(|e| {
        !e.eq_ignore_ascii_case("auto")
            && !e.eq_ignore_ascii_case("default")
            && !e.eq_ignore_ascii_case("inherit")
    })
}

fn clean_prompt_arg(v: Option<&str>) -> Option<String> {
    let raw = v?.trim();
    if raw.is_empty() {
        return None;
    }
    let flat = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.is_empty() { None } else { Some(flat) }
}

pub fn build_launch_spec(
    bot: &BotRecord,
    chat: &BotChatSummary,
    home_dir: &Path,
    preamble_path: &Path,
    data_dir: &Path,
    initial_prompt: Option<String>,
) -> AgentLaunchSpec {
    build_launch_spec_with_overrides(
        bot,
        chat,
        home_dir,
        preamble_path,
        data_dir,
        initial_prompt,
        &LaunchOverrides::default(),
    )
}

pub fn build_launch_spec_with_overrides(
    bot: &BotRecord,
    chat: &BotChatSummary,
    home_dir: &Path,
    preamble_path: &Path,
    data_dir: &Path,
    initial_prompt: Option<String>,
    overrides: &LaunchOverrides,
) -> AgentLaunchSpec {
    let effective_agent_str = clean_opt(overrides.agent.as_deref())
        .or_else(|| clean_opt(Some(chat.agent.as_str())))
        .unwrap_or(&bot.agent);
    let agent = BotAgent::from_str_lossy(effective_agent_str);
    let cwd = overrides
        .cwd_override
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| home_dir.to_string_lossy().to_string());
    let preamble_str = preamble_path.to_string_lossy().to_string();

    let mut env = HashMap::new();
    env.insert("TERN_BOT_ID".into(), bot.id.clone());
    env.insert("TERN_BOT_SLUG".into(), bot.slug.clone());
    env.insert("TERN_BOT_HOST".into(), bot.host_name.clone());
    env.insert("TERN_BOT_ROLE".into(), bot.role.as_str().to_string());
    env.insert("TERN_BOT_HOME".into(), home_dir.to_string_lossy().to_string());
    env.insert("TERN_BOT_CHAT_ID".into(), chat.id.clone());
    env.insert("TERN_BOT_PREAMBLE_FILE".into(), preamble_str.clone());
    env.insert("TERN_BOT_DATA_DIR".into(), data_dir.to_string_lossy().to_string());
    if let Some(tk) = clean_opt(chat.thread_key.as_deref()) {
        env.insert("TERN_BOT_THREAD_KEY".into(), tk.to_string());
    }
    for (k, v) in &overrides.extra_env {
        env.insert(k.clone(), v.clone());
    }

    let same_agent = effective_agent_str.eq_ignore_ascii_case(&bot.agent);
    let model = clean_opt(overrides.model.as_deref())
        .or_else(|| if same_agent { clean_opt(bot.model.as_deref()) } else { None });
    let effort = clean_effort(overrides.effort.as_deref())
        .or_else(|| if same_agent { clean_effort(bot.effort.as_deref()) } else { None });

    let session_id = clean_opt(chat.provider_session_id.as_deref());
    let mut args = Vec::new();
    let (program, use_tern_native_agent) = match agent {
        BotAgent::Omp => {
            if let Some(sid) = session_id {
                args.push(format!("--session-id={sid}"));
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push(format!("--thinking={e}"));
            }
            if let Some(cfg) = &overrides.omp_config_file {
                args.push("--config".into());
                args.push(cfg.to_string_lossy().to_string());
            }
            // [omp-persistent:start]
            if let Some(ext) = &overrides.omp_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            // [omp-persistent:end]
            if let Some(ext) = &overrides.omp_mail_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            if let Some(ext) = &overrides.staff_sandbox_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            ("omp".to_string(), true)
        }
        BotAgent::Agy => {
            if let Some(sid) = session_id {
                args.push("--resume".into());
                args.push(sid.to_string());
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            args.push("--dangerously-skip-permissions".into());
            if let Some(prompt) = clean_prompt_arg(initial_prompt.as_deref()) {
                args.push("-i".into());
                args.push(prompt);
            }
            ("agy".to_string(), false)
        }
        BotAgent::Claude => {
            args.push("--append-system-prompt-file".into());
            args.push(preamble_str);
            if let Some(sid) = session_id {
                if overrides.is_new_session {
                    args.push("--session-id".into());
                } else {
                    args.push("--resume".into());
                }
                args.push(sid.to_string());
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            if let Some(prompt) = clean_prompt_arg(initial_prompt.as_deref()) {
                args.push(prompt);
            }
            ("claude".to_string(), false)
        }
        BotAgent::Codex => {
            if session_id.is_some() {
                args.push("resume".into());
            }
            if let Some(m) = model {
                args.push("-m".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("-c".into());
                args.push(format!("model_reasoning_effort={e}"));
            }
            if let Some(sid) = session_id {
                args.push(sid.to_string());
            }
            if let Some(prompt) = clean_prompt_arg(initial_prompt.as_deref()) {
                args.push(prompt);
            }
            ("codex".to_string(), false)
        }
        BotAgent::Opencode => ("opencode".to_string(), false),
        BotAgent::Hermes => ("hermes".to_string(), false),
        BotAgent::Custom(cmd) => (cmd, false),
    };

    AgentLaunchSpec {
        program,
        args,
        cwd,
        env,
        use_tern_native_agent,
        initial_prompt,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_headless_launch_spec(
    bot: &BotRecord,
    chat: &BotChatSummary,
    home_dir: &Path,
    preamble_path: &Path,
    data_dir: &Path,
    prompt: &str,
    is_new_session: bool,
    overrides: &LaunchOverrides,
) -> Result<AgentLaunchSpec, String> {
    let effective_agent_str = clean_opt(overrides.agent.as_deref())
        .or_else(|| clean_opt(Some(chat.agent.as_str())))
        .unwrap_or(&bot.agent);
    let agent = BotAgent::from_str_lossy(effective_agent_str);
    if !supports_headless(&agent) {
        return Err(format!(
            "headless_unsupported: agent '{}' does not support headless turns",
            agent.as_str()
        ));
    }

    let cwd = overrides
        .cwd_override
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| home_dir.to_string_lossy().to_string());
    let preamble_str = preamble_path.to_string_lossy().to_string();

    let mut env = HashMap::new();
    env.insert("TERN_BOT_ID".into(), bot.id.clone());
    env.insert("TERN_BOT_SLUG".into(), bot.slug.clone());
    env.insert("TERN_BOT_HOST".into(), bot.host_name.clone());
    env.insert("TERN_BOT_ROLE".into(), bot.role.as_str().to_string());
    env.insert("TERN_BOT_HOME".into(), home_dir.to_string_lossy().to_string());
    env.insert("TERN_BOT_CHAT_ID".into(), chat.id.clone());
    env.insert("TERN_BOT_PREAMBLE_FILE".into(), preamble_str.clone());
    env.insert("TERN_BOT_DATA_DIR".into(), data_dir.to_string_lossy().to_string());
    if let Some(tk) = clean_opt(chat.thread_key.as_deref()) {
        env.insert("TERN_BOT_THREAD_KEY".into(), tk.to_string());
    }
    for (k, v) in &overrides.extra_env {
        env.insert(k.clone(), v.clone());
    }

    let same_agent = effective_agent_str.eq_ignore_ascii_case(&bot.agent);
    let model = clean_opt(overrides.model.as_deref())
        .or_else(|| if same_agent { clean_opt(bot.model.as_deref()) } else { None });
    let effort = clean_effort(overrides.effort.as_deref())
        .or_else(|| if same_agent { clean_effort(bot.effort.as_deref()) } else { None });
    let session_id = clean_opt(chat.provider_session_id.as_deref());

    let mut args = Vec::new();
    let program = match agent {
        BotAgent::Omp => {
            args.push("-p".into());
            args.push("--mode=json".into());
            if let Some(sid) = session_id {
                args.push(format!("--session-id={sid}"));
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push(format!("--thinking={e}"));
            }
            if let Some(cfg) = &overrides.omp_config_file {
                args.push("--config".into());
                args.push(cfg.to_string_lossy().to_string());
            }
            // [omp-persistent:start]
            if let Some(ext) = &overrides.omp_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            // [omp-persistent:end]
            if let Some(ext) = &overrides.staff_sandbox_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            args.push(prompt.to_string());
            "omp".to_string()
        }
        BotAgent::Agy => {
            args.push("--output-format".into());
            args.push("json".into());
            args.push("--dangerously-skip-permissions".into());
            if let Some(sid) = session_id {
                args.push("--resume".into());
                args.push(sid.to_string());
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            args.push(format!("-p={prompt}"));
            "agy".to_string()
        }
        BotAgent::Claude => {
            args.push("-p".into());
            args.push("--output-format".into());
            args.push("json".into());
            args.push("--dangerously-skip-permissions".into());
            args.push("--append-system-prompt-file".into());
            args.push(preamble_str);
            if let Some(sid) = session_id {
                if is_new_session {
                    args.push("--session-id".into());
                } else {
                    args.push("--resume".into());
                }
                args.push(sid.to_string());
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            args.push(prompt.to_string());
            "claude".to_string()
        }
        BotAgent::Codex => {
            args.push("exec".into());
            if session_id.is_some() {
                args.push("resume".into());
            }
            args.push("--json".into());
            args.push("--dangerously-bypass-approvals-and-sandbox".into());
            args.push("--skip-git-repo-check".into());
            if let Some(m) = model {
                args.push("-m".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("-c".into());
                args.push(format!("model_reasoning_effort={e}"));
            }
            if let Some(sid) = session_id {
                args.push(sid.to_string());
            }
            args.push(prompt.to_string());
            "codex".to_string()
        }
        _ => unreachable!(),
    };

    Ok(AgentLaunchSpec {
        program,
        args,
        cwd,
        env,
        use_tern_native_agent: false,
        initial_prompt: Some(prompt.to_string()),
    })
}

/// Builds an interactive agent launch spec meant to run inside a hidden Tern daemon pane (`hl:<slug>`).
/// Unlike `build_headless_launch_spec` (print-mode, stdin=null), this starts the real interactive UI
/// with unattended auto-approve flags so the user can live-promote the pane without restarting it.
#[allow(clippy::too_many_arguments)]
pub fn build_tern_headless_launch_spec(
    bot: &BotRecord,
    chat: &BotChatSummary,
    home_dir: &Path,
    preamble_path: &Path,
    data_dir: &Path,
    prompt: &str,
    is_new_session: bool,
    overrides: &LaunchOverrides,
) -> Result<AgentLaunchSpec, String> {
    let effective_agent_str = clean_opt(overrides.agent.as_deref())
        .or_else(|| clean_opt(Some(chat.agent.as_str())))
        .unwrap_or(&bot.agent);
    let agent = BotAgent::from_str_lossy(effective_agent_str);
    if !supports_headless(&agent) {
        return Err(format!(
            "headless_unsupported: agent '{}' does not support headless turns",
            agent.as_str()
        ));
    }

    let cwd = overrides
        .cwd_override
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| home_dir.to_string_lossy().to_string());
    let preamble_str = preamble_path.to_string_lossy().to_string();

    let mut env = HashMap::new();
    env.insert("TERN_BOT_ID".into(), bot.id.clone());
    env.insert("TERN_BOT_SLUG".into(), bot.slug.clone());
    env.insert("TERN_BOT_HOST".into(), bot.host_name.clone());
    env.insert("TERN_BOT_ROLE".into(), bot.role.as_str().to_string());
    env.insert("TERN_BOT_HOME".into(), home_dir.to_string_lossy().to_string());
    env.insert("TERN_BOT_CHAT_ID".into(), chat.id.clone());
    env.insert("TERN_BOT_PREAMBLE_FILE".into(), preamble_str.clone());
    env.insert("TERN_BOT_DATA_DIR".into(), data_dir.to_string_lossy().to_string());
    if let Some(tk) = clean_opt(chat.thread_key.as_deref()) {
        env.insert("TERN_BOT_THREAD_KEY".into(), tk.to_string());
    }
    for (k, v) in &overrides.extra_env {
        env.insert(k.clone(), v.clone());
    }

    let same_agent = effective_agent_str.eq_ignore_ascii_case(&bot.agent);
    let model = clean_opt(overrides.model.as_deref())
        .or_else(|| if same_agent { clean_opt(bot.model.as_deref()) } else { None });
    let effort = clean_effort(overrides.effort.as_deref())
        .or_else(|| if same_agent { clean_effort(bot.effort.as_deref()) } else { None });
    let session_id = clean_opt(chat.provider_session_id.as_deref());
    let flat_prompt = clean_prompt_arg(Some(prompt)).unwrap_or_default();

    let mut args = Vec::new();
    let (program, use_tern_native_agent) = match agent {
        BotAgent::Omp => {
            if let Some(sid) = session_id {
                args.push(format!("--session-id={sid}"));
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push(format!("--thinking={e}"));
            }
            if let Some(cfg) = &overrides.omp_config_file {
                args.push("--config".into());
                args.push(cfg.to_string_lossy().to_string());
            }
            // [omp-persistent:start]
            if let Some(ext) = &overrides.omp_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            // [omp-persistent:end]
            if let Some(ext) = &overrides.staff_sandbox_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            if !flat_prompt.is_empty() {
                args.push(flat_prompt.clone());
            }
            ("omp".to_string(), true)
        }
        BotAgent::Agy => {
            if let Some(sid) = session_id {
                args.push("--resume".into());
                args.push(sid.to_string());
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            args.push("--dangerously-skip-permissions".into());
            if !flat_prompt.is_empty() {
                args.push("-i".into());
                args.push(flat_prompt.clone());
            }
            ("agy".to_string(), false)
        }
        BotAgent::Claude => {
            args.push("--dangerously-skip-permissions".into());
            args.push("--append-system-prompt-file".into());
            args.push(preamble_str);
            if let Some(sid) = session_id {
                if is_new_session {
                    args.push("--session-id".into());
                } else {
                    args.push("--resume".into());
                }
                args.push(sid.to_string());
            }
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            if !flat_prompt.is_empty() {
                args.push(flat_prompt.clone());
            }
            ("claude".to_string(), false)
        }
        BotAgent::Codex => {
            if session_id.is_some() {
                args.push("resume".into());
            }
            args.push("--dangerously-bypass-approvals-and-sandbox".into());
            if let Some(m) = model {
                args.push("-m".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("-c".into());
                args.push(format!("model_reasoning_effort={e}"));
            }
            if let Some(sid) = session_id {
                args.push(sid.to_string());
            }
            if !flat_prompt.is_empty() {
                args.push(flat_prompt.clone());
            }
            ("codex".to_string(), false)
        }
        _ => unreachable!(),
    };

    Ok(AgentLaunchSpec {
        program,
        args,
        cwd,
        env,
        use_tern_native_agent,
        initial_prompt: (!flat_prompt.is_empty()).then_some(flat_prompt),
    })
}

#[allow(clippy::too_many_arguments)]
pub fn build_worker_launch_spec(
    agent_str: &str,
    model: Option<&str>,
    effort: Option<&str>,
    omp_config_file: Option<&Path>,
    // [omp-persistent]
    omp_extension_file: Option<&Path>,
    cwd: &Path,
    prompt_file: &Path,
    data_dir: &Path,
    run_id: &str,
    task_id: &str,
    dispatch_id: &str,
    execution_mode: &str,
    initial_prompt: Option<String>,
) -> AgentLaunchSpec {
    let agent = BotAgent::from_str_lossy(agent_str);
    let cwd_str = cwd.to_string_lossy().to_string();
    let prompt_str = prompt_file.to_string_lossy().to_string();
    let model = clean_opt(model);
    let effort = clean_effort(effort);

    let mut env = HashMap::new();
    env.insert("TERN_BOT_RUN_ID".into(), run_id.to_string());
    env.insert("TERN_BOT_TASK_ID".into(), task_id.to_string());
    env.insert("TERN_BOT_DISPATCH_ID".into(), dispatch_id.to_string());
    env.insert("TERN_BOT_MAILBOX".into(), format!("dispatch:{dispatch_id}"));
    env.insert("TERN_BOT_PROMPT_FILE".into(), prompt_str.clone());
    env.insert("TERN_BOT_DATA_DIR".into(), data_dir.to_string_lossy().to_string());

    let mut args = Vec::new();
    let (program, use_tern_native_agent) = match agent {
        BotAgent::Omp => {
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push(format!("--thinking={e}"));
            }
            if let Some(cfg) = omp_config_file {
                args.push("--config".into());
                args.push(cfg.to_string_lossy().to_string());
            }
            // [omp-persistent:start]
            if let Some(ext) = omp_extension_file {
                args.push("--extension".into());
                args.push(ext.to_string_lossy().to_string());
            }
            // [omp-persistent:end]
            ("omp".to_string(), execution_mode != "headless")
        }
        BotAgent::Agy => {
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            args.push("--dangerously-skip-permissions".into());
            if let Some(prompt) = clean_prompt_arg(initial_prompt.as_deref()) {
                args.push("-i".into());
                args.push(prompt);
            }
            ("agy".to_string(), false)
        }
        BotAgent::Claude => {
            args.push("--append-system-prompt-file".into());
            args.push(prompt_str);
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
            }
            if let Some(prompt) = clean_prompt_arg(initial_prompt.as_deref()) {
                args.push(prompt);
            }
            ("claude".to_string(), false)
        }
        BotAgent::Codex => {
            if let Some(m) = model {
                args.push("-m".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("-c".into());
                args.push(format!("model_reasoning_effort={e}"));
            }
            if let Some(prompt) = clean_prompt_arg(initial_prompt.as_deref()) {
                args.push(prompt);
            }
            ("codex".to_string(), false)
        }
        BotAgent::Opencode => ("opencode".to_string(), false),
        BotAgent::Hermes => ("hermes".to_string(), false),
        BotAgent::Custom(cmd) => (cmd, false),
    };

    AgentLaunchSpec {
        program,
        args,
        cwd: cwd_str,
        env,
        use_tern_native_agent,
        initial_prompt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_bot_proto::{AutomationExecConfig, BotRole};

    fn sample_bot(agent: &str, model: Option<&str>, effort: Option<&str>) -> BotRecord {
        BotRecord {
            id: "bot_1".into(),
            slug: "orch".into(),
            name: "Orch".into(),
            host_name: "local".into(),
            agent: agent.into(),
            model: model.map(ToString::to_string),
            effort: effort.map(ToString::to_string),
            automation_config: AutomationExecConfig::default(),
            role: BotRole::Orchestrator,
            purpose: "Orchestrate".into(),
            paused: false,
            default_cwd: None,
            working_dirs: Vec::new(),
            avatar_color: "#58a6ff".into(),
            home_chat_id: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn sample_chat(agent: &str) -> BotChatSummary {
        BotChatSummary {
            id: "chat_1".into(),
            bot_id: "bot_1".into(),
            kind: "automation".into(),
            title: "Auto".into(),
            tern_session_name: Some("bot:orch".into()),
            tern_pane_id: None,
            provider_session_id: None,
            thread_key: None,
            agent: agent.into(),
            status: "open".into(),
            last_ask: None,
            last_answer: None,
            updated_at: 0,
            ..Default::default()
        }
    }

    #[test]
    fn launch_spec_supports_omp_and_agy_with_model_effort_and_skip_permissions() {
        let bot = sample_bot("omp", Some("base-model"), Some("low"));
        let chat = sample_chat("agy");

        // Switch from omp bot to agy coordinator: must NOT leak base-model/low!
        let agy_spec = build_launch_spec_with_overrides(
            &bot,
            &chat,
            Path::new("/tmp/bot"),
            Path::new("/tmp/bot/runtime/preamble.md"),
            Path::new("/tmp/data"),
            Some("Read '/tmp/prompt.md' and execute.".into()),
            &LaunchOverrides {
                agent: Some("agy".into()),
                model: Some("gemini-4-neon-xhigh".into()),
                effort: Some("xhigh".into()),
                omp_config_file: None,
                // [omp-persistent]
                omp_extension_file: None,
                skip_permissions: true,
                is_new_session: false,
                ..Default::default()
            },
        );
        assert_eq!(agy_spec.program, "agy");
        assert!(!agy_spec.use_tern_native_agent);
        assert_eq!(
            agy_spec.args,
            vec![
                "--model",
                "gemini-4-neon-xhigh",
                "--effort",
                "xhigh",
                "--dangerously-skip-permissions",
                "-i",
                "Read '/tmp/prompt.md' and execute.",
            ]
        );

        let omp_spec = build_launch_spec_with_overrides(
            &bot,
            &sample_chat("omp"),
            Path::new("/tmp/bot"),
            Path::new("/tmp/bot/runtime/preamble.md"),
            Path::new("/tmp/data"),
            Some("Read '/tmp/prompt.md'".into()),
            &LaunchOverrides {
                agent: Some("omp".into()),
                model: Some("anthropic/claude-opus-4-6".into()),
                effort: Some("high".into()),
                omp_config_file: Some(PathBuf::from("/tmp/omp-overlay.yml")),
                // [omp-persistent]
                omp_extension_file: Some(PathBuf::from("/tmp/omp-persistent.ts")),
                skip_permissions: true,
                is_new_session: false,
                ..Default::default()
            },
        );
        assert_eq!(omp_spec.program, "omp");
        assert!(omp_spec.use_tern_native_agent);
        assert_eq!(
            omp_spec.args,
            vec![
                "--model",
                "anthropic/claude-opus-4-6",
                "--thinking=high",
                "--config",
                "/tmp/omp-overlay.yml",
                // [omp-persistent:start]
                "--extension",
                "/tmp/omp-persistent.ts",
                // [omp-persistent:end]
            ]
        );
    }

    #[test]
    fn worker_launch_spec_passes_model_effort_and_flags() {
        let omp_worker = build_worker_launch_spec(
            "omp",
            Some("deepseek-v4.1-flash"),
            Some("medium"),
            None,
            // [omp-persistent]
            Some(Path::new("/tmp/omp-worker.ts")),
            Path::new("/repo"),
            Path::new("/tmp/p.md"),
            Path::new("/tmp/data"),
            "run_1",
            "tsk_1",
            "dsp_1",
            "tern_pane",
            Some("Read '/tmp/p.md'".into()),
        );
        assert_eq!(omp_worker.program, "omp");
        assert!(omp_worker.use_tern_native_agent);
        assert_eq!(
            omp_worker.args,
            vec![
                "--model",
                "deepseek-v4.1-flash",
                "--thinking=medium",
                // [omp-persistent:start]
                "--extension",
                "/tmp/omp-worker.ts",
                // [omp-persistent:end]
            ]
        );

        let agy_worker = build_worker_launch_spec(
            "agy",
            Some("gemini-4-hydrogen-medium"),
            Some("medium"),
            None,
            // [omp-persistent]
            Some(Path::new("/tmp/should-be-ignored.ts")),
            Path::new("/repo"),
            Path::new("/tmp/p.md"),
            Path::new("/tmp/data"),
            "run_1",
            "tsk_1",
            "dsp_1",
            "tern_pane",
            Some("Read '/tmp/p.md'".into()),
        );
        assert_eq!(agy_worker.program, "agy");
        assert!(!agy_worker.use_tern_native_agent);
        assert_eq!(
            agy_worker.args,
            vec![
                "--model",
                "gemini-4-hydrogen-medium",
                "--effort",
                "medium",
                "--dangerously-skip-permissions",
                "-i",
                "Read '/tmp/p.md'",
            ]
        );

        let claude_chat = build_launch_spec_with_overrides(
            &sample_bot("claude", Some("sonnet"), Some("high")),
            &sample_chat("claude"),
            Path::new("/tmp/bot"),
            Path::new("/tmp/bot/runtime/preamble.md"),
            Path::new("/tmp/data"),
            Some("Line one\nLine two".into()),
            &LaunchOverrides::default(),
        );
        assert_eq!(claude_chat.program, "claude");
        assert_eq!(
            claude_chat.args,
            vec![
                "--append-system-prompt-file",
                "/tmp/bot/runtime/preamble.md",
                "--model",
                "sonnet",
                "--effort",
                "high",
                "Line one Line two",
            ]
        );

        let codex_worker = build_worker_launch_spec(
            "codex",
            Some("o3"),
            Some("medium"),
            None,
            // [omp-persistent]
            Some(Path::new("/tmp/should-be-ignored.ts")),
            Path::new("/repo"),
            Path::new("/tmp/p.md"),
            Path::new("/tmp/data"),
            "run_1",
            "tsk_1",
            "dsp_1",
            "tern_pane",
            Some("Check build\nRun tests".into()),
        );
        assert_eq!(codex_worker.program, "codex");
        assert_eq!(
            codex_worker.args,
            vec![
                "-m",
                "o3",
                "-c",
                "model_reasoning_effort=medium",
                "Check build Run tests",
            ]
        );
    }

    #[test]
    fn agy_launch_spec_always_includes_skip_permissions_by_default() {
        let minimal_agy = build_launch_spec(
            &sample_bot("agy", None, None),
            &sample_chat("agy"),
            Path::new("/tmp/bot"),
            Path::new("/tmp/bot/runtime/preamble.md"),
            Path::new("/tmp/data"),
            None,
        );
        assert_eq!(minimal_agy.program, "agy");
        assert!(!minimal_agy.use_tern_native_agent);
        assert_eq!(minimal_agy.args, vec!["--dangerously-skip-permissions"]);

        let full_agy = build_launch_spec(
            &sample_bot("agy", Some("gemini-4-neon-xhigh"), Some("xhigh")),
            &sample_chat("agy"),
            Path::new("/tmp/bot"),
            Path::new("/tmp/bot/runtime/preamble.md"),
            Path::new("/tmp/data"),
            Some("Hello\nworld".into()),
        );
        assert_eq!(full_agy.program, "agy");
        assert!(!full_agy.use_tern_native_agent);
        assert_eq!(
            full_agy.args,
            vec![
                "--model",
                "gemini-4-neon-xhigh",
                "--effort",
                "xhigh",
                "--dangerously-skip-permissions",
                "-i",
                "Hello world",
            ]
        );

        for agent in ["omp", "claude", "codex"] {
            let spec = build_launch_spec(
                &sample_bot(agent, None, None),
                &sample_chat(agent),
                Path::new("/tmp/bot"),
                Path::new("/tmp/bot/runtime/preamble.md"),
                Path::new("/tmp/data"),
                None,
            );
            assert!(
                !spec.args.iter().any(|a| a == "--dangerously-skip-permissions"),
                "agent {agent} must not receive --dangerously-skip-permissions"
            );
        }
    }

    #[test]
    fn gui_and_headless_resume_specs_for_all_four_agents() {
        let home = Path::new("/tmp/bot");
        let pre = Path::new("/tmp/bot/runtime/preamble.md");
        let data = Path::new("/tmp/data");
        let sid = "11111111-2222-3333-4444-555555555555";

        // OMP: GUI new/resume + headless new/resume
        let omp_bot = sample_bot("omp", Some("m1"), Some("low"));
        let mut omp_chat = sample_chat("omp");
        omp_chat.provider_session_id = Some(sid.into());
        let omp_gui = build_launch_spec(&omp_bot, &omp_chat, home, pre, data, None);
        assert_eq!(omp_gui.args[0], format!("--session-id={sid}"));
        let omp_hl = build_headless_launch_spec(&omp_bot, &omp_chat, home, pre, data, "ping", true, &LaunchOverrides::default()).unwrap();
        assert_eq!(omp_hl.program, "omp");
        assert_eq!(omp_hl.args[..3], ["-p", "--mode=json", &format!("--session-id={sid}")]);
        assert_eq!(omp_hl.args.last().map(String::as_str), Some("ping"));

        // AGY: GUI resume + headless new/resume
        let agy_bot = sample_bot("agy", Some("g1"), Some("high"));
        let mut agy_chat = sample_chat("agy");
        let agy_hl_new = build_headless_launch_spec(&agy_bot, &agy_chat, home, pre, data, "hello", true, &LaunchOverrides::default()).unwrap();
        assert_eq!(agy_hl_new.args[..3], ["--output-format", "json", "--dangerously-skip-permissions"]);
        assert!(!agy_hl_new.args.iter().any(|a| a == "-p"));
        assert!(!agy_hl_new.args.iter().any(|a| a == "--resume"));
        assert_eq!(agy_hl_new.args.last().map(String::as_str), Some("-p=hello"));
        agy_chat.provider_session_id = Some("conv-abc-123".into());
        let agy_gui = build_launch_spec(&agy_bot, &agy_chat, home, pre, data, Some("hi".into()));
        assert_eq!(agy_gui.args[..2], ["--resume", "conv-abc-123"]);
        let agy_hl_res = build_headless_launch_spec(&agy_bot, &agy_chat, home, pre, data, "hi2", false, &LaunchOverrides::default()).unwrap();
        let resume_pos = agy_hl_res.args.windows(2).position(|w| w == ["--resume", "conv-abc-123"]).unwrap();
        assert!(resume_pos + 1 < agy_hl_res.args.len() - 1);
        assert_eq!(agy_hl_res.args.last().map(String::as_str), Some("-p=hi2"));

        // CLAUDE: GUI new/resume + headless new/resume
        let cl_bot = sample_bot("claude", Some("sonnet"), Some("medium"));
        let mut cl_chat = sample_chat("claude");
        cl_chat.provider_session_id = Some(sid.into());
        let cl_gui_new = build_launch_spec_with_overrides(&cl_bot, &cl_chat, home, pre, data, None, &LaunchOverrides { is_new_session: true, ..Default::default() });
        assert!(cl_gui_new.args.windows(2).any(|w| w == ["--session-id", sid]));
        let cl_gui_res = build_launch_spec(&cl_bot, &cl_chat, home, pre, data, None);
        assert!(cl_gui_res.args.windows(2).any(|w| w == ["--resume", sid]));
        let cl_hl_new = build_headless_launch_spec(&cl_bot, &cl_chat, home, pre, data, "p", true, &LaunchOverrides::default()).unwrap();
        assert!(cl_hl_new.args.windows(2).any(|w| w == ["--session-id", sid]));
        let cl_hl_res = build_headless_launch_spec(&cl_bot, &cl_chat, home, pre, data, "p", false, &LaunchOverrides::default()).unwrap();
        assert!(cl_hl_res.args.windows(2).any(|w| w == ["--resume", sid]));

        // CODEX: GUI resume + headless new/resume
        let cx_bot = sample_bot("codex", Some("o3"), Some("high"));
        let mut cx_chat = sample_chat("codex");
        let cx_hl_new = build_headless_launch_spec(&cx_bot, &cx_chat, home, pre, data, "go", true, &LaunchOverrides::default()).unwrap();
        assert_eq!(cx_hl_new.args[..4], ["exec", "--json", "--dangerously-bypass-approvals-and-sandbox", "--skip-git-repo-check"]);
        assert_eq!(cx_hl_new.args.last().map(String::as_str), Some("go"));
        cx_chat.provider_session_id = Some(sid.into());
        let cx_gui_res = build_launch_spec(&cx_bot, &cx_chat, home, pre, data, Some("cont".into()));
        assert_eq!(cx_gui_res.args[0], "resume");
        assert_eq!(cx_gui_res.args[cx_gui_res.args.len() - 2..], [sid, "cont"]);
        let cx_hl_res = build_headless_launch_spec(&cx_bot, &cx_chat, home, pre, data, "cont", false, &LaunchOverrides::default()).unwrap();
        assert_eq!(cx_hl_res.args[..5], ["exec", "resume", "--json", "--dangerously-bypass-approvals-and-sandbox", "--skip-git-repo-check"]);
        let cx_m_pos = cx_hl_res.args.iter().position(|a| a == "-m").unwrap();
        let cx_c_pos = cx_hl_res.args.iter().position(|a| a == "-c").unwrap();
        let cx_sid_pos = cx_hl_res.args.iter().position(|a| a == sid).unwrap();
        assert!(cx_m_pos < cx_sid_pos && cx_c_pos < cx_sid_pos);
        assert_eq!(cx_hl_res.args[cx_hl_res.args.len() - 2..], [sid, "cont"]);

        // Unsupported agent returns headless_unsupported.
        assert!(!supports_headless(&BotAgent::Opencode));
        assert!(build_headless_launch_spec(&sample_bot("opencode", None, None), &sample_chat("opencode"), home, pre, data, "x", true, &LaunchOverrides::default()).unwrap_err().starts_with("headless_unsupported"));
    }

    #[test]
    fn headless_cli_flag_contracts_prevent_option_swallowing() {
        let home = Path::new("/tmp/bot");
        let pre = Path::new("/tmp/bot/runtime/preamble.md");
        let data = Path::new("/tmp/data");
        let sid = "11111111-2222-3333-4444-555555555555";

        for tricky_prompt in ["--output-format json", "- bullet item", "hello world"] {
            let agy_spec = build_headless_launch_spec(
                &sample_bot("agy", Some("g1"), Some("low")),
                &sample_chat("agy"),
                home,
                pre,
                data,
                tricky_prompt,
                true,
                &LaunchOverrides::default(),
            )
            .unwrap();
            assert!(!agy_spec.args.iter().any(|a| a == "-p"), "agy must never emit bare -p: {:?}", agy_spec.args);
            assert_eq!(
                agy_spec.args.last().map(String::as_str),
                Some(format!("-p={tricky_prompt}").as_str()),
                "agy prompt must be attached via -p=<prompt> at end: {:?}",
                agy_spec.args
            );
        }

        let mut cx_chat = sample_chat("codex");
        for resume in [false, true] {
            cx_chat.provider_session_id = resume.then(|| sid.to_string());
            let cx_spec = build_headless_launch_spec(
                &sample_bot("codex", Some("o3"), Some("medium")),
                &cx_chat,
                home,
                pre,
                data,
                "do work",
                !resume,
                &LaunchOverrides::default(),
            )
            .unwrap();
            assert!(
                cx_spec.args.iter().any(|a| a == "--skip-git-repo-check"),
                "codex headless must pass --skip-git-repo-check: {:?}",
                cx_spec.args
            );
            let prompt_pos = cx_spec.args.len() - 1;
            let opt_limit = if resume { prompt_pos - 1 } else { prompt_pos };
            assert_eq!(cx_spec.args[prompt_pos], "do work");
            for (idx, arg) in cx_spec.args.iter().enumerate() {
                if arg.starts_with('-') {
                    assert!(idx < opt_limit, "codex option '{arg}' must appear before session_id/prompt: {:?}", cx_spec.args);
                }
            }
        }

        let omp_spec = build_headless_launch_spec(
            &sample_bot("omp", Some("m1"), Some("low")),
            &sample_chat("omp"),
            home,
            pre,
            data,
            "omp task",
            true,
            &LaunchOverrides::default(),
        )
        .unwrap();
        assert_eq!(omp_spec.args[..2], ["-p", "--mode=json"]);
        assert_eq!(omp_spec.args.last().map(String::as_str), Some("omp task"));

        let cl_spec = build_headless_launch_spec(
            &sample_bot("claude", Some("sonnet"), Some("low")),
            &sample_chat("claude"),
            home,
            pre,
            data,
            "claude task",
            true,
            &LaunchOverrides::default(),
        )
        .unwrap();
        assert_eq!(cl_spec.args[..3], ["-p", "--output-format", "json"]);
        assert_eq!(cl_spec.args.last().map(String::as_str), Some("claude task"));
    }

    fn resolve_cli_for_test(program: &str) -> Option<PathBuf> {
        let path_env = std::env::var_os("PATH")?;
        #[cfg(windows)]
        let exts: Vec<String> = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        for dir in std::env::split_paths(&path_env) {
            #[cfg(windows)]
            {
                for ext in &exts {
                    let cand = dir.join(format!("{program}{ext}"));
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let cand = dir.join(program);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    }

    fn help_mentions_flag(help: &str, flag: &str) -> bool {
        if help.contains(flag) {
            return true;
        }
        // Claude's --help abbreviates --append-system-prompt-file as --append-system-prompt[-file].
        if flag == "--append-system-prompt-file" && help.contains("--append-system-prompt[-file]") {
            return true;
        }
        false
    }

    #[test]
    fn installed_agent_clis_recognize_all_emitted_flags() {
        let home = Path::new("/tmp/bot");
        let pre = Path::new("/tmp/bot/runtime/preamble.md");
        let data = Path::new("/tmp/data");
        let sid = "11111111-2222-3333-4444-555555555555";

        let cases: &[(&str, bool, &[&str])] = &[
            ("agy", false, &["--help"]),
            ("omp", false, &["--help"]),
            ("claude", false, &["--help"]),
            ("codex", false, &["exec", "--help"]),
            ("codex", true, &["exec", "resume", "--help"]),
        ];

        for &(agent, resume, help_args) in cases {
            let Some(bin) = resolve_cli_for_test(agent) else {
                continue;
            };
            let mut cmd = {
                #[cfg(windows)]
                {
                    let ext = bin
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if ext == "cmd" || ext == "bat" {
                        let mut c = std::process::Command::new("cmd.exe");
                        c.arg("/C").arg(&bin);
                        c
                    } else {
                        std::process::Command::new(&bin)
                    }
                }
                #[cfg(not(windows))]
                {
                    std::process::Command::new(&bin)
                }
            };
            let out = match cmd.args(help_args).output() {
                Ok(o) => o,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => panic!("failed to run {agent} {help_args:?}: {e}"),
            };
            let help = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let mut chat = sample_chat(agent);
            if resume {
                chat.provider_session_id = Some(sid.into());
            }
            let spec = build_headless_launch_spec(
                &sample_bot(agent, Some("test-model"), Some("low")),
                &chat,
                home,
                pre,
                data,
                "ping",
                !resume,
                &LaunchOverrides::default(),
            )
            .unwrap();
            for arg in &spec.args {
                if !arg.starts_with("--") {
                    continue;
                }
                let flag = arg.split('=').next().unwrap_or(arg);
                assert!(
                    help_mentions_flag(&help, flag),
                    "{agent} {help_args:?} does not mention emitted flag '{flag}' (full args: {:?})",
                    spec.args
                );
            }
        }
    }
}

