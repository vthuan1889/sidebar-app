use std::collections::HashMap;
use std::path::Path;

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

pub fn build_launch_spec(
    bot: &BotRecord,
    chat: &BotChatSummary,
    home_dir: &Path,
    preamble_path: &Path,
    data_dir: &Path,
    initial_prompt: Option<String>,
) -> AgentLaunchSpec {
    let agent = BotAgent::from_str_lossy(&bot.agent);
    let cwd = home_dir.to_string_lossy().to_string();
    let preamble_str = preamble_path.to_string_lossy().to_string();

    let mut env = HashMap::new();
    env.insert("TERN_BOT_ID".into(), bot.id.clone());
    env.insert("TERN_BOT_SLUG".into(), bot.slug.clone());
    env.insert("TERN_BOT_HOST".into(), bot.host_name.clone());
    env.insert("TERN_BOT_ROLE".into(), bot.role.as_str().to_string());
    env.insert("TERN_BOT_HOME".into(), cwd.clone());
    env.insert("TERN_BOT_CHAT_ID".into(), chat.id.clone());
    env.insert("TERN_BOT_PREAMBLE_FILE".into(), preamble_str.clone());
    env.insert("TERN_BOT_DATA_DIR".into(), data_dir.to_string_lossy().to_string());

    let mut args = Vec::new();
    let model = bot.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    let effort = bot.effort.as_deref().map(str::trim).filter(|e| !e.is_empty());
    let (program, use_tern_native_agent) = match agent {
        BotAgent::Omp => {
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push(format!("--thinking={e}"));
            }
            ("omp".to_string(), true)
        }
        BotAgent::Agy => ("agy".to_string(), false),
        BotAgent::Claude => {
            args.push("--append-system-prompt-file".into());
            args.push(preamble_str);
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e.to_string());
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

pub fn build_worker_launch_spec(
    agent_str: &str,
    model: Option<&str>,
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
            if let Some(m) = model
                && !m.trim().is_empty()
            {
                args.push("--model".into());
                args.push(m.to_string());
            }
            ("omp".to_string(), execution_mode != "headless")
        }
        BotAgent::Agy => ("agy".to_string(), false),
        BotAgent::Claude => {
            args.push("--append-system-prompt-file".into());
            args.push(prompt_str);
            if let Some(m) = model
                && !m.trim().is_empty()
            {
                args.push("--model".into());
                args.push(m.to_string());
            }
            ("claude".to_string(), false)
        }
        BotAgent::Codex => {
            if let Some(m) = model
                && !m.trim().is_empty()
            {
                args.push("-m".into());
                args.push(m.to_string());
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
