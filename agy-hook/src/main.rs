use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value, json};
use tern_agy_hook::{
    AgyConvState, AgyPaneHookState, PendingTerminalWait, default_app_data_dir,
    default_sessions_dir, default_shim_base_dir, default_state_dir, is_valid_conversation_id,
    now_ms, read_annotation_title, save_pane_session, strip_verbatim_prefix, user_home_dir,
    write_file_atomic,
};

const HOOK_KEY: &str = "tern-sidebar-agy";
const TOOL_MATCHER: &str = "ask_question|notify_user|request_feedback";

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

fn is_waiting_tool(tool_name: &str) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    let stripped = lower.strip_prefix("cortex_step_type_").unwrap_or(&lower);
    matches!(
        stripped,
        "ask_question" | "notify_user" | "request_feedback"
    )
}

fn normalized_tool_name(tool_name: &str) -> String {
    let lower = tool_name.to_ascii_lowercase();
    lower
        .strip_prefix("cortex_step_type_")
        .unwrap_or(&lower)
        .to_string()
}

fn is_safe_conv_segment(s: &str) -> bool {
    !s.is_empty() && !s.contains('/') && !s.contains('\\') && !s.contains("..")
}

fn is_notify_user_blocking(args: &Value) -> bool {
    args.get("BlockedOnUser")
        .or_else(|| args.get("blockedOnUser"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn is_plan_feedback_prompt(prompt: Option<&str>) -> bool {
    let Some(p) = prompt else {
        return false;
    };
    let lower = p.to_ascii_lowercase();
    lower.contains("plan")
        || lower.contains("kế hoạch")
        || lower.contains("implementation_plan")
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

fn extract_user_request_text(raw: &str) -> String {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let after = &raw[start + "<USER_REQUEST>".len()..];
        let body = if let Some(end) = after.find("</USER_REQUEST>") {
            &after[..end]
        } else {
            after
        };
        return body.trim().to_string();
    }
    raw.trim().to_string()
}

fn is_slash_plan_request(req: &str) -> bool {
    let lower = req.trim().to_ascii_lowercase();
    lower == "/plan"
        || lower.starts_with("/plan ")
        || lower.starts_with("/plan\t")
        || lower.starts_with("/plan\n")
        || lower.starts_with("/plan\r")
}

fn is_rule_line(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| matches!(c, '─' | '━' | '-' | '=' | '*' | '_' | ' '))
        && trimmed.chars().count() >= 3
}

fn line_ends_with_question(line: &str) -> bool {
    let trimmed = line
        .trim()
        .trim_end_matches(|c: char| matches!(c, '*' | '_' | '"' | '\'' | '`'));
    if !(trimmed.ends_with('?') || trimmed.ends_with('？')) {
        return false;
    }
    let last_tok = trimmed.split_whitespace().last().unwrap_or("");
    !last_tok.contains("://")
}

const PLAN_APPROVAL_CUES: &[&str] = &[
    "xác nhận",
    "duyệt kế hoạch",
    "duyệt plan",
    "chỉnh sửa kế hoạch",
    "chốt giúp",
    "bắt đầu triển khai",
    "bắt đầu thực thi",
    "cần bạn chọn",
    "cần bạn xác nhận",
    "phản hồi xác nhận",
    "góp ý chỉnh sửa",
    "duyệt trước khi",
    "đồng ý triển khai",
    "approve the plan",
    "approve this plan",
    "approval to proceed",
    "confirm to proceed",
    "ready to proceed",
    "would you like me to proceed",
    "shall i proceed",
    "before proceeding",
    "reply to approve",
    "confirm before",
];

fn collect_non_code_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() || is_rule_line(trimmed) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

fn has_plan_approval_or_question_cue(text: &str) -> bool {
    let lines = collect_non_code_lines(text);
    if lines.is_empty() {
        return false;
    }
    let tail_start = lines.len().saturating_sub(12);
    let tail = &lines[tail_start..];
    if tail.iter().any(|ln| line_ends_with_question(ln)) {
        return true;
    }
    let joined_lower = tail.join("\n").to_lowercase();
    PLAN_APPROVAL_CUES
        .iter()
        .any(|cue| joined_lower.contains(cue))
}

fn strip_simple_markdown(s: &str) -> String {
    let mut out = s.trim().to_string();
    for prefix in ["> ", "- ", "* ", "• "] {
        if let Some(rest) = out.strip_prefix(prefix) {
            out = rest.trim_start().to_string();
            break;
        }
    }
    out.replace("**", "").replace("__", "").replace('`', "")
}

fn extract_plan_prompt_cue(text: &str) -> Option<String> {
    let lines = collect_non_code_lines(text);
    if lines.is_empty() {
        return None;
    }
    let tail_start = lines.len().saturating_sub(12);
    let tail = &lines[tail_start..];
    let picked = tail
        .iter()
        .rev()
        .find(|ln| {
            let lower = ln.to_lowercase();
            line_ends_with_question(ln) || PLAN_APPROVAL_CUES.iter().any(|c| lower.contains(c))
        })
        .or_else(|| tail.last())?;
    let cleaned = truncate_chars(&strip_simple_markdown(picked), 300);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn read_transcript_tail_entries(path: &Path) -> Option<Vec<Value>> {
    const MAX_TAIL_BYTES: u64 = 262_144;
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let offset = len.saturating_sub(MAX_TAIL_BYTES);
    if offset > 0 {
        file.seek(SeekFrom::Start(offset)).ok()?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let slice = if offset > 0 {
        match text.find('\n') {
            Some(pos) => &text[pos + 1..],
            None => "",
        }
    } else {
        text.as_ref()
    };
    let entries: Vec<Value> = slice
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    Some(entries)
}

fn tool_call_failed(entries: &[Value], planner_idx: usize, tc_idx: usize, total_calls: usize) -> bool {
    let mut results = Vec::new();
    for entry in &entries[planner_idx + 1..] {
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let esrc = entry.get("source").and_then(Value::as_str).unwrap_or("");
        if etype == "PLANNER_RESPONSE" || etype == "USER_INPUT" || esrc == "USER" {
            break;
        }
        results.push(entry);
    }
    if let Some(res) = results.get(tc_idx) {
        return res.get("status").and_then(Value::as_str) == Some("ERROR");
    }
    if results.len() < total_calls {
        return results
            .iter()
            .any(|res| res.get("status").and_then(Value::as_str) == Some("ERROR"));
    }
    false
}

fn extract_request_feedback_artifact_summary(tc: &Value) -> Option<String> {
    let args = parse_tool_args(tc)?;
    let meta = args
        .get("ArtifactMetadata")
        .or_else(|| args.get("artifactMetadata"))?;
    let req_fb = meta
        .get("RequestFeedback")
        .or_else(|| meta.get("requestFeedback"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !req_fb {
        return None;
    }
    let summary = non_empty_string(meta.get("Summary"))
        .or_else(|| non_empty_string(meta.get("summary")))
        .or_else(|| non_empty_string(args.get("TargetFile")))
        .or_else(|| non_empty_string(args.get("Path")))
        .unwrap_or_default();
    Some(summary)
}

fn detect_stop_waiting_from_transcript(
    payload: &Value,
    conv_id: Option<&str>,
    app_data_dir: Option<&Path>,
) -> Option<(String, Option<String>)> {
    let transcript_path = non_empty_string(payload.get("transcriptPath"))
        .map(PathBuf::from)
        .or_else(|| {
            let dir = app_data_dir?;
            let cid = conv_id.filter(|c| is_safe_conv_segment(c))?;
            Some(
                dir.join("brain")
                    .join(cid)
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl"),
            )
        })?;

    let entries = read_transcript_tail_entries(&transcript_path)?;
    if entries.is_empty() {
        return None;
    }

    let last_user_idx = entries.iter().rposition(|e| {
        e.get("source").and_then(Value::as_str) == Some("USER")
            || e.get("type").and_then(Value::as_str) == Some("USER_INPUT")
    });
    let turn_start = last_user_idx.unwrap_or(0);
    let user_req_text = last_user_idx
        .and_then(|idx| entries[idx].get("content").and_then(Value::as_str))
        .map(extract_user_request_text)
        .or_else(|| non_empty_string(payload.get("lastUserInput")))
        .unwrap_or_default();
    let is_slash_plan_turn = is_slash_plan_request(&user_req_text);

    let mut saw_exit_plan_mode = false;
    let mut last_request_feedback_summary: Option<Option<String>> = None;
    let mut last_blocking_notify_prompt: Option<Option<String>> = None;
    let mut last_planner_text: Option<String> = None;

    for idx in turn_start..entries.len() {
        let entry = &entries[idx];
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "PLANNER_RESPONSE"
            && let Some(content) = non_empty_string(entry.get("content"))
        {
            last_planner_text = Some(content);
        }
        if let Some(tcalls) = entry.get("tool_calls").and_then(Value::as_array) {
            for (tc_idx, tc) in tcalls.iter().enumerate() {
                let Some(tname) = non_empty_string(tc.get("name")) else {
                    continue;
                };
                let norm = normalized_tool_name(&tname);
                if norm == "exit_plan_mode" {
                    if !tool_call_failed(&entries, idx, tc_idx, tcalls.len()) {
                        saw_exit_plan_mode = true;
                    }
                } else if (norm == "write_file" || norm == "edit_file")
                    && let Some(summary) = extract_request_feedback_artifact_summary(tc)
                    && !tool_call_failed(&entries, idx, tc_idx, tcalls.len())
                {
                    let prompt = if summary.is_empty() {
                        None
                    } else {
                        Some(truncate_chars(&summary, 300))
                    };
                    last_request_feedback_summary = Some(prompt);
                } else if norm == "notify_user" {
                    let blocking = parse_tool_args(tc)
                        .as_ref()
                        .is_none_or(is_notify_user_blocking);
                    if blocking && !tool_call_failed(&entries, idx, tc_idx, tcalls.len()) {
                        let synth = json!({ "toolCall": tc });
                        let (prompt, _) = extract_waiting_details("notify_user", &synth);
                        last_blocking_notify_prompt = Some(prompt);
                    }
                } else if norm == "request_feedback"
                    && !tool_call_failed(&entries, idx, tc_idx, tcalls.len())
                {
                    let synth = json!({ "toolCall": tc });
                    let (prompt, _) = extract_waiting_details("request_feedback", &synth);
                    last_request_feedback_summary = Some(prompt);
                }
            }
        }
    }

    if let Some(prompt) = last_request_feedback_summary
        && !saw_exit_plan_mode
    {
        return Some(("plan".to_string(), prompt));
    }
    if let Some(prompt) = last_blocking_notify_prompt {
        let kind = if is_plan_feedback_prompt(prompt.as_deref()) {
            "plan"
        } else {
            "feedback"
        };
        return Some((kind.to_string(), prompt));
    }
    if is_slash_plan_turn
        && !saw_exit_plan_mode
        && let Some(ref text) = last_planner_text
        && has_plan_approval_or_question_cue(text)
    {
        return Some(("plan".to_string(), extract_plan_prompt_cue(text)));
    }
    None
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if max_chars == 0 {
        return String::new();
    }
    let count = normalized.chars().count();
    if count <= max_chars {
        return normalized;
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = normalized.chars().take(keep).collect();
    out.push('…');
    out
}

fn parse_tool_args(tool_call: &Value) -> Option<Value> {
    let raw = tool_call
        .get("args")
        .or_else(|| tool_call.get("arguments"))
        .or_else(|| tool_call.get("input"))?;
    match raw {
        Value::Object(_) => Some(raw.clone()),
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(|v| v.is_object()),
        _ => None,
    }
}

fn extract_option_label(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let clean = truncate_chars(s, 120);
            if clean.is_empty() { None } else { Some(clean) }
        }
        Value::Object(_) => non_empty_string(v.get("label"))
            .or_else(|| non_empty_string(v.get("text")))
            .or_else(|| non_empty_string(v.get("title")))
            .or_else(|| non_empty_string(v.get("name")))
            .map(|s| truncate_chars(&s, 120))
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

fn extract_options_array(v: Option<&Value>) -> Option<Vec<String>> {
    let arr = v?.as_array()?;
    let out: Vec<String> = arr
        .iter()
        .filter_map(extract_option_label)
        .take(8)
        .collect();
    if out.is_empty() { None } else { Some(out) }
}

fn extract_waiting_details(tool_name: &str, payload: &Value) -> (Option<String>, Option<Vec<String>>) {
    let Some(args) = payload.get("toolCall").and_then(parse_tool_args) else {
        return (None, None);
    };
    let lower = tool_name.to_ascii_lowercase();
    let stripped = lower.strip_prefix("cortex_step_type_").unwrap_or(&lower);
    match stripped {
        "ask_question" => {
            let mut prompt: Option<String> = None;
            let mut options: Option<Vec<String>> = None;
            if let Some(qs) = args.get("questions").and_then(Value::as_array)
                && let Some(q0) = qs.first()
            {
                let raw_q = non_empty_string(q0.get("question"))
                    .or_else(|| non_empty_string(q0.get("prompt")))
                    .or_else(|| non_empty_string(q0.get("title")));
                prompt = raw_q.map(|q| {
                    if qs.len() > 1 {
                        truncate_chars(&format!("(1/{}) {q}", qs.len()), 300)
                    } else {
                        truncate_chars(&q, 300)
                    }
                });
                options = extract_options_array(q0.get("options"));
            }
            if prompt.is_none() {
                prompt = non_empty_string(args.get("question"))
                    .or_else(|| non_empty_string(args.get("prompt")))
                    .or_else(|| non_empty_string(args.get("message")))
                    .map(|s| truncate_chars(&s, 300));
            }
            if options.is_none() {
                options = extract_options_array(args.get("options"));
            }
            (prompt, options)
        }
        "notify_user" => {
            let prompt = non_empty_string(args.get("Message"))
                .or_else(|| non_empty_string(args.get("message")))
                .or_else(|| non_empty_string(args.get("Summary")))
                .or_else(|| non_empty_string(args.get("summary")))
                .map(|s| truncate_chars(&s, 300));
            (prompt, None)
        }
        "request_feedback" => {
            let prompt = non_empty_string(args.get("Summary"))
                .or_else(|| non_empty_string(args.get("summary")))
                .or_else(|| non_empty_string(args.get("message")))
                .or_else(|| non_empty_string(args.get("question")))
                .map(|s| truncate_chars(&s, 300));
            (prompt, None)
        }
        _ => (None, None),
    }
}

fn waiting_kind_priority(kind: Option<&str>) -> u8 {
    match kind {
        Some("question") | Some("permission") => 2,
        Some(_) => 1,
        None => 0,
    }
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
                    state: p.state.clone(),
                    event: p.event.clone(),
                    waiting_kind: p.waiting_kind.clone(),
                    waiting_prompt: p.waiting_prompt.clone(),
                    waiting_options: p.waiting_options.clone(),
                    pending_terminal_wait: None,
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
            let primary_active = conversations.get(old).is_some_and(|c| {
                c.state == "working"
                    || (c.state == "waiting" && c.waiting_kind.as_deref() != Some("plan"))
            });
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

    // If switching root conversations, prune old idle or plan-waiting root entries
    // while keeping any still-active working/interactive subagent entries.
    if !is_side_or_child && !same_primary && let Some(ref old_cid) = prev_primary_cid {
        conversations.retain(|cid, c| {
            cid != old_cid
                && (c.state == "working"
                    || (c.state == "waiting" && c.waiting_kind.as_deref() != Some("plan")))
        });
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
    let prev_waiting = prev_conv.as_ref().and_then(|c| c.waiting_kind.clone());
    let prev_prompt = prev_conv.as_ref().and_then(|c| c.waiting_prompt.clone());
    let prev_options = prev_conv.as_ref().and_then(|c| c.waiting_options.clone());
    let mut pending_terminal_wait = prev_conv
        .as_ref()
        .and_then(|c| c.pending_terminal_wait.clone());

    let tool_call = payload.get("toolCall");
    let tool_name = tool_call.and_then(|tc| non_empty_string(tc.get("name")));
    let norm_tool = tool_name.as_deref().map(normalized_tool_name);

    let (conv_state, conv_wkind, conv_wprompt, conv_woptions) = match event {
        "SessionStart" => {
            pending_terminal_wait = None;
            ("idle".to_string(), None, None, None)
        }
        "PreInvocation" => {
            let inv_num = payload
                .get("invocationNum")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if inv_num == 0 {
                pending_terminal_wait = None;
            }
            ("working".to_string(), None, None, None)
        }
        "PreToolUse" => {
            if let Some(tname) = tool_name.as_deref().filter(|t| is_waiting_tool(t)) {
                let norm = norm_tool.as_deref().unwrap_or("");
                let tool_args = tool_call.and_then(parse_tool_args);
                if norm == "notify_user" && tool_args.as_ref().is_some_and(|a| !is_notify_user_blocking(a)) {
                    let keep_state = if prev_state.is_empty() {
                        "working"
                    } else {
                        prev_state
                    };
                    if keep_state == "waiting" {
                        (
                            keep_state.to_string(),
                            prev_waiting,
                            prev_prompt,
                            prev_options,
                        )
                    } else {
                        (keep_state.to_string(), prev_waiting, None, None)
                    }
                } else {
                    let (w_prompt, w_options) = extract_waiting_details(tname, payload);
                    let wkind = if norm == "ask_question" {
                        "question".to_string()
                    } else if is_plan_feedback_prompt(w_prompt.as_deref()) {
                        "plan".to_string()
                    } else {
                        "feedback".to_string()
                    };
                    if norm == "notify_user" || norm == "request_feedback" {
                        pending_terminal_wait = Some(PendingTerminalWait {
                            waiting_kind: wkind.clone(),
                            waiting_prompt: w_prompt.clone(),
                            waiting_options: w_options.clone(),
                        });
                    }
                    ("waiting".to_string(), Some(wkind), w_prompt, w_options)
                }
            } else if prev_state.is_empty() {
                ("working".to_string(), None, None, None)
            } else if prev_state == "waiting" {
                (
                    prev_state.to_string(),
                    prev_waiting,
                    prev_prompt,
                    prev_options,
                )
            } else {
                (prev_state.to_string(), prev_waiting, None, None)
            }
        }
        "PostToolUse" => {
            let has_error = non_empty_string(payload.get("error")).is_some();
            if has_error || norm_tool.as_deref() == Some("ask_question") {
                pending_terminal_wait = None;
            }
            ("working".to_string(), None, None, None)
        }
        "PostInvocation" => {
            if prev_state == "waiting" {
                (
                    "waiting".to_string(),
                    prev_waiting,
                    prev_prompt,
                    prev_options,
                )
            } else {
                ("working".to_string(), None, None, None)
            }
        }
        "Stop" => {
            let term_reason = non_empty_string(payload.get("terminationReason")).unwrap_or_default();
            let fully_idle = payload
                .get("fullyIdle")
                .or_else(|| payload.get("fully_idle"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if term_reason == "USER_CANCELED" || term_reason == "ERROR" {
                pending_terminal_wait = None;
                if fully_idle {
                    ("idle".to_string(), None, None, None)
                } else {
                    ("working".to_string(), None, None, None)
                }
            } else if let Some(ptw) = pending_terminal_wait.take() {
                (
                    "waiting".to_string(),
                    Some(ptw.waiting_kind),
                    ptw.waiting_prompt,
                    ptw.waiting_options,
                )
            } else {
                let transcript_cid = incoming_conv_id.as_deref().or(primary_cid.as_deref());
                if let Some((wkind, wprompt)) =
                    detect_stop_waiting_from_transcript(payload, transcript_cid, app_data_dir)
                {
                    ("waiting".to_string(), Some(wkind), wprompt, None)
                } else if !fully_idle {
                    ("working".to_string(), None, None, None)
                } else {
                    ("idle".to_string(), None, None, None)
                }
            }
        }
        _ => {
            if prev_state.is_empty() {
                ("idle".to_string(), None, None, None)
            } else if prev_state == "waiting" {
                (
                    prev_state.to_string(),
                    prev_waiting,
                    prev_prompt,
                    prev_options,
                )
            } else {
                (prev_state.to_string(), prev_waiting, None, None)
            }
        }
    };

    conversations.insert(
        conv_key.clone(),
        AgyConvState {
            state: conv_state,
            event: event.to_string(),
            waiting_kind: conv_wkind,
            waiting_prompt: conv_wprompt,
            waiting_options: conv_woptions,
            pending_terminal_wait,
            is_side_or_child,
            updated_ms: timestamp_ms,
        },
    );

    let primary_key = primary_cid.as_deref().unwrap_or("_default");
    conversations.retain(|cid, c| {
        cid == primary_key || c.state != "idle" || c.pending_terminal_wait.is_some()
    });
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

    let best_waiting = conversations
        .iter()
        .filter(|(_, c)| c.state == "waiting")
        .max_by_key(|(cid, c)| {
            (
                waiting_kind_priority(c.waiting_kind.as_deref()),
                c.updated_ms,
                if cid.as_str() == primary_key { 1u8 } else { 0u8 },
            )
        })
        .map(|(_, c)| c.clone());

    let (state, waiting_kind, waiting_prompt, waiting_options) = if let Some(w) = best_waiting {
        (
            "waiting".to_string(),
            w.waiting_kind.or_else(|| Some("question".to_string())),
            w.waiting_prompt,
            w.waiting_options,
        )
    } else if conversations.values().any(|c| c.state == "working") {
        ("working".to_string(), None, None, None)
    } else {
        ("idle".to_string(), None, None, None)
    };

    AgyPaneHookState {
        pane,
        conversation_id: primary_cid,
        title,
        last_user_input,
        cwd,
        event: event.to_string(),
        state,
        waiting_kind,
        waiting_prompt,
        waiting_options,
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

    #[test]
    fn extracts_waiting_prompt_and_options_for_waiting_tools_and_clears_after() {
        let base = compute_next_state(
            77,
            "PreInvocation",
            &json!({ "conversationId": "conv-q" }),
            None,
            None,
            None,
            100,
        );

        let ask_payload = json!({
            "conversationId": "conv-q",
            "toolCall": {
                "name": "CORTEX_STEP_TYPE_ASK_QUESTION",
                "args": {
                    "questions": [
                        {
                            "question": "Which target should we deploy to?",
                            "options": [
                                { "label": "Staging", "detail": "Safe" },
                                "Production"
                            ]
                        },
                        {
                            "question": "Run migrations?"
                        }
                    ]
                }
            }
        });
        let s_ask = compute_next_state(77, "PreToolUse", &ask_payload, None, None, Some(&base), 200);
        assert_eq!(s_ask.state, "waiting");
        assert_eq!(s_ask.waiting_kind.as_deref(), Some("question"));
        assert_eq!(
            s_ask.waiting_prompt.as_deref(),
            Some("(1/2) Which target should we deploy to?")
        );
        assert_eq!(
            s_ask.waiting_options,
            Some(vec!["Staging".to_string(), "Production".to_string()])
        );

        let s_post_inv = compute_next_state(
            77,
            "PostInvocation",
            &json!({ "conversationId": "conv-q" }),
            None,
            None,
            Some(&s_ask),
            250,
        );
        assert_eq!(s_post_inv.state, "waiting");
        assert_eq!(s_post_inv.waiting_prompt, s_ask.waiting_prompt);
        assert_eq!(s_post_inv.waiting_options, s_ask.waiting_options);

        let s_done = compute_next_state(
            77,
            "PostToolUse",
            &json!({ "conversationId": "conv-q", "toolCall": { "name": "ask_question" } }),
            None,
            None,
            Some(&s_post_inv),
            300,
        );
        assert_eq!(s_done.state, "working");
        assert_eq!(s_done.waiting_prompt, None);
        assert_eq!(s_done.waiting_options, None);

        let notify_payload = json!({
            "conversationId": "conv-q",
            "toolCall": {
                "name": "notify_user",
                "args": "{\"Message\":\"Please approve the plan before coding.\",\"BlockedOnUser\":true}"
            }
        });
        let s_notify =
            compute_next_state(77, "PreToolUse", &notify_payload, None, None, Some(&s_done), 400);
        assert_eq!(s_notify.state, "waiting");
        assert_eq!(
            s_notify.waiting_prompt.as_deref(),
            Some("Please approve the plan before coding.")
        );
        assert_eq!(s_notify.waiting_options, None);

        // PostToolUse of blocking notify_user retains pending terminal wait until Stop.
        let s_notify_post = compute_next_state(
            77,
            "PostToolUse",
            &json!({ "conversationId": "conv-q", "toolCall": { "name": "notify_user" } }),
            None,
            None,
            Some(&s_notify),
            450,
        );
        assert_eq!(s_notify_post.state, "working");

        let s_stop = compute_next_state(
            77,
            "Stop",
            &json!({ "conversationId": "conv-q" }),
            None,
            None,
            Some(&s_notify_post),
            500,
        );
        assert_eq!(s_stop.state, "waiting");
        assert_eq!(s_stop.waiting_kind.as_deref(), Some("plan"));
        assert_eq!(
            s_stop.waiting_prompt.as_deref(),
            Some("Please approve the plan before coding.")
        );

        // Next user turn (PreInvocation invocationNum=0) clears terminal wait and becomes working.
        let s_next_turn = compute_next_state(
            77,
            "PreInvocation",
            &json!({ "conversationId": "conv-q", "invocationNum": 0 }),
            None,
            None,
            Some(&s_stop),
            550,
        );
        assert_eq!(s_next_turn.state, "working");
        assert_eq!(s_next_turn.waiting_prompt, None);

        let fb_payload = json!({
            "conversationId": "conv-q",
            "toolCall": {
                "name": "request_feedback",
                "args": { "Summary": "Ready for review of implementation_plan.md" }
            }
        });
        let s_fb = compute_next_state(77, "PreToolUse", &fb_payload, None, None, Some(&s_done), 600);
        assert_eq!(s_fb.state, "waiting");
        assert_eq!(s_fb.waiting_kind.as_deref(), Some("plan"));
        assert_eq!(
            s_fb.waiting_prompt.as_deref(),
            Some("Ready for review of implementation_plan.md")
        );
        let s_fb_post = compute_next_state(
            77,
            "PostToolUse",
            &json!({ "conversationId": "conv-q", "toolCall": { "name": "request_feedback" } }),
            None,
            None,
            Some(&s_fb),
            650,
        );
        let s_fb_stop = compute_next_state(
            77,
            "Stop",
            &json!({ "conversationId": "conv-q" }),
            None,
            None,
            Some(&s_fb_post),
            700,
        );
        assert_eq!(s_fb_stop.state, "waiting");
        assert_eq!(s_fb_stop.waiting_kind.as_deref(), Some("plan"));
        assert_eq!(
            s_fb_stop.waiting_prompt.as_deref(),
            Some("Ready for review of implementation_plan.md")
        );
    }

    #[test]
    fn notify_user_non_blocking_and_errored_post_tool_do_not_wait() {
        let base = compute_next_state(
            88,
            "PreInvocation",
            &json!({ "conversationId": "conv-nb-001" }),
            None,
            None,
            None,
            100,
        );

        let non_blocking = json!({
            "conversationId": "conv-nb-001",
            "toolCall": {
                "name": "notify_user",
                "args": { "Message": "FYI progress update", "BlockedOnUser": false }
            }
        });
        let s1 = compute_next_state(88, "PreToolUse", &non_blocking, None, None, Some(&base), 200);
        assert_eq!(s1.state, "working");
        assert_eq!(s1.waiting_kind, None);
        let s2 = compute_next_state(
            88,
            "Stop",
            &json!({ "conversationId": "conv-nb-001" }),
            None,
            None,
            Some(&s1),
            300,
        );
        assert_eq!(s2.state, "idle");

        // Blocking notify_user whose PostToolUse failed with error must NOT linger as waiting on Stop.
        let blocking = json!({
            "conversationId": "conv-nb-001",
            "toolCall": {
                "name": "notify_user",
                "args": { "Message": "Please confirm", "BlockedOnUser": true }
            }
        });
        let s3 = compute_next_state(88, "PreToolUse", &blocking, None, None, Some(&base), 400);
        assert_eq!(s3.state, "waiting");
        assert_eq!(s3.waiting_kind.as_deref(), Some("feedback"));
        let s4 = compute_next_state(
            88,
            "PostToolUse",
            &json!({
                "conversationId": "conv-nb-001",
                "toolCall": { "name": "notify_user" },
                "error": "tool aborted"
            }),
            None,
            None,
            Some(&s3),
            450,
        );
        assert_eq!(s4.state, "working");
        let s5 = compute_next_state(
            88,
            "Stop",
            &json!({ "conversationId": "conv-nb-001" }),
            None,
            None,
            Some(&s4),
            500,
        );
        assert_eq!(s5.state, "idle");
    }

    #[test]
    fn multi_conversation_subagent_and_btw_do_not_clobber_waiting_or_title() {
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

        // Subagent starts in same pane and hits ask_question.
        let s1 = compute_next_state(
            55,
            "PreInvocation",
            &json!({ "conversationId": sub_cid }),
            None,
            Some(&dir),
            Some(&s0),
            150,
        );
        let s2 = compute_next_state(
            55,
            "PreToolUse",
            &json!({
                "conversationId": sub_cid,
                "toolCall": {
                    "name": "ask_question",
                    "args": { "question": "Proceed with migration?" }
                }
            }),
            None,
            Some(&dir),
            Some(&s1),
            200,
        );
        assert_eq!(s2.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(s2.title.as_deref(), Some("Main Feature Work"));
        assert_eq!(s2.state, "waiting");
        assert_eq!(s2.waiting_kind.as_deref(), Some("question"));
        assert_eq!(s2.waiting_prompt.as_deref(), Some("Proceed with migration?"));

        // Main conversation fires Stop while subagent is still waiting -> pane MUST stay waiting!
        let s3 = compute_next_state(
            55,
            "Stop",
            &json!({ "conversationId": main_cid }),
            None,
            Some(&dir),
            Some(&s2),
            250,
        );
        assert_eq!(s3.state, "waiting");
        assert_eq!(s3.waiting_kind.as_deref(), Some("question"));
        assert_eq!(s3.waiting_prompt.as_deref(), Some("Proceed with migration?"));

        // /btw side question runs and finishes while subagent (or main) is waiting -> must NOT clobber title/state.
        let s4 = compute_next_state(
            55,
            "PreInvocation",
            &json!({ "conversationId": btw_cid }),
            None,
            Some(&dir),
            Some(&s3),
            300,
        );
        let s5 = compute_next_state(
            55,
            "Stop",
            &json!({ "conversationId": btw_cid }),
            None,
            Some(&dir),
            Some(&s4),
            350,
        );
        assert_eq!(s5.conversation_id.as_deref(), Some(main_cid));
        assert_eq!(s5.title.as_deref(), Some("Main Feature Work"));
        assert_eq!(s5.state, "waiting");

        // Subagent receives answer and completes -> pane returns to idle.
        let s6 = compute_next_state(
            55,
            "PostToolUse",
            &json!({ "conversationId": sub_cid, "toolCall": { "name": "ask_question" } }),
            None,
            Some(&dir),
            Some(&s5),
            400,
        );
        assert_eq!(s6.state, "working");
        let s7 = compute_next_state(
            55,
            "Stop",
            &json!({ "conversationId": sub_cid }),
            None,
            Some(&dir),
            Some(&s6),
            450,
        );
        assert_eq!(s7.state, "idle");
        assert_eq!(s7.conversation_id.as_deref(), Some(main_cid));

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
    fn stop_detects_plan_waiting_from_transcript_and_ignores_executed_or_status_report() {
        let dir = unique_temp_dir("plan_transcript");

        let write_transcript = |cid: &str, lines: &[Value]| -> PathBuf {
            let log_dir = dir
                .join("brain")
                .join(cid)
                .join(".system_generated")
                .join("logs");
            fs::create_dir_all(&log_dir).unwrap();
            let path = log_dir.join("transcript.jsonl");
            let content: String = lines
                .iter()
                .map(|v| serde_json::to_string(v).unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            fs::write(&path, format!("{content}\n")).unwrap();
            path
        };

        // 1. /plan turn without exit_plan_mode ending with confirmation & questions -> waiting (plan).
        let cid_wait = "plan-wait-001";
        let tr_wait = write_transcript(
            cid_wait,
            &[
                json!({
                    "source": "USER",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\n/plan Làm issue KKAUTO-496, KKANTIDETE-157\n</USER_REQUEST>"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "tool_calls": [
                        {
                            "name": "write_file",
                            "args": {
                                "Path": "plan.md",
                                "ArtifactMetadata": { "RequestFeedback": true, "Summary": "Plan" }
                            }
                        }
                    ]
                }),
                json!({
                    "source": "MODEL",
                    "type": "GENERIC",
                    "status": "ERROR",
                    "error": "tool call denied by pre-tool hook: Plan mode is on"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "content": "Dưới đây là kế hoạch chi tiết:\n\n1. Có cần deploy luôn không?\n\nBạn phản hồi xác nhận (hoặc góp ý chỉnh sửa kế hoạch) để mình bắt đầu triển khai ngay nhé."
                }),
            ],
        );
        let p_wait_pre = compute_next_state(
            61,
            "PreInvocation",
            &json!({ "conversationId": cid_wait }),
            None,
            Some(&dir),
            None,
            100,
        );
        let p_wait_stop = compute_next_state(
            61,
            "Stop",
            &json!({
                "conversationId": cid_wait,
                "transcriptPath": tr_wait.to_string_lossy(),
                "terminationReason": "NO_TOOL_CALL"
            }),
            None,
            Some(&dir),
            Some(&p_wait_pre),
            200,
        );
        assert_eq!(p_wait_stop.state, "waiting");
        assert_eq!(p_wait_stop.waiting_kind.as_deref(), Some("plan"));
        assert!(p_wait_stop.waiting_prompt.is_some());

        // USER_CANCELED overrides transcript plan detection -> idle.
        let p_cancel = compute_next_state(
            61,
            "Stop",
            &json!({
                "conversationId": cid_wait,
                "transcriptPath": tr_wait.to_string_lossy(),
                "terminationReason": "USER_CANCELED"
            }),
            None,
            Some(&dir),
            Some(&p_wait_pre),
            220,
        );
        assert_eq!(p_cancel.state, "idle");

        // 2. /plan turn WITH exit_plan_mode -> idle.
        let cid_done = "plan-done-002";
        let tr_done = write_transcript(
            cid_done,
            &[
                json!({
                    "source": "USER",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\n/plan ok làm đi\n</USER_REQUEST>"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "tool_calls": [{ "name": "exit_plan_mode", "args": { "plan": "..." } }]
                }),
                json!({
                    "source": "MODEL",
                    "type": "GENERIC",
                    "status": "DONE"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "content": "Đã hoàn tất triển khai và kiểm thử xanh toàn bộ. Bạn xác nhận có làm thêm phần khác không?"
                }),
            ],
        );
        let p_done_pre = compute_next_state(
            62,
            "PreInvocation",
            &json!({ "conversationId": cid_done }),
            None,
            Some(&dir),
            None,
            100,
        );
        let p_done_stop = compute_next_state(
            62,
            "Stop",
            &json!({
                "conversationId": cid_done,
                "transcriptPath": tr_done.to_string_lossy(),
                "terminationReason": "NO_TOOL_CALL"
            }),
            None,
            Some(&dir),
            Some(&p_done_pre),
            200,
        );
        assert_eq!(p_done_stop.state, "idle");

        // 3. /plan turn that is a status report without questions/approval cue -> idle.
        let cid_rep = "plan-rep-003";
        let tr_rep = write_transcript(
            cid_rep,
            &[
                json!({
                    "source": "USER",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\n/plan kiểm tra trạng thái deploy\n</USER_REQUEST>"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "content": "Tất cả dịch vụ đang chạy bình thường ở commit mới nhất.\n\nNếu còn repo khác cần kiểm tra thì bạn báo lại để mình xử lý tiếp nhé."
                }),
            ],
        );
        let p_rep_pre = compute_next_state(
            63,
            "PreInvocation",
            &json!({ "conversationId": cid_rep }),
            None,
            Some(&dir),
            None,
            100,
        );
        let p_rep_stop = compute_next_state(
            63,
            "Stop",
            &json!({
                "conversationId": cid_rep,
                "transcriptPath": tr_rep.to_string_lossy(),
                "terminationReason": "NO_TOOL_CALL"
            }),
            None,
            Some(&dir),
            Some(&p_rep_pre),
            200,
        );
        assert_eq!(p_rep_stop.state, "idle");

        // 4. Succeeded write_file with RequestFeedback: true (outside plan mode deny) -> waiting (plan).
        let cid_art = "plan-art-004";
        let tr_art = write_transcript(
            cid_art,
            &[
                json!({
                    "source": "USER",
                    "type": "USER_INPUT",
                    "content": "<USER_REQUEST>\nCreate a detailed implementation plan\n</USER_REQUEST>"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "tool_calls": [
                        {
                            "name": "write_file",
                            "args": {
                                "Path": "implementation_plan.md",
                                "ArtifactMetadata": {
                                    "RequestFeedback": true,
                                    "Summary": "Please review implementation_plan.md before proceeding"
                                }
                            }
                        }
                    ]
                }),
                json!({
                    "source": "MODEL",
                    "type": "GENERIC",
                    "status": "DONE"
                }),
                json!({
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "content": "Đã ghi kế hoạch ra artifact."
                }),
            ],
        );
        let p_art_pre = compute_next_state(
            64,
            "PreInvocation",
            &json!({ "conversationId": cid_art }),
            None,
            Some(&dir),
            None,
            100,
        );
        let p_art_stop = compute_next_state(
            64,
            "Stop",
            &json!({
                "conversationId": cid_art,
                "transcriptPath": tr_art.to_string_lossy(),
                "terminationReason": "NO_TOOL_CALL"
            }),
            None,
            Some(&dir),
            Some(&p_art_pre),
            200,
        );
        assert_eq!(p_art_stop.state, "waiting");
        assert_eq!(p_art_stop.waiting_kind.as_deref(), Some("plan"));
        assert_eq!(
            p_art_stop.waiting_prompt.as_deref(),
            Some("Please review implementation_plan.md before proceeding")
        );

        let _ = fs::remove_dir_all(&dir);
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
