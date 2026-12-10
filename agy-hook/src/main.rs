use std::env;
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const HOOK_KEY: &str = "tern-sidebar-agy";
const TOOL_MATCHER: &str = "ask_question|notify_user|request_feedback";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct AgyPaneHookState {
    pane: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_user_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default)]
    event: String,
    #[serde(default)]
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_data_dir: Option<String>,
    #[serde(default)]
    updated_ms: u64,
}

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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn user_home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn default_app_data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("ANTIGRAVITY_APP_DATA_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    user_home_dir().map(|h| h.join(".gemini").join("antigravity-cli"))
}

fn default_state_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("TERN_SIDEBAR_AGY_DIR") {
        let s = dir.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .map(|base| {
                PathBuf::from(base)
                    .join("Tern")
                    .join("plugin-data")
                    .join("sidebar-app")
                    .join("agy-panes")
            })
    } else {
        user_home_dir().map(|h| {
            h.join(".local")
                .join("share")
                .join("tern")
                .join("plugin-data")
                .join("sidebar-app")
                .join("agy-panes")
        })
    }
}

fn default_hooks_file() -> Option<PathBuf> {
    user_home_dir().map(|h| h.join(".gemini").join("config").join("hooks.json"))
}

fn emit_hook_stdout(event: &str) {
    let out = match event {
        "Stop" => "{\"decision\":\"\"}\n",
        "PreToolUse" => "",
        _ => "{}\n",
    };
    if !out.is_empty() {
        let mut handle = io::stdout().lock();
        let _ = handle.write_all(out.as_bytes());
        let _ = handle.flush();
    }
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

/// Parses `title:"..."` from Antigravity's `.pbtxt` annotation files.
/// Handles raw UTF-8 text as well as `\"`, `\\`, `\n`, `\r`, `\t`, `\xHH`, and `\OOO` octal escapes.
fn parse_pbtxt_title(content: &str) -> Option<String> {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    while i + 5 < bytes.len() {
        let at_boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_boundary && &bytes[i..i + 5] == b"title" {
            let mut j = i + 5;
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
                            return if s.is_empty() { None } else { Some(s) };
                        }
                        if b == b'\\' && j + 1 < bytes.len() {
                            j += 1;
                            let esc = bytes[j];
                            match esc {
                                b'"' | b'\\' | b'\'' => {
                                    raw_out.push(esc);
                                    j += 1;
                                }
                                b'n' => {
                                    raw_out.push(b' ');
                                    j += 1;
                                }
                                b'r' | b't' => {
                                    raw_out.push(b' ');
                                    j += 1;
                                }
                                b'x' if j + 2 < bytes.len() => {
                                    if let Ok(hex_str) = std::str::from_utf8(&bytes[j + 1..j + 3])
                                        && let Ok(val) = u8::from_str_radix(hex_str, 16)
                                    {
                                        raw_out.push(val);
                                        j += 3;
                                        continue;
                                    }
                                    raw_out.push(esc);
                                    j += 1;
                                }
                                b'0'..=b'7' => {
                                    let mut oct_end = j + 1;
                                    while oct_end < bytes.len()
                                        && oct_end < j + 3
                                        && (b'0'..=b'7').contains(&bytes[oct_end])
                                    {
                                        oct_end += 1;
                                    }
                                    if let Ok(oct_str) = std::str::from_utf8(&bytes[j..oct_end])
                                        && let Ok(val) = u8::from_str_radix(oct_str, 8)
                                    {
                                        raw_out.push(val);
                                        j = oct_end;
                                        continue;
                                    }
                                    raw_out.push(esc);
                                    j += 1;
                                }
                                _ => {
                                    raw_out.push(esc);
                                    j += 1;
                                }
                            }
                        } else {
                            raw_out.push(b);
                            j += 1;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn read_annotation_title(app_data_dir: Option<&Path>, conversation_id: &str) -> Option<String> {
    let dir = app_data_dir?;
    if conversation_id.is_empty()
        || conversation_id.contains('/')
        || conversation_id.contains('\\')
        || conversation_id.contains("..")
    {
        return None;
    }
    let path = dir.join("annotations").join(format!("{conversation_id}.pbtxt"));
    let content = fs::read_to_string(path).ok()?;
    parse_pbtxt_title(&content)
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        "{}.tmp.{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state.json"),
        std::process::id()
    );
    let tmp = target.with_file_name(tmp_name);
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(target);
            match fs::rename(&tmp, target) {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    fs::write(target, bytes).map_err(|_| e)
                }
            }
        }
    }
}

fn is_waiting_tool(tool_name: &str) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    let stripped = lower.strip_prefix("cortex_step_type_").unwrap_or(&lower);
    matches!(
        stripped,
        "ask_question" | "notify_user" | "request_feedback"
    )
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
    let conv_id = non_empty_string(payload.get("conversationId")).or(env_conv_id);
    let same_conv = match (&conv_id, prev.and_then(|p| p.conversation_id.as_ref())) {
        (Some(cur), Some(old)) => cur == old,
        (None, Some(_)) => false,
        _ => false,
    };

    let mut title = conv_id
        .as_deref()
        .and_then(|cid| read_annotation_title(app_data_dir, cid));
    if title.is_none() && same_conv {
        title = prev.and_then(|p| p.title.clone());
    }

    let mut last_user_input = clean_user_input(non_empty_string(payload.get("lastUserInput")));
    if last_user_input.is_none() && same_conv {
        last_user_input = prev.and_then(|p| p.last_user_input.clone());
    }

    let mut cwd = non_empty_string(payload.get("cwd")).or_else(|| {
        payload
            .get("workspacePaths")
            .and_then(|w| w.as_array())
            .and_then(|arr| arr.first())
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    });
    if cwd.is_none() && same_conv {
        cwd = prev.and_then(|p| p.cwd.clone());
    }

    let tool_name = payload
        .get("toolCall")
        .and_then(|tc| non_empty_string(tc.get("name")));

    let prev_state = if same_conv {
        prev.map(|p| p.state.as_str()).unwrap_or("")
    } else {
        ""
    };
    let prev_waiting = if same_conv {
        prev.and_then(|p| p.waiting_kind.clone())
    } else {
        None
    };

    let (state, waiting_kind) = match event {
        "SessionStart" => ("idle".to_string(), None),
        "PreInvocation" => ("working".to_string(), None),
        "PreToolUse" => {
            if tool_name.as_deref().is_some_and(is_waiting_tool) {
                ("waiting".to_string(), Some("question".to_string()))
            } else if prev_state.is_empty() {
                ("working".to_string(), None)
            } else {
                (prev_state.to_string(), prev_waiting)
            }
        }
        "PostToolUse" => ("working".to_string(), None),
        "PostInvocation" => {
            if prev_state == "waiting" {
                ("waiting".to_string(), prev_waiting)
            } else {
                ("working".to_string(), None)
            }
        }
        "Stop" => ("idle".to_string(), None),
        _ => {
            if prev_state.is_empty() {
                ("idle".to_string(), None)
            } else {
                (prev_state.to_string(), prev_waiting)
            }
        }
    };

    AgyPaneHookState {
        pane,
        conversation_id: conv_id,
        title,
        last_user_input,
        cwd,
        event: event.to_string(),
        state,
        waiting_kind,
        app_data_dir: app_data_dir.map(|p| p.to_string_lossy().into_owned()),
        updated_ms: timestamp_ms,
    }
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

    if let Some(state_dir) = state_dir_opt.or_else(default_state_dir) {
        let state_path = state_dir.join(format!("{pane}.json"));
        let prev = fs::read_to_string(&state_path)
            .ok()
            .and_then(|txt| serde_json::from_str::<AgyPaneHookState>(&txt).ok());
        let env_conv_id = env::var("ANTIGRAVITY_CONVERSATION_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let app_data_dir = default_app_data_dir();
        let next = compute_next_state(
            pane,
            &effective_event,
            &payload,
            env_conv_id,
            app_data_dir.as_deref(),
            prev.as_ref(),
            now_ms(),
        );
        if let Ok(encoded) = serde_json::to_vec(&next) {
            let _ = write_file_atomic(&state_path, &encoded);
        }
    }

    emit_hook_stdout(&effective_event);
}

fn strip_verbatim_prefix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string()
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
            "PreToolUse" => "exit /b 0",
            _ => "echo {}",
        };
        if event == "PreToolUse" {
            format!(
                "C:\\WINDOWS\\System32\\cmd.exe /d /v:off /c \"if exist {exe_ref} ({exe_ref} --event {event}{state_flag} 2>nul || exit /b 0)\""
            )
        } else {
            format!(
                "C:\\WINDOWS\\System32\\cmd.exe /d /v:off /c \"if exist {exe_ref} ({exe_ref} --event {event}{state_flag} 2>nul || {fallback_stmt}) else ({fallback_stmt})\""
            )
        }
    } else {
        let exe_ref = quote_shell_arg_posix(exe_path);
        let state_flag = if state_arg.is_empty() {
            String::new()
        } else {
            format!(" --state-dir {}", quote_shell_arg_posix(&state_arg))
        };
        let fallback_stmt = match event {
            "Stop" => r#"printf '{"decision":""}\n'"#,
            "PreToolUse" => ":",
            _ => r#"printf '{}\n'"#,
        };
        if event == "PreToolUse" {
            format!("if [ -x {exe_ref} ]; then {exe_ref} --event {event}{state_flag} 2>/dev/null || true; fi")
        } else {
            format!(
                "if [ -x {exe_ref} ]; then {exe_ref} --event {event}{state_flag} 2>/dev/null || {fallback_stmt}; else {fallback_stmt}; fi"
            )
        }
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
    let matched = |event: &str| {
        json!([
            {
                "matcher": TOOL_MATCHER,
                "hooks": [
                    {
                        "type": "command",
                        "command": build_hook_command(exe_path, event, state_dir),
                        "timeout": 10
                    }
                ]
            }
        ])
    };
    json!({
        "SessionStart": flat("SessionStart"),
        "PreInvocation": flat("PreInvocation"),
        "PostInvocation": flat("PostInvocation"),
        "PreToolUse": matched("PreToolUse"),
        "PostToolUse": matched("PostToolUse"),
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
        assert_eq!(s2.state, "waiting");
        assert_eq!(s2.waiting_kind.as_deref(), Some("question"));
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
        assert!(once[HOOK_KEY]["PreToolUse"].is_array());
        assert!(once[HOOK_KEY]["PostToolUse"].is_array());
        assert!(once[HOOK_KEY]["Stop"].is_array());

        let pre_tool_cmd = once[HOOK_KEY]["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(!pre_tool_cmd.contains("decision"));
        assert!(!pre_tool_cmd.contains("echo {}"));

        let twice = merge_hooks_config(once.clone(), "C:\\bin\\tern-agy-hook.exe", None);
        assert_eq!(once, twice);
    }
}
