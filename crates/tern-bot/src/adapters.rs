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
    pub skip_permissions: bool,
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
    let effective_agent_str = clean_opt(overrides.agent.as_deref()).unwrap_or(&bot.agent);
    let agent = BotAgent::from_str_lossy(effective_agent_str);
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

    let same_agent = effective_agent_str.eq_ignore_ascii_case(&bot.agent);
    let model = clean_opt(overrides.model.as_deref())
        .or_else(|| if same_agent { clean_opt(bot.model.as_deref()) } else { None });
    let effort = clean_effort(overrides.effort.as_deref())
        .or_else(|| if same_agent { clean_effort(bot.effort.as_deref()) } else { None });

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
            ("omp".to_string(), true)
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
            args.push(preamble_str);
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
        cwd,
        env,
        use_tern_native_agent,
        initial_prompt,
    }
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
            agent: agent.into(),
            status: "open".into(),
            last_ask: None,
            last_answer: None,
            updated_at: 0,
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
}

