use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tern_bot_proto::{AgentCatalogEntry, AgentModelOption};

pub const OMP_DEFAULT_EFFORTS: &[&str] = &[
    "off", "minimal", "low", "medium", "high", "xhigh", "max", "auto",
];
pub const AGY_DEFAULT_EFFORTS: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];

pub fn default_efforts_for_agent(agent: &str) -> Vec<String> {
    match agent.trim().to_ascii_lowercase().as_str() {
        "agy" | "antigravity" => AGY_DEFAULT_EFFORTS.iter().map(|s| (*s).to_string()).collect(),
        "omp" => OMP_DEFAULT_EFFORTS.iter().map(|s| (*s).to_string()).collect(),
        _ => vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
    }
}

pub fn fallback_agent_catalog() -> Vec<AgentCatalogEntry> {
    vec![
        AgentCatalogEntry {
            agent: "omp".into(),
            available: true,
            default_efforts: default_efforts_for_agent("omp"),
            models: vec![
                AgentModelOption {
                    id: "anthropic/claude-opus-4-6".into(),
                    label: "Claude Opus 4.6".into(),
                    provider: Some("anthropic".into()),
                    efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
                    recommended: true,
                },
                AgentModelOption {
                    id: "anthropic/claude-sonnet-4-6".into(),
                    label: "Claude Sonnet 4.6".into(),
                    provider: Some("anthropic".into()),
                    efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
                    recommended: true,
                },
            ],
        },
        AgentCatalogEntry {
            agent: "agy".into(),
            available: true,
            default_efforts: default_efforts_for_agent("agy"),
            models: vec![
                AgentModelOption {
                    id: "gemini-4-neon-xhigh".into(),
                    label: "Gemini 4 Neon (XHigh)".into(),
                    provider: Some("antigravity".into()),
                    efforts: default_efforts_for_agent("agy"),
                    recommended: true,
                },
                AgentModelOption {
                    id: "gemini-4-neon-high".into(),
                    label: "Gemini 4 Neon (High)".into(),
                    provider: Some("antigravity".into()),
                    efforts: default_efforts_for_agent("agy"),
                    recommended: true,
                },
                AgentModelOption {
                    id: "gemini-4-carbon-high".into(),
                    label: "Gemini 4 Carbon (High)".into(),
                    provider: Some("antigravity".into()),
                    efforts: default_efforts_for_agent("agy"),
                    recommended: true,
                },
                AgentModelOption {
                    id: "gemini-4-hydrogen-medium".into(),
                    label: "Gemini 4 Hydrogen (Medium)".into(),
                    provider: Some("antigravity".into()),
                    efforts: default_efforts_for_agent("agy"),
                    recommended: true,
                },
                AgentModelOption {
                    id: "gemini-pro-orchestrator-neon".into(),
                    label: "Orchestrator (Neon)".into(),
                    provider: Some("antigravity".into()),
                    efforts: default_efforts_for_agent("agy"),
                    recommended: true,
                },
            ],
        },
    ]
}

pub fn discover_agent_catalog() -> Vec<AgentCatalogEntry> {
    let omp_entry = discover_omp_catalog();
    let agy_entry = discover_agy_catalog();
    vec![omp_entry, agy_entry]
}

fn discover_omp_catalog() -> AgentCatalogEntry {
    let cfg_json = run_cli_capture("omp", &["config", "list", "--scope", "global", "--json"], 6000).ok();
    match run_cli_capture("omp", &["models", "--json"], 6000) {
        Ok(models_json) => {
            let mut entry = parse_omp_catalog(&models_json, cfg_json.as_deref());
            entry.available = true;
            if entry.models.is_empty() {
                if let Some(fb) = fallback_agent_catalog().into_iter().find(|e| e.agent == "omp") {
                    return fb;
                }
            }
            entry
        }
        Err(_) => {
            let mut fb = fallback_agent_catalog()
                .into_iter()
                .find(|e| e.agent == "omp")
                .unwrap();
            fb.available = false;
            fb
        }
    }
}

fn discover_agy_catalog() -> AgentCatalogEntry {
    match run_cli_capture("agy", &["models"], 6000) {
        Ok(stdout) => {
            let mut entry = parse_agy_models_output(&stdout);
            entry.available = true;
            if entry.models.is_empty() {
                if let Some(fb) = fallback_agent_catalog().into_iter().find(|e| e.agent == "agy") {
                    return fb;
                }
            }
            entry
        }
        Err(_) => {
            let mut fb = fallback_agent_catalog()
                .into_iter()
                .find(|e| e.agent == "agy")
                .unwrap();
            fb.available = false;
            fb
        }
    }
}

fn run_cli_capture(program: &str, args: &[&str], timeout_ms: u64) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {program} failed: {e}"))?;

    let mut stdout_pipe = child.stdout.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_string(&mut buf);
        }
        buf
    });
    let mut stderr_pipe = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_string(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{program} timed out after {timeout_ms}ms"));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => return Err(format!("wait {program} failed: {e}")),
        }
    };

    let stdout = stdout_thread.join().unwrap_or_default();
    let stderr = stderr_thread.join().unwrap_or_default();
    if !status.success() && stdout.trim().is_empty() {
        return Err(format!("{program} exited with {status}: {}", stderr.trim()));
    }
    if stdout.trim().is_empty() && !stderr.trim().is_empty() {
        Ok(stderr)
    } else {
        Ok(stdout)
    }
}

fn strip_thinking_suffix(selector: &str) -> &str {
    let trimmed = selector.trim();
    if let Some((head, tail)) = trimmed.rsplit_once(':') {
        let low = tail.to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "off" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "auto" | "persistent"
        ) {
            return head;
        }
    }
    trimmed
}

pub fn parse_omp_catalog(models_json: &str, config_json: Option<&str>) -> AgentCatalogEntry {
    let mut disabled_providers: HashSet<String> = HashSet::new();
    let mut role_models: HashMap<String, String> = HashMap::new();

    if let Some(cfg_raw) = config_json
        && let Ok(cfg) = serde_json::from_str::<Value>(cfg_raw)
    {
        if let Some(arr) = cfg
            .get("disabledProviders")
            .and_then(|v| v.get("value"))
            .and_then(Value::as_array)
        {
            for p in arr {
                if let Some(s) = p.as_str() {
                    disabled_providers.insert(s.trim().to_ascii_lowercase());
                }
            }
        }
        if let Some(roles) = cfg
            .get("modelRoles")
            .and_then(|v| v.get("value"))
            .and_then(Value::as_object)
        {
            for (role, val) in roles {
                if let Some(sel) = val.as_str() {
                    let clean = strip_thinking_suffix(sel).to_string();
                    role_models.entry(clean).or_insert_with(|| role.clone());
                }
            }
        }
    }

    let mut models = Vec::new();
    let mut seen_ids = HashSet::new();
    if let Ok(root) = serde_json::from_str::<Value>(models_json)
        && let Some(arr) = root.get("models").and_then(Value::as_array)
    {
        for m in arr {
            let kind = m.get("kind").and_then(Value::as_str).unwrap_or("chat");
            if kind != "chat" {
                continue;
            }
            let provider = m
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if let Some(p) = &provider
                && disabled_providers.contains(&p.to_ascii_lowercase())
            {
                continue;
            }
            let selector = m
                .get("selector")
                .and_then(Value::as_str)
                .or_else(|| m.get("id").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .to_string();
            if selector.is_empty() || !seen_ids.insert(selector.clone()) {
                continue;
            }
            let raw_name = m
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&selector)
                .to_string();
            let mut efforts: Vec<String> = m
                .get("thinking")
                .and_then(Value::as_array)
                .map(|tarr| {
                    tarr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if efforts.is_empty() {
                let reasoning = m.get("reasoning").and_then(Value::as_bool).unwrap_or(false);
                if reasoning {
                    efforts = vec!["low".into(), "medium".into(), "high".into()];
                }
            }
            let role_hint = role_models.get(&selector).cloned().or_else(|| {
                let id_only = m.get("id").and_then(Value::as_str)?;
                role_models.get(id_only).cloned()
            });
            let recommended = if role_hint.is_some() {
                true
            } else if role_models.is_empty() {
                let low = selector.to_ascii_lowercase();
                low.contains("claude-opus")
                    || low.contains("claude-sonnet")
                    || low.contains("deepseek-v")
                    || low.contains("gemini-4")
            } else {
                false
            };
            let label = match role_hint {
                Some(r) => format!("{raw_name} (@{r})"),
                None => raw_name,
            };
            models.push(AgentModelOption {
                id: selector,
                label,
                provider,
                efforts,
                recommended,
            });
        }
    }

    models.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.label.cmp(&b.label))
    });

    AgentCatalogEntry {
        agent: "omp".into(),
        available: !models.is_empty(),
        models,
        default_efforts: default_efforts_for_agent("omp"),
    }
}

pub fn parse_agy_models_output(stdout: &str) -> AgentCatalogEntry {
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((id_raw, label_raw)) = trimmed.split_once('\t') else {
            continue;
        };
        let id = id_raw.trim().to_string();
        let label = label_raw.trim().to_string();
        if id.is_empty() || label.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        models.push(AgentModelOption {
            id,
            label,
            provider: Some("antigravity".into()),
            efforts: default_efforts_for_agent("agy"),
            recommended: true,
        });
    }

    AgentCatalogEntry {
        agent: "agy".into(),
        available: !models.is_empty(),
        models,
        default_efforts: default_efforts_for_agent("agy"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_omp_models_and_config_roles() {
        let cfg = r#"{
            "disabledProviders": { "value": ["codex", "cursor"] },
            "modelRoles": {
                "value": {
                    "default": "magpie/auto/deepseek-v4.1-flash:max",
                    "good_worker": "anthropic/claude-sonnet-5-5:xhigh"
                }
            }
        }"#;
        let models = r#"{
            "models": [
                {
                    "provider": "cursor",
                    "kind": "chat",
                    "id": "composer-2.5",
                    "selector": "cursor/composer-2.5",
                    "name": "Composer 2.5",
                    "thinking": ["low", "high"]
                },
                {
                    "provider": "anthropic",
                    "kind": "chat",
                    "id": "claude-sonnet-5-5",
                    "selector": "anthropic/claude-sonnet-5-5",
                    "name": "Claude Sonnet 5.5",
                    "thinking": ["low", "medium", "high", "xhigh", "max"]
                },
                {
                    "provider": "magpie",
                    "kind": "chat",
                    "id": "auto/deepseek-v4.1-flash",
                    "selector": "magpie/auto/deepseek-v4.1-flash",
                    "name": "DeepSeek V4.1 Flash",
                    "thinking": ["low", "high", "max"]
                },
                {
                    "provider": "anthropic",
                    "kind": "embedding",
                    "id": "embed-1",
                    "selector": "anthropic/embed-1",
                    "name": "Embed"
                }
            ]
        }"#;

        let entry = parse_omp_catalog(models, Some(cfg));
        assert_eq!(entry.agent, "omp");
        assert!(entry.available);
        assert_eq!(entry.models.len(), 2);
        assert!(entry.models.iter().all(|m| m.recommended));
        let sonnet = entry
            .models
            .iter()
            .find(|m| m.id == "anthropic/claude-sonnet-5-5")
            .unwrap();
        assert!(sonnet.label.contains("@good_worker"));
        assert_eq!(sonnet.efforts, vec!["low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn parses_agy_models_tab_output() {
        let out = "Fetching available models...\n\
                   gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
                   gemini-4-hydrogen-medium\tGemini 4 Hydrogen (Medium)\n";
        let entry = parse_agy_models_output(out);
        assert_eq!(entry.agent, "agy");
        assert!(entry.available);
        assert_eq!(entry.models.len(), 2);
        assert_eq!(entry.models[0].id, "gemini-4-neon-xhigh");
        assert_eq!(entry.models[0].label, "Gemini 4 Neon (XHigh)");
        assert!(entry.models[0].efforts.contains(&"xhigh".to_string()));
    }
}
