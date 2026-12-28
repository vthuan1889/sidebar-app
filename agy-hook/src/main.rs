use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value, json};
use tern_agy_hook::{
    AgyConvState, AgyPaneHookState, default_app_data_dir, default_sessions_dir,
    default_shim_base_dir, default_state_dir, is_valid_conversation_id, now_ms,
    read_annotation_title, save_pane_session, strip_verbatim_prefix, user_home_dir,
    write_file_atomic,
};

const HOOK_KEY: &str = "tern-sidebar-agy";

enum Mode {
    Event {
        event: String,
        state_dir: Option<PathBuf>,
    },
    InstallHooks {
        hooks_file: Option<PathBuf>,
        state_dir: Option<PathBuf>,
    },
}

fn parse_args(args: &[String]) -> Result<Mode, String> {
    let mut event: Option<String> = None;
    let mut state_dir: Option<PathBuf> = None;
    let mut hooks_file: Option<PathBuf> = None;
    let mut install_hooks = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--event" if i + 1 < args.len() => {
                event = Some(args[i + 1].clone());
                i += 2;
            }
            "--state-dir" if i + 1 < args.len() => {
                state_dir = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--hooks-file" if i + 1 < args.len() => {
                hooks_file = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--install-hooks" => {
                install_hooks = true;
                i += 1;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    if install_hooks {
        Ok(Mode::InstallHooks {
            hooks_file,
            state_dir,
        })
    } else if let Some(ev) = event {
        Ok(Mode::Event {
            event: ev,
            state_dir,
        })
    } else {
        Ok(Mode::Event {
            event: env::var("ANTIGRAVITY_HOOK_EVENT").unwrap_or_default(),
            state_dir,
        })
    }
}

fn default_hooks_file() -> Option<PathBuf> {
    user_home_dir().map(|h| h.join(".gemini").join("config").join("hooks.json"))
}

fn emit_hook_stdout(event: &str) {
    let out = match event {
        "Stop" => "{\"decision\":\"\"}\n",
        _ => "{}\n",
    };
    let mut handle = io::stdout().lock();
    let _ = handle.write_all(out.as_bytes());
    let _ = handle.flush();
}

fn read_stdin_json_value() -> Value {
    let stdin = io::stdin();
    let limited = stdin.lock().take(1_048_576);
    let reader = BufReader::new(limited);
    let mut de = serde_json::Deserializer::from_reader(reader).into_iter::<Value>();
    match de.next() {
        Some(Ok(v)) if v.is_object() => v,
        _ => Value::Object(Map::new()),
    }
}

fn non_empty_string(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn clean_user_input(raw: Option<String>) -> Option<String> {
    let text = raw?;
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let mut out = String::new();
            for (idx, ch) in trimmed.chars().enumerate() {
                if idx >= 200 {
                    break;
                }
                out.push(ch);
            }
            if !out.is_empty() {
                return Some(out);
            }
        }
    }
    None
}

fn is_safe_conv_segment(s: &str) -> bool {
    !s.is_empty() && !s.contains('/') && !s.contains('\\') && !s.contains("..")
}

fn parse_pbtxt_quoted_field(content: &str, field_name: &str) -> Vec<String> {
    let mut results = Vec::new();
    let bytes = content.as_bytes();
    let fname = field_name.as_bytes();
    if fname.is_empty() || bytes.len() <= fname.len() {
        return results;
    }
    let mut i = 0usize;
    while i + fname.len() < bytes.len() {
        let at_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_boundary && &bytes[i..i + fname.len()] == fname {
            let mut j = i + fname.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b':' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    let mut raw_out: Vec<u8> = Vec::new();
                    while j < bytes.len() {
                        let b = bytes[j];
                        if b == b'"' {
                            let s = String::from_utf8_lossy(&raw_out).trim().to_string();
                            if !s.is_empty() {
                                results.push(s);
                            }
                            j += 1;
                            break;
                        }
                        if b == b'\\' && j + 1 < bytes.len() {
                            j += 1;
                            raw_out.push(bytes[j]);
                            j += 1;
                        } else {
                            raw_out.push(b);
                            j += 1;
                        }
                    }
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
    results
}

fn is_side_question_of(
    app_data_dir: Option<&Path>,
    primary_cid: &str,
    candidate_cid: &str,
) -> bool {
    let Some(dir) = app_data_dir else {
        return false;
    };
    if !is_safe_conv_segment(primary_cid) || !is_safe_conv_segment(candidate_cid) {
        return false;
    }
    let path = dir.join("annotations").join(format!("{primary_cid}.pbtxt"));
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    parse_pbtxt_quoted_field(&content, "side_question_cascade_ids")
        .iter()
        .any(|id| id == candidate_cid)
}

fn compute_next_state(
    pane: u64,
    event: &str,
    payload: &Value,
    env_conv_id: Option<String>,
    app_data_dir: Option<&Path>,
    prev: Option<&AgyPaneHookState>,
    timestamp_ms: u64,
) -> AgyPaneHookState {
    let incoming_conv_id = non_empty_string(payload.get("conversationId")).or(env_conv_id);
    let payload_root_id = non_empty_string(payload.get("rootConversationId"))
        .or_else(|| non_empty_string(payload.get("root_conversation_id")));
    let root_differs = match (&incoming_conv_id, &payload_root_id) {
        (Some(cur), Some(root)) => cur != root,
        _ => false,
    };
    let prev_primary_cid = prev.and_then(|p| p.conversation_id.clone());

    let mut conversations: BTreeMap<String, AgyConvState> = BTreeMap::new();
    if let Some(p) = prev {
        if !p.conversations.is_empty() {
            conversations = p.conversations.clone();
        } else if let Some(ref old_cid) = p.conversation_id
            && !p.state.is_empty()
        {
            conversations.insert(
                old_cid.clone(),
                AgyConvState {
                    state: if p.state == "working" {
                        "working".to_string()
                    } else {
                        "idle".to_string()
                    },
                    event: p.event.clone(),
                    waiting_kind: None,
                    waiting_prompt: None,
                    waiting_options: None,
                    is_side_or_child: false,
                    updated_ms: p.updated_ms,
                },
            );
        }
    }

    let has_child_marker = non_empty_string(payload.get("parentConversationId"))
        .or_else(|| non_empty_string(payload.get("parent_conversation_id")))
        .is_some()
        || json_truthy(payload.get("isSubagent"))
        || json_truthy(payload.get("isBtw"))
        || json_truthy(payload.get("isSideQuestion"));

    let is_side_or_child = match (&incoming_conv_id, &prev_primary_cid) {
        (Some(cur), Some(old)) if cur != old => {
            let prev_marked_side = event != "SessionStart"
                && conversations.get(cur).is_some_and(|c| c.is_side_or_child);
            let is_side_ann = is_side_question_of(app_data_dir, old, cur);
            let primary_active = conversations
                .get(old)
                .is_some_and(|c| c.state == "working");
            prev_marked_side
                || is_side_ann
                || has_child_marker
                || root_differs
                || (event != "SessionStart" && primary_active)
        }
        _ => has_child_marker || root_differs,
    };

    let primary_cid: Option<String> = if root_differs {
        payload_root_id.clone()
    } else if is_side_or_child {
        prev_primary_cid.clone().or_else(|| incoming_conv_id.clone())
    } else {
        incoming_conv_id.clone().or_else(|| prev_primary_cid.clone())
    };
    let same_primary = match (&primary_cid, &prev_primary_cid) {
        (Some(cur), Some(old)) => cur == old,
        _ => false,
    };

    // If switching root conversations, prune old idle root entries
    // while keeping any still-working subagent entries.
    if !is_side_or_child && !same_primary && let Some(ref old_cid) = prev_primary_cid {
        conversations.retain(|cid, c| cid != old_cid && c.state == "working");
    }

    let mut title = primary_cid
        .as_deref()
        .and_then(|cid| read_annotation_title(app_data_dir, cid));
    if title.is_none() && same_primary {
        title = prev.and_then(|p| p.title.clone());
    }

    let mut last_user_input = if is_side_or_child {
        None
    } else {
        clean_user_input(non_empty_string(payload.get("lastUserInput")))
    };
    if last_user_input.is_none() && same_primary {
        last_user_input = prev.and_then(|p| p.last_user_input.clone());
    }

    let mut cwd = if is_side_or_child {
        None
    } else {
        non_empty_string(payload.get("cwd")).or_else(|| {
            payload
                .get("workspacePaths")
                .and_then(|w| w.as_array())
                .and_then(|arr| arr.first())
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
    };
    if cwd.is_none() && same_primary {
        cwd = prev.and_then(|p| p.cwd.clone());
    }

    let conv_key = incoming_conv_id
        .clone()
        .or_else(|| primary_cid.clone())
        .unwrap_or_else(|| "_default".to_string());
    let prev_conv = conversations.get(&conv_key).cloned();
    let prev_state = prev_conv.as_ref().map(|c| c.state.as_str()).unwrap_or("");
    let conv_state = match event {
        "SessionStart" => "idle".to_string(),
        "PreInvocation" | "PostInvocation" => "working".to_string(),
        "Stop" => {
            let fully_idle = payload
                .get("fullyIdle")
                .or_else(|| payload.get("fully_idle"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if !fully_idle {
                "working".to_string()
            } else {
                "idle".to_string()
            }
        }
        _ => {
            if prev_state == "working" {
                "working".to_string()
            } else {
                "idle".to_string()
            }
        }
    };

    conversations.insert(
        conv_key.clone(),
        AgyConvState {
            state: conv_state,
            event: event.to_string(),
            waiting_kind: None,
            waiting_prompt: None,
            waiting_options: None,
            is_side_or_child,
            updated_ms: timestamp_ms,
        },
    );

    let primary_key = primary_cid.as_deref().unwrap_or("_default");
    conversations.retain(|cid, c| cid == primary_key || c.state == "working");
    while conversations.len() > 16 {
        let evict_key = conversations
            .iter()
            .filter(|(cid, _)| cid.as_str() != primary_key)
            .min_by_key(|(_, c)| c.updated_ms)
            .map(|(cid, _)| cid.clone());
        match evict_key {
            Some(k) => {
                conversations.remove(&k);
            }
            None => break,
        }
    }

    let state = if conversations.values().any(|c| c.state == "working") {
        "working".to_string()
    } else {
        "idle".to_string()
    };

    AgyPaneHookState {
        pane,
        conversation_id: primary_cid,
        title,
        last_user_input,
        cwd,
        event: event.to_string(),
        state,
        waiting_kind: None,
        waiting_prompt: None,
        waiting_options: None,
        app_data_dir: app_data_dir.map(|p| p.to_string_lossy().into_owned()),
        updated_ms: timestamp_ms,
        conversations,
    }
}

fn json_truthy(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}

fn resolve_durable_session_conv_id(
    payload: &Value,
    env_conv_id: Option<&str>,
    env_root_conv_id: Option<&str>,
) -> Option<String> {
    let payload_conv_id = non_empty_string(payload.get("conversationId"))
        .filter(|s| is_valid_conversation_id(s));
    let payload_root_id = non_empty_string(payload.get("rootConversationId"))
        .or_else(|| non_empty_string(payload.get("root_conversation_id")))
        .filter(|s| is_valid_conversation_id(s));
    let env_conv = env_conv_id
        .map(str::trim)
        .filter(|s| is_valid_conversation_id(s))
        .map(ToString::to_string);
    let env_root = env_root_conv_id
        .map(str::trim)
        .filter(|s| is_valid_conversation_id(s))
        .map(ToString::to_string);

    let has_parent = non_empty_string(payload.get("parentConversationId"))
        .or_else(|| non_empty_string(payload.get("parent_conversation_id")))
        .is_some();
    let is_subagent_flag = json_truthy(payload.get("isSubagent"))
        || json_truthy(payload.get("isBtw"))
        || json_truthy(payload.get("isSideQuestion"));
    let differs_from_env_root = match (&env_root, &payload_conv_id) {
        (Some(root), Some(cur)) => root != cur,
        _ => false,
    };
    let differs_from_payload_root = match (&payload_root_id, &payload_conv_id) {
        (Some(root), Some(cur)) => root != cur,
        _ => false,
    };

    if has_parent || is_subagent_flag || differs_from_env_root || differs_from_payload_root {
        return payload_root_id.or(env_root);
    }

    payload_conv_id.or(env_conv).or(env_root)
}

fn run_event_mode(cli_event: &str, state_dir_opt: Option<PathBuf>) {
    let pane_id = env::var("TERN_PANE")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&id| id > 0);

    let Some(pane) = pane_id else {
        emit_hook_stdout(cli_event);
        return;
    };

    let payload = read_stdin_json_value();
    let effective_event = if !cli_event.is_empty() {
        cli_event.to_string()
    } else {
        non_empty_string(payload.get("hookEventName")).unwrap_or_else(|| "PreInvocation".to_string())
    };

    let timestamp_ms = now_ms();
    let sessions_dir = if let Some(ref sd) = state_dir_opt {
        sd.parent().map(|p| p.join("agy-sessions"))
    } else {
        default_sessions_dir()
    };

    if let Some(state_dir) = state_dir_opt.or_else(default_state_dir) {
        let state_path = state_dir.join(format!("{pane}.json"));
        let prev = fs::read_to_string(&state_path)
            .ok()
            .and_then(|txt| serde_json::from_str::<AgyPaneHookState>(&txt).ok());
        let env_conv_id = env::var("ANTIGRAVITY_CONVERSATION_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let env_root_conv_id = env::var("ANTIGRAVITY_ROOT_CONVERSATION_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let app_data_dir = default_app_data_dir();
        let next = compute_next_state(
            pane,
            &effective_event,
            &payload,
            env_conv_id.clone(),
            app_data_dir.as_deref(),
            prev.as_ref(),
            timestamp_ms,
        );
        if let Ok(encoded) = serde_json::to_vec(&next) {
            let _ = write_file_atomic(&state_path, &encoded);
        }

        if let Some(durable_cid) = resolve_durable_session_conv_id(
            &payload,
            env_conv_id.as_deref(),
            env_root_conv_id.as_deref(),
        ) && let Some(ref sdir) = sessions_dir
        {
            let durable_title = if next.conversation_id.as_deref() == Some(durable_cid.as_str()) {
                next.title.clone()
            } else {
                read_annotation_title(app_data_dir.as_deref(), &durable_cid)
            };
            let _ = save_pane_session(
                sdir,
                pane,
                &durable_cid,
                durable_title,
                next.cwd.clone(),
                "hook",
                timestamp_ms,
            );
        }
    }

    emit_hook_stdout(&effective_event);
}

fn quote_shell_arg_windows(s: &str) -> String {
    if s.contains(' ') || s.contains('\t') {
        format!("\"{s}\"")
    } else {
        s.to_string()
    }
}

fn quote_shell_arg_posix(s: &str) -> String {
    let escaped = s.replace('\'', "'\"'\"'");
    format!("'{escaped}'")
}

fn build_hook_command(exe_path: &str, event: &str, state_dir: Option<&Path>) -> String {
    let state_arg = state_dir
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    if cfg!(windows) {
        let exe_ref = quote_shell_arg_windows(exe_path);
        let state_flag = if state_arg.is_empty() {
            String::new()
        } else {
            format!(" --state-dir {}", quote_shell_arg_windows(&state_arg))
        };
        let fallback_stmt = match event {
            "Stop" => r#"echo {"decision":""}"#,
            _ => "echo {}",
        };
        format!(
            "C:\\WINDOWS\\System32\\cmd.exe /d /v:off /c \"if exist {exe_ref} ({exe_ref} --event {event}{state_flag} 2>nul || {fallback_stmt}) else ({fallback_stmt})\""
        )
    } else {
        let exe_ref = quote_shell_arg_posix(exe_path);
        let state_flag = if state_arg.is_empty() {
            String::new()
        } else {
            format!(" --state-dir {}", quote_shell_arg_posix(&state_arg))
        };
        let fallback_stmt = match event {
            "Stop" => r#"printf '{"decision":""}\n'"#,
            _ => r#"printf '{}\n'"#,
        };
        format!(
            "if [ -x {exe_ref} ]; then {exe_ref} --event {event}{state_flag} 2>/dev/null || {fallback_stmt}; else {fallback_stmt}; fi"
        )
    }
}

fn build_hook_spec(exe_path: &str, state_dir: Option<&Path>) -> Value {
    let flat = |event: &str| {
        json!([
            {
                "type": "command",
                "command": build_hook_command(exe_path, event, state_dir),
                "timeout": 10
            }
        ])
    };
    json!({
        "SessionStart": flat("SessionStart"),
        "PreInvocation": flat("PreInvocation"),
        "PostInvocation": flat("PostInvocation"),
        "Stop": flat("Stop")
    })
}

fn merge_hooks_config(mut root: Value, exe_path: &str, state_dir: Option<&Path>) -> Value {
    if !root.is_object() {
        root = Value::Object(Map::new());
    }
    if let Some(obj) = root.as_object_mut() {
        obj.insert(HOOK_KEY.to_string(), build_hook_spec(exe_path, state_dir));
    }
    root
}

fn run_install_hooks(hooks_file_opt: Option<PathBuf>, state_dir_opt: Option<PathBuf>) -> i32 {
    let Some(hooks_file) = hooks_file_opt.or_else(default_hooks_file) else {
        eprintln!("tern-agy-hook: cannot resolve hooks.json path");
        return 1;
    };
    let Ok(raw_exe) = env::current_exe() else {
        eprintln!("tern-agy-hook: cannot resolve current executable path");
        return 1;
    };
    let exe_canon = fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
    let exe_str = strip_verbatim_prefix(&exe_canon);

    let root = if hooks_file.exists() {
        let content = match fs::read_to_string(&hooks_file) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("tern-agy-hook: failed reading {}: {e}", hooks_file.display());
                return 1;
            }
        };
        let bak_path = PathBuf::from(format!("{}.tern-sidebar.bak", hooks_file.display()));
        if let Err(e) = fs::write(&bak_path, content.as_bytes()) {
            eprintln!(
                "tern-agy-hook: failed writing backup {}: {e}",
                bak_path.display()
            );
            return 1;
        }
        match serde_json::from_str::<Value>(&content) {
            Ok(v) if v.is_object() => v,
            Ok(_) => {
                eprintln!("tern-agy-hook: {} root must be a JSON object", hooks_file.display());
                return 1;
            }
            Err(e) => {
                eprintln!("tern-agy-hook: invalid JSON in {}: {e}", hooks_file.display());
                return 1;
            }
        }
    } else {
        Value::Object(Map::new())
    };

    let merged = merge_hooks_config(root, &exe_str, state_dir_opt.as_deref());
    let Ok(pretty) = serde_json::to_string_pretty(&merged) else {
        eprintln!("tern-agy-hook: failed serializing hooks.json");
        return 1;
    };
    let mut bytes = pretty.into_bytes();
    bytes.push(b'\n');

    if let Err(e) = write_file_atomic(&hooks_file, &bytes) {
        eprintln!("tern-agy-hook: failed writing {}: {e}", hooks_file.display());
        return 1;
    }

    let shim_name = if cfg!(windows) {
        "tern-agy-shim.exe"
    } else {
        "tern-agy-shim"
    };
    if let Some(shim_exe) = exe_canon
        .parent()
        .map(|p| p.join(shim_name))
        .filter(|p| p.is_file())
        && let Some(shim_base) = state_dir_opt
            .as_deref()
            .and_then(|sd| sd.parent().map(|p| p.join("agy-shim")))
            .or_else(default_shim_base_dir)
    {
        let _ = Command::new(shim_exe)
            .arg("--sync-shim")
            .arg(shim_base)
            .status();
    }

    println!(
        "Installed '{}' hook block into {} (exe: {})",
        HOOK_KEY,
        hooks_file.display(),
        exe_str
    );
    0
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(Mode::Event { event, state_dir }) => {
            run_event_mode(&event, state_dir);
        }
        Ok(Mode::InstallHooks {
            hooks_file,
            state_dir,
        }) => {
            let code = run_install_hooks(hooks_file, state_dir);
            std::process::exit(code);
        }
        Err(err) => {
            eprintln!("tern-agy-hook: {err}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tern_agy_hook::{AgyPaneSessionRecord, parse_pbtxt_title};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!(
            "tern_agy_hook_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_pbtxt_title_ascii_and_utf8() {
        let sample = "title:\"Kế Hoạch KKAgent Hỗ Trợ Website\"  plan_execute:true\n";
        assert_eq!(
            parse_pbtxt_title(sample).as_deref(),
            Some("Kế Hoạch KKAgent Hỗ Trợ Website")
        );

        let ascii = "  title: \"Sidebar AI Agent Tab Title\"  ";
        assert_eq!(
            parse_pbtxt_title(ascii).as_deref(),
            Some("Sidebar AI Agent Tab Title")
        );
    }

    #[test]
    fn parse_pbtxt_title_escapes_and_octal() {
        let escaped = r#"title:"Fix \"quote\" \\ path \303\252"  plan_execute:true"#;
        assert_eq!(
            parse_pbtxt_title(escaped).as_deref(),
            Some("Fix \"quote\" \\ path ê")
        );
        assert_eq!(parse_pbtxt_title("plan_execute:true"), None);
        assert_eq!(parse_pbtxt_title("title:\"\"  plan_execute:true"), None);
    }

    #[test]
    fn state_transitions_and_conv_switch() {
        let s0 = compute_next_state(
            42,
            "SessionStart",
            &json!({
                "conversationId": "conv-1",
                "cwd": "D:\\Dev\\app"
            }),
            None,
            None,
            None,
            100,
        );
        assert_eq!(s0.state, "idle");
        assert_eq!(s0.waiting_kind, None);
        assert_eq!(s0.conversation_id.as_deref(), Some("conv-1"));

        let s1 = compute_next_state(
            42,
            "PreInvocation",
            &json!({
                "conversationId": "conv-1",
                "lastUserInput": "/plan Fix tab title\nline 2"
            }),
            None,
            None,
            Some(&s0),
            200,
        );
        assert_eq!(s1.state, "working");
        assert_eq!(s1.last_user_input.as_deref(), Some("/plan Fix tab title"));
        assert_eq!(s1.cwd.as_deref(), Some("D:\\Dev\\app"));

        let mut s1_with_title = s1.clone();
        s1_with_title.title = Some("Fix Tab Title".to_string());

        let s2 = compute_next_state(
            42,
            "PreToolUse",
            &json!({
                "conversationId": "conv-1",
                "toolCall": { "name": "ask_question" }
            }),
            None,
            None,
            Some(&s1_with_title),
            300,
        );
        assert_eq!(s2.state, "working");
        assert_eq!(s2.waiting_kind, None);
        assert_eq!(s2.title.as_deref(), Some("Fix Tab Title"));

        let s3 = compute_next_state(
            42,
            "PostToolUse",
            &json!({
                "conversationId": "conv-1",
                "toolCall": { "name": "ask_question" }
            }),
            None,
            None,
            Some(&s2),
            400,
        );
        assert_eq!(s3.state, "working");
        assert_eq!(s3.waiting_kind, None);

        let s4 = compute_next_state(
            42,
            "Stop",
            &json!({ "conversationId": "conv-1" }),
            None,
            None,
            Some(&s3),
            500,
        );
        assert_eq!(s4.state, "idle");
        assert_eq!(s4.title.as_deref(), Some("Fix Tab Title"));

        let s5 = compute_next_state(
            42,
            "PreInvocation",
            &json!({
                "conversationId": "conv-2",
                "lastUserInput": "New topic"
            }),
            None,
            None,
            Some(&s4),
            600,
        );
        assert_eq!(s5.conversation_id.as_deref(), Some("conv-2"));
        assert_eq!(s5.title, None);
        assert_eq!(s5.last_user_input.as_deref(), Some("New topic"));
        assert_eq!(s5.state, "working");
    }

    #[test]
    fn stop_stays_working_while_background_tasks_run() {
        let pre = compute_next_state(
            43,
            "PreInvocation",
            &json!({ "conversationId": "conv-bg" }),
            None,
            None,
            None,
            100,
        );
        assert_eq!(pre.state, "working");

        let stop_bg = compute_next_state(
            43,
            "Stop",
            &json!({
                "conversationId": "conv-bg",
                "terminationReason": "NO_TOOL_CALL",
                "fullyIdle": false
            }),
            None,
            None,
            Some(&pre),
            200,
        );
        assert_eq!(stop_bg.state, "working");

        let stop_done = compute_next_state(
            43,
            "Stop",
            &json!({
                "conversationId": "conv-bg",
                "terminationReason": "NO_TOOL_CALL",
                "fullyIdle": true
            }),
            None,
            None,
            Some(&stop_bg),
            300,
        );
        assert_eq!(stop_done.state, "idle");

        let stop_legacy = compute_next_state(
            43,
            "Stop",
            &json!({
                "conversationId": "conv-bg",
                "terminationReason": "NO_TOOL_CALL"
            }),
            None,
            None,
            Some(&pre),
            400,
        );
        assert_eq!(stop_legacy.state, "idle");
    }

    #[test]
    fn merge_hooks_config_preserves_existing_and_is_idempotent() {
        let initial = json!({
            "orca-status": {
                "PreInvocation": [
                    { "type": "command", "command": "orca.cmd", "timeout": 30 }
                ],
                "Stop": [
                    { "type": "command", "command": "orca-stop.cmd", "timeout": 30 }
                ]
            }
        });
        let once = merge_hooks_config(initial.clone(), "C:\\bin\\tern-agy-hook.exe", None);
        assert_eq!(once["orca-status"], initial["orca-status"]);
        assert!(once[HOOK_KEY]["SessionStart"].is_array());
        assert!(once[HOOK_KEY]["PreInvocation"].is_array());
        assert!(once[HOOK_KEY]["PostInvocation"].is_array());
        assert!(once[HOOK_KEY].get("PreToolUse").is_none());
        assert!(once[HOOK_KEY].get("PostToolUse").is_none());
        assert!(once[HOOK_KEY]["Stop"].is_array());

        let twice = merge_hooks_config(once.clone(), "C:\\bin\\tern-agy-hook.exe", None);
        assert_eq!(once, twice);
    }

    #[test]
    fn multi_conversation_subagent_and_btw_do_not_clobber_working_or_title() {
        let dir = unique_temp_dir("multi_conv");
        let main_cid = "11111111-aaaa-1111-1111-111111111111";
        let sub_cid = "22222222-bbbb-2222-2222-222222222222";
        let btw_cid = "33333333-cccc-3333-3333-333333333333";

        fs::create_dir_all(dir.join("annotations")).unwrap();
        fs::write(
            dir.join("annotations").join(format!("{main_cid}.pbtxt")),
            format!(
                "title:\"Main Feature Work\" side_question_cascade_ids:\"{btw_cid}\" plan_execute:true\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("annotations").join(format!("{sub_cid}.pbtxt")),
            "title:\"Subagent Helper\"\n",
        )
        .unwrap();

        // Main conversation starts working.
        let s0 = compute_next_state(
            55,
            "PreInvocation",
            &json!({ "conversationId": main_cid, "lastUserInput": "Build feature" }),
            None,
            Some(&dir),
            None,
            100,
        );
        assert_eq!(s0.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(s0.title.as_deref(), Some("Main Feature Work"));
        assert_eq!(s0.state, "working");

        // Subagent starts in same pane and remains working.
        let s1 = compute_next_state(
            55,
            "PreInvocation",
            &json!({ "conversationId": sub_cid }),
            None,
            Some(&dir),
            Some(&s0),
            150,
        );
        assert_eq!(s1.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(s1.title.as_deref(), Some("Main Feature Work"));
        assert_eq!(s1.state, "working");
        assert_eq!(s1.waiting_kind, None);

        // Main conversation fires Stop while subagent is still working -> pane stays working!
        let s2 = compute_next_state(
            55,
            "Stop",
            &json!({ "conversationId": main_cid }),
            None,
            Some(&dir),
            Some(&s1),
            250,
        );
        assert_eq!(s2.state, "working");
        assert_eq!(s2.waiting_kind, None);

        // /btw side question runs and finishes while subagent is working -> must NOT clobber title/state.
        let s3 = compute_next_state(
            55,
            "PreInvocation",
            &json!({ "conversationId": btw_cid }),
            None,
            Some(&dir),
            Some(&s2),
            300,
        );
        let s4 = compute_next_state(
            55,
            "Stop",
            &json!({ "conversationId": btw_cid }),
            None,
            Some(&dir),
            Some(&s3),
            350,
        );
        assert_eq!(s4.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(s4.title.as_deref(), Some("Main Feature Work"));
        assert_eq!(s4.state, "working");

        // Subagent completes -> pane returns to idle.
        let s5 = compute_next_state(
            55,
            "Stop",
            &json!({ "conversationId": sub_cid }),
            None,
            Some(&dir),
            Some(&s4),
            450,
        );
        assert_eq!(s5.state, "idle");
        assert_eq!(s5.conversation_id.as_deref(), Some(main_cid));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_root_conversation_id_keeps_main_primary_when_idle() {
        let main_cid = "aaaaaaaa-1111-4111-8111-111111111111";
        let sub_cid = "bbbbbbbb-2222-4222-8222-222222222222";

        let main_pre = compute_next_state(
            56,
            "PreInvocation",
            &json!({ "conversationId": main_cid }),
            None,
            None,
            None,
            100,
        );
        assert_eq!(main_pre.state, "working");
        assert_eq!(main_pre.conversation_id.as_deref(), Some(main_cid));

        let main_stop = compute_next_state(
            56,
            "Stop",
            &json!({ "conversationId": main_cid, "terminationReason": "NO_TOOL_CALL" }),
            None,
            None,
            Some(&main_pre),
            200,
        );
        assert_eq!(main_stop.state, "idle");

        // Subagent payload carries only rootConversationId (no parent/isSubagent marker).
        let sub_pre = compute_next_state(
            56,
            "PreInvocation",
            &json!({
                "conversationId": sub_cid,
                "rootConversationId": main_cid
            }),
            None,
            None,
            Some(&main_stop),
            300,
        );
        assert_eq!(sub_pre.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(sub_pre.state, "working");
        assert_eq!(
            sub_pre.conversations.get(sub_cid).map(|c| c.state.as_str()),
            Some("working")
        );

        let sub_stop = compute_next_state(
            56,
            "Stop",
            &json!({
                "conversationId": sub_cid,
                "rootConversationId": main_cid,
                "terminationReason": "NO_TOOL_CALL",
                "fullyIdle": true
            }),
            None,
            None,
            Some(&sub_pre),
            400,
        );
        assert_eq!(sub_stop.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(sub_stop.state, "idle");
    }

    #[test]
    fn durable_session_conv_id_guards_subagents_and_btw() {
        let root_id = "11111111-1111-1111-1111-111111111111";
        let child_id = "22222222-2222-2222-2222-222222222222";
        let switched_id = "33333333-3333-3333-3333-333333333333";

        // Normal invocation matching root -> uses payload conversationId.
        let normal = json!({ "conversationId": root_id });
        assert_eq!(
            resolve_durable_session_conv_id(&normal, Some(root_id), Some(root_id)).as_deref(),
            Some(root_id)
        );

        // Subagent where ANTIGRAVITY_ROOT_CONVERSATION_ID != payload conversationId -> preserves root.
        let sub_diff_root = json!({ "conversationId": child_id });
        assert_eq!(
            resolve_durable_session_conv_id(&sub_diff_root, Some(child_id), Some(root_id)).as_deref(),
            Some(root_id)
        );

        // Subagent with explicit parentConversationId and rootConversationId -> preserves root.
        let sub_parent = json!({
            "conversationId": child_id,
            "parentConversationId": root_id,
            "rootConversationId": root_id
        });
        assert_eq!(
            resolve_durable_session_conv_id(&sub_parent, Some(child_id), None).as_deref(),
            Some(root_id)
        );

        // Real agy subagent payload: only rootConversationId, no parent/isSubagent/env root.
        let sub_root_only = json!({
            "conversationId": child_id,
            "rootConversationId": root_id
        });
        assert_eq!(
            resolve_durable_session_conv_id(&sub_root_only, Some(child_id), None).as_deref(),
            Some(root_id)
        );

        // /btw or isSubagent without root -> returns None instead of overwriting main session with child_id.
        let btw = json!({
            "conversationId": child_id,
            "isBtw": true
        });
        assert_eq!(
            resolve_durable_session_conv_id(&btw, Some(child_id), None),
            None
        );

        let sub_flag = json!({
            "conversationId": child_id,
            "isSubagent": true
        });
        assert_eq!(
            resolve_durable_session_conv_id(&sub_flag, Some(child_id), Some(root_id)).as_deref(),
            Some(root_id)
        );

        // Explicit conversation switch in the same pane (no root mismatch, no subagent markers) -> updates.
        let switched = json!({ "conversationId": switched_id });
        assert_eq!(
            resolve_durable_session_conv_id(&switched, None, None).as_deref(),
            Some(switched_id)
        );
    }

    #[test]
    fn save_pane_session_merges_same_conv_and_replaces_on_switch() {
        let dir = unique_temp_dir("save_session");
        let cid1 = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
        let cid2 = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";

        let r1 = save_pane_session(
            &dir,
            99,
            cid1,
            Some("First Session".to_string()),
            Some("D:\\Work\\RepoA".to_string()),
            "hook",
            1000,
        )
        .unwrap();
        assert_eq!(r1.conversation_id, cid1);
        assert_eq!(r1.title.as_deref(), Some("First Session"));
        assert_eq!(r1.cwd.as_deref(), Some("D:\\Work\\RepoA"));
        assert!(r1.active);

        // Subsequent event for same conversation with None title/cwd preserves previous values.
        let r2 = save_pane_session(&dir, 99, cid1, None, None, "hook", 2000).unwrap();
        assert_eq!(r2.conversation_id, cid1);
        assert_eq!(r2.title.as_deref(), Some("First Session"));
        assert_eq!(r2.cwd.as_deref(), Some("D:\\Work\\RepoA"));
        assert_eq!(r2.updated_ms, 2000);

        // Switching conversation in same pane clears stale title/cwd from old conversation.
        let r3 = save_pane_session(&dir, 99, cid2, None, None, "hook", 3000).unwrap();
        assert_eq!(r3.conversation_id, cid2);
        assert_eq!(r3.title, None);
        assert_eq!(r3.cwd, None);

        let disk: AgyPaneSessionRecord =
            serde_json::from_str(&fs::read_to_string(dir.join("99.json")).unwrap()).unwrap();
        assert_eq!(disk, r3);

        let _ = fs::remove_dir_all(&dir);
    }
}
