use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tern_agy_hook::{
    AgyPaneHookState, AgyPaneSessionRecord, AgyPendingRestore, conversation_exists_locally,
    default_app_data_dir, default_pending_dir, default_sessions_dir, default_state_dir,
    is_valid_conversation_id, now_ms, now_secs, read_annotation_title, save_pane_session,
    strip_verbatim_prefix, user_home_dir, write_file_atomic, write_resumed_pane_hook_state,
};

const SHIM_MARKER_NAME: &str = ".tern-agy-shim-marker";
const SHIM_MARKER_CONTENT: &[u8] = b"tern-agy-shim\n";
const ACTIVE_DIR_FILE: &str = "active-dir.txt";
const MAX_SHIM_DEPTH: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ArgAnalysis {
    is_interactive_tui: bool,
    explicit_conversation_id: Option<String>,
    has_remote_agent: bool,
}

#[derive(Debug, Clone, Copy)]
struct ShimDirs<'a> {
    state_dir: Option<&'a Path>,
    sessions_dir: Option<&'a Path>,
    pending_dir: Option<&'a Path>,
    app_data_dir: Option<&'a Path>,
}

fn agy_bin_name() -> &'static str {
    if cfg!(windows) { "agy.exe" } else { "agy" }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn canonical_no_verbatim(path: &Path) -> PathBuf {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    PathBuf::from(strip_verbatim_prefix(&canon))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let sa = strip_verbatim_prefix(&canonical_no_verbatim(a));
    let sb = strip_verbatim_prefix(&canonical_no_verbatim(b));
    if cfg!(windows) {
        sa.eq_ignore_ascii_case(&sb)
    } else {
        sa == sb
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn default_real_agy_fallbacks() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        if let Some(local) = env::var_os("LOCALAPPDATA").filter(|s| !s.is_empty()) {
            out.push(PathBuf::from(local).join("agy").join("bin").join("agy.exe"));
        }
        if let Some(home) = user_home_dir() {
            out.push(home.join(".local").join("bin").join("agy.exe"));
        }
    } else {
        if let Some(home) = user_home_dir() {
            out.push(home.join(".local").join("bin").join("agy"));
        }
        out.push(PathBuf::from("/usr/local/bin/agy"));
        out.push(PathBuf::from("/opt/homebrew/bin/agy"));
    }
    out
}

fn find_real_agy_with(
    self_exe: &Path,
    path_var: Option<&OsStr>,
    depth: u32,
    fallbacks: &[PathBuf],
) -> Option<PathBuf> {
    let self_canon = canonical_no_verbatim(self_exe);
    let self_dir = self_canon.parent().map(Path::to_path_buf);
    let bin_name = agy_bin_name();

    if depth < MAX_SHIM_DEPTH
        && let Some(pv) = path_var
    {
        for dir in env::split_paths(pv) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            if let Some(ref sd) = self_dir
                && same_path(&dir, sd)
            {
                continue;
            }
            if dir.join(SHIM_MARKER_NAME).exists() {
                continue;
            }
            let cand = dir.join(bin_name);
            if is_executable_file(&cand) && !same_path(&cand, &self_canon) {
                return Some(cand);
            }
        }
    }

    for fb in fallbacks {
        if let Some(parent) = fb.parent()
            && parent.join(SHIM_MARKER_NAME).exists()
        {
            continue;
        }
        if is_executable_file(fb) && !same_path(fb, &self_canon) {
            return Some(fb.clone());
        }
    }

    None
}

fn sanitize_child_path(path_var: Option<&OsStr>, self_dir: Option<&Path>) -> Option<OsString> {
    let pv = path_var?;
    let filtered: Vec<PathBuf> = env::split_paths(pv)
        .filter(|dir| {
            if dir.as_os_str().is_empty() {
                return false;
            }
            if let Some(sd) = self_dir
                && same_path(dir, sd)
            {
                return false;
            }
            !dir.join(SHIM_MARKER_NAME).exists()
        })
        .collect();
    env::join_paths(filtered).ok()
}

fn sync_shim_into_dir(src_exe: &Path, base_dir: &Path) -> io::Result<PathBuf> {
    let bytes = fs::read(src_exe)?;
    let hash = fnv1a64(&bytes);
    let tag = format!("v{}-{hash:016x}", bytes.len());
    let target_dir = base_dir.join(&tag);
    fs::create_dir_all(&target_dir)?;

    let target_bin = target_dir.join(agy_bin_name());
    let needs_copy = match fs::read(&target_bin) {
        Ok(existing) => existing.len() != bytes.len() || fnv1a64(&existing) != hash,
        Err(_) => true,
    };
    if needs_copy {
        write_file_atomic(&target_bin, &bytes)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&target_bin)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&target_bin, perms)?;
    }

    let marker_path = target_dir.join(SHIM_MARKER_NAME);
    let needs_marker = fs::read(&marker_path)
        .map(|b| b != SHIM_MARKER_CONTENT)
        .unwrap_or(true);
    if needs_marker {
        write_file_atomic(&marker_path, SHIM_MARKER_CONTENT)?;
    }

    let active_dir_str = strip_verbatim_prefix(&target_dir);
    let active_contents = format!("{active_dir_str}\n");
    write_file_atomic(&base_dir.join(ACTIVE_DIR_FILE), active_contents.as_bytes())?;

    if let Ok(entries) = fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy() != tag {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                }
            }
        }
    }

    Ok(target_dir)
}

fn takes_value_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--add-dir"
            | "--agent"
            | "--conversation"
            | "-r"
            | "--resume"
            | "--effort"
            | "--hub-port"
            | "-i"
            | "--prompt-interactive"
            | "--input-format"
            | "--json-schema"
            | "--log-file"
            | "--mode"
            | "--model"
            | "--output-format"
            | "-p"
            | "--print"
            | "--prompt"
            | "--print-timeout"
            | "--project"
            | "--settings"
    )
}

fn is_non_interactive_flag(flag: &str) -> bool {
    matches!(
        flag,
        "-p" | "--print" | "--prompt" | "--hub" | "-h" | "--help" | "-v" | "--version" | "-V"
    )
}

fn is_known_subcommand(tok: &str) -> bool {
    matches!(
        tok,
        "acp"
            | "agent"
            | "agents"
            | "agentview"
            | "changelog"
            | "conversations"
            | "help"
            | "install"
            | "login"
            | "logout"
            | "mcp"
            | "mic-serve"
            | "models"
            | "plugin"
            | "plugins"
            | "remote-control"
            | "server"
            | "update"
            | "usage"
    )
}

fn is_session_select_flag(flag: &str) -> bool {
    matches!(flag, "--conversation" | "--resume" | "-r")
}

fn analyze_agy_args(args: &[String]) -> ArgAnalysis {
    let mut is_interactive_tui = true;
    let mut explicit_conversation_id: Option<String> = None;
    let mut has_remote_agent = false;

    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }

        if let Some((flag, val)) = arg.split_once('=') {
            if is_non_interactive_flag(flag) {
                is_interactive_tui = false;
            }
            if flag == "--remote-agent" {
                has_remote_agent = true;
            }
            if is_session_select_flag(flag) {
                let trimmed = val.trim();
                if is_valid_conversation_id(trimmed) {
                    explicit_conversation_id = Some(trimmed.to_string());
                }
            }
            i += 1;
            continue;
        }

        if is_non_interactive_flag(arg) {
            is_interactive_tui = false;
        }
        if arg == "--remote-agent" {
            has_remote_agent = true;
        }

        if takes_value_flag(arg) {
            if i + 1 < args.len() {
                if is_session_select_flag(arg) {
                    let trimmed = args[i + 1].trim();
                    if is_valid_conversation_id(trimmed) {
                        explicit_conversation_id = Some(trimmed.to_string());
                    }
                }
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if !arg.starts_with('-') && is_known_subcommand(arg) {
            is_interactive_tui = false;
        }

        i += 1;
    }

    ArgAnalysis {
        is_interactive_tui,
        explicit_conversation_id,
        has_remote_agent,
    }
}

fn strip_and_inject_conversation_args(args: &[String], conv_id: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 2);
    let mut injected = false;
    let mut i = 0usize;

    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            if !injected {
                out.push("--conversation".to_string());
                out.push(conv_id.to_string());
                injected = true;
            }
            out.extend(args[i..].iter().cloned());
            break;
        }

        if let Some((flag, _)) = arg.split_once('=')
            && matches!(
                flag,
                "--conversation"
                    | "--resume"
                    | "-r"
                    | "--continue"
                    | "-c"
                    | "--prompt-interactive"
                    | "-i"
            )
        {
            i += 1;
            continue;
        }

        if matches!(
            arg,
            "--conversation" | "--resume" | "-r" | "-i" | "--prompt-interactive"
        ) {
            if i + 1 < args.len() && args[i + 1] != "--" {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if matches!(arg, "-c" | "--continue") {
            i += 1;
            continue;
        }

        out.push(args[i].clone());
        i += 1;
    }

    if !injected {
        out.push("--conversation".to_string());
        out.push(conv_id.to_string());
    }
    out
}

fn plan_agy_invocation(
    args: &[String],
    pane_id: Option<u64>,
    env_restore_token: Option<&str>,
    cwd: Option<&str>,
    dirs: ShimDirs<'_>,
    now_secs_val: u64,
    now_ms_val: u64,
) -> Vec<String> {
    let analysis = analyze_agy_args(args);
    if !analysis.is_interactive_tui {
        return args.to_vec();
    }
    let Some(pane) = pane_id.filter(|&p| p > 0) else {
        return args.to_vec();
    };

    if let Some(pdir) = dirs.pending_dir {
        let pending_path = pdir.join(format!("{pane}.json"));
        if pending_path.exists() {
            let parsed = fs::read_to_string(&pending_path)
                .ok()
                .and_then(|txt| serde_json::from_str::<AgyPendingRestore>(&txt).ok());
            if let Some(pending) = parsed {
                if pending.expires_at < now_secs_val {
                    let _ = fs::remove_file(&pending_path);
                } else if pending.pane == pane
                    && env_restore_token == Some(pending.token.as_str())
                    && is_valid_conversation_id(&pending.conversation_id)
                {
                    // One-shot consume of pending restore token only; agy-sessions/<pane>.json stays!
                    let _ = fs::remove_file(&pending_path);

                    if analysis.has_remote_agent
                        || conversation_exists_locally(dirs.app_data_dir, &pending.conversation_id)
                    {
                        let effective_cwd = cwd
                            .filter(|s| !s.trim().is_empty())
                            .map(ToString::to_string)
                            .or(pending.cwd);

                        let existing_title = dirs
                            .sessions_dir
                            .and_then(|sd| fs::read_to_string(sd.join(format!("{pane}.json"))).ok())
                            .and_then(|txt| {
                                serde_json::from_str::<AgyPaneSessionRecord>(&txt).ok()
                            })
                            .filter(|rec| rec.conversation_id == pending.conversation_id)
                            .and_then(|rec| rec.title);

                        let saved_rec = if let Some(sdir) = dirs.sessions_dir {
                            save_pane_session(
                                sdir,
                                pane,
                                &pending.conversation_id,
                                existing_title.clone(),
                                effective_cwd.clone(),
                                "shim_restore",
                                now_ms_val,
                            )
                            .ok()
                        } else {
                            None
                        };

                        if let Some(stdir) = dirs.state_dir {
                            let title_for_state = saved_rec
                                .as_ref()
                                .and_then(|r| r.title.clone())
                                .or(existing_title)
                                .or_else(|| {
                                    read_annotation_title(
                                        dirs.app_data_dir,
                                        &pending.conversation_id,
                                    )
                                });
                            let cwd_for_state =
                                saved_rec.and_then(|r| r.cwd).or(effective_cwd);
                            let _ = write_resumed_pane_hook_state(
                                stdir,
                                pane,
                                &pending.conversation_id,
                                title_for_state,
                                cwd_for_state,
                                dirs.app_data_dir,
                                now_ms_val,
                            );
                        }

                        return strip_and_inject_conversation_args(args, &pending.conversation_id);
                    }

                    if let Some(sdir) = dirs.sessions_dir {
                        let _ = fs::remove_file(sdir.join(format!("{pane}.json")));
                    }
                    return args.to_vec();
                }
            }
        }
    }

    if let Some(ref cid) = analysis.explicit_conversation_id {
        let ann_title = read_annotation_title(dirs.app_data_dir, cid);
        let cwd_opt = cwd.filter(|s| !s.trim().is_empty()).map(ToString::to_string);
        if let Some(sdir) = dirs.sessions_dir {
            let _ = save_pane_session(
                sdir,
                pane,
                cid,
                ann_title.clone(),
                cwd_opt.clone(),
                "shim",
                now_ms_val,
            );
        }
        if let Some(stdir) = dirs.state_dir {
            let state_path = stdir.join(format!("{pane}.json"));
            let prev_cid = fs::read_to_string(&state_path)
                .ok()
                .and_then(|txt| serde_json::from_str::<AgyPaneHookState>(&txt).ok())
                .and_then(|st| st.conversation_id);
            if prev_cid.as_deref() != Some(cid.as_str()) {
                let _ = write_resumed_pane_hook_state(
                    stdir,
                    pane,
                    cid,
                    ann_title,
                    cwd_opt,
                    dirs.app_data_dir,
                    now_ms_val,
                );
            }
        }
    }

    args.to_vec()
}

#[cfg(windows)]
mod win_ctrl {
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;

    type HandlerRoutine = unsafe extern "system" fn(ctrl_type: u32) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<HandlerRoutine>, add: i32) -> i32;
    }

    unsafe extern "system" fn ignore_ctrl_c(ctrl_type: u32) -> i32 {
        if ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT {
            1
        } else {
            0
        }
    }

    pub fn install_ctrl_c_passthrough() {
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(ignore_ctrl_c), 1);
        }
    }
}

fn is_sync_invocation(exe_path: &Path, args: &[String]) -> Option<PathBuf> {
    let stem = exe_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)?;
    if stem != "tern-agy-shim" {
        return None;
    }
    if args.len() >= 2 && args[0] == "--sync-shim" && !args[1].trim().is_empty() {
        Some(PathBuf::from(&args[1]))
    } else {
        None
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Ok(self_exe) = env::current_exe() else {
        eprintln!("tern-agy-shim: cannot resolve current executable path");
        std::process::exit(127);
    };

    if let Some(base_dir) = is_sync_invocation(&self_exe, &args) {
        match sync_shim_into_dir(&self_exe, &base_dir) {
            Ok(active_dir) => {
                println!("{}", strip_verbatim_prefix(&active_dir));
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("tern-agy-shim: sync failed: {e}");
                std::process::exit(1);
            }
        }
    }

    let depth: u32 = env::var("TERN_AGY_SHIM_DEPTH")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let path_var = env::var_os("PATH");
    let fallbacks = default_real_agy_fallbacks();

    let Some(real_agy) = find_real_agy_with(&self_exe, path_var.as_deref(), depth, &fallbacks)
    else {
        eprintln!("tern-agy-shim: cannot locate real agy binary on PATH");
        std::process::exit(127);
    };

    let pane_id = env::var("TERN_PANE")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&id| id > 0);
    let restore_token = env::var("TERN_AGY_RESTORE_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cwd = env::current_dir()
        .ok()
        .map(|p| strip_verbatim_prefix(&p));

    let state_dir = default_state_dir();
    let sessions_dir = default_sessions_dir();
    let pending_dir = default_pending_dir();
    let app_data_dir = default_app_data_dir();

    let final_args = plan_agy_invocation(
        &args,
        pane_id,
        restore_token.as_deref(),
        cwd.as_deref(),
        ShimDirs {
            state_dir: state_dir.as_deref(),
            sessions_dir: sessions_dir.as_deref(),
            pending_dir: pending_dir.as_deref(),
            app_data_dir: app_data_dir.as_deref(),
        },
        now_secs(),
        now_ms(),
    );

    let self_canon = canonical_no_verbatim(&self_exe);
    let self_dir = self_canon.parent();
    let mut cmd = Command::new(&real_agy);
    cmd.args(&final_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .env("TERN_AGY_SHIM_DEPTH", (depth + 1).to_string());
    if let Some(clean_path) = sanitize_child_path(path_var.as_deref(), self_dir) {
        cmd.env("PATH", clean_path);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        eprintln!("tern-agy-shim: failed executing {}: {err}", real_agy.display());
        std::process::exit(127);
    }

    #[cfg(windows)]
    {
        win_ctrl::install_ctrl_c_passthrough();
        match cmd.status() {
            Ok(status) => std::process::exit(status.code().unwrap_or(1)),
            Err(err) => {
                eprintln!("tern-agy-shim: failed executing {}: {err}", real_agy.display());
                std::process::exit(127);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!(
            "tern_agy_shim_test_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn svec(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn analyzes_interactive_vs_noninteractive_args() {
        let a1 = analyze_agy_args(&svec(&["--dangerously-skip-permissions"]));
        assert!(a1.is_interactive_tui);
        assert_eq!(a1.explicit_conversation_id, None);

        let a2 = analyze_agy_args(&svec(&["--model", "models", "--effort", "high"]));
        assert!(a2.is_interactive_tui);

        let a3 = analyze_agy_args(&svec(&["models"]));
        assert!(!a3.is_interactive_tui);

        let a4 = analyze_agy_args(&svec(&["acp", "--process-per-session"]));
        assert!(!a4.is_interactive_tui);

        let a5 = analyze_agy_args(&svec(&["conversations", "list"]));
        assert!(!a5.is_interactive_tui);

        let a6 = analyze_agy_args(&svec(&["-p", "hello"]));
        assert!(!a6.is_interactive_tui);

        let a7 = analyze_agy_args(&svec(&["--print"]));
        assert!(!a7.is_interactive_tui);

        let a8 = analyze_agy_args(&svec(&["--version"]));
        assert!(!a8.is_interactive_tui);

        let a9 = analyze_agy_args(&svec(&["--help"]));
        assert!(!a9.is_interactive_tui);

        let a10 = analyze_agy_args(&svec(&[
            "--dangerously-skip-permissions",
            "--conversation=cf13e11c-e1a3-4f6a-8f38-ef0351c9429a",
        ]));
        assert!(a10.is_interactive_tui);
        assert_eq!(
            a10.explicit_conversation_id.as_deref(),
            Some("cf13e11c-e1a3-4f6a-8f38-ef0351c9429a")
        );

        let a11 = analyze_agy_args(&svec(&[
            "-r",
            "774f93dc-da4c-4ab6-a2f9-4ef7aea743aa",
            "--remote-agent",
        ]));
        assert!(a11.is_interactive_tui);
        assert!(a11.has_remote_agent);
        assert_eq!(
            a11.explicit_conversation_id.as_deref(),
            Some("774f93dc-da4c-4ab6-a2f9-4ef7aea743aa")
        );
    }

    #[test]
    fn strip_and_inject_cleans_stale_session_and_prompt_flags() {
        let cid = "cf13e11c-e1a3-4f6a-8f38-ef0351c9429a";
        let args = svec(&[
            "--dangerously-skip-permissions",
            "--conversation=11111111-1111-1111-1111-111111111111",
            "--resume",
            "22222222-2222-2222-2222-222222222222",
            "-r",
            "33333333-3333-3333-3333-333333333333",
            "-c",
            "--continue",
            "-i",
            "initial prompt",
            "--prompt-interactive=second prompt",
            "--model",
            "Gemini Neon",
            "--add-dir",
            "D:\\Repo2",
        ]);
        let res = strip_and_inject_conversation_args(&args, cid);
        assert_eq!(
            res,
            svec(&[
                "--dangerously-skip-permissions",
                "--model",
                "Gemini Neon",
                "--add-dir",
                "D:\\Repo2",
                "--conversation",
                cid,
            ])
        );
    }

    #[test]
    fn plan_agy_invocation_handles_restore_and_guards() {
        let root = unique_temp_dir("plan");
        let state_dir = root.join("agy-panes");
        let sessions_dir = root.join("agy-sessions");
        let pending_dir = root.join("agy-restore-pending");
        let app_dir = root.join("antigravity-cli");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::create_dir_all(&pending_dir).unwrap();
        fs::create_dir_all(app_dir.join("conversations")).unwrap();
        fs::create_dir_all(app_dir.join("annotations")).unwrap();

        let cid = "cf13e11c-e1a3-4f6a-8f38-ef0351c9429a";
        let old_cid = "99999999-9999-9999-9999-999999999999";
        fs::write(app_dir.join("conversations").join(format!("{cid}.db")), b"db").unwrap();
        fs::write(
            app_dir.join("annotations").join(format!("{cid}.pbtxt")),
            b"title:\"Restored Title\"\n",
        )
        .unwrap();

        let dirs = ShimDirs {
            state_dir: Some(&state_dir),
            sessions_dir: Some(&sessions_dir),
            pending_dir: Some(&pending_dir),
            app_data_dir: Some(&app_dir),
        };

        // Case 5: Non-interactive invocation leaves pending file untouched and args unchanged.
        let pending = AgyPendingRestore {
            pane: 42,
            conversation_id: cid.to_string(),
            token: "tok-1".to_string(),
            cwd: Some("D:\\Repo".to_string()),
            expires_at: 2000,
        };
        write_file_atomic(
            &pending_dir.join("42.json"),
            &serde_json::to_vec(&pending).unwrap(),
        )
        .unwrap();

        for sub in [
            svec(&["models"]),
            svec(&["--version"]),
            svec(&["-p", "hi"]),
            svec(&["acp"]),
        ] {
            let out = plan_agy_invocation(
                &sub,
                Some(42),
                Some("tok-1"),
                Some("D:\\Repo"),
                dirs,
                1000,
                1000_000,
            );
            assert_eq!(out, sub);
            assert!(pending_dir.join("42.json").exists());
        }

        // Case 4: Mismatched token does NOT inject.
        let base_args = svec(&["--dangerously-skip-permissions"]);
        let bad_tok = plan_agy_invocation(
            &base_args,
            Some(42),
            Some("wrong-tok"),
            Some("D:\\Repo"),
            dirs,
            1000,
            1000_000,
        );
        assert_eq!(bad_tok, base_args);
        assert!(pending_dir.join("42.json").exists());

        // Case 1 & 3: Valid pending restore consumes pending file, strips stale flags, keeps session active, writes pane hook state.
        let dirty_args = svec(&[
            "--dangerously-skip-permissions",
            &format!("--conversation={old_cid}"),
            "-i",
            "old prompt",
        ]);
        let restored = plan_agy_invocation(
            &dirty_args,
            Some(42),
            Some("tok-1"),
            Some("D:\\Repo"),
            dirs,
            1000,
            1000_000,
        );
        assert_eq!(
            restored,
            svec(&["--dangerously-skip-permissions", "--conversation", cid])
        );
        assert!(!pending_dir.join("42.json").exists());
        assert!(sessions_dir.join("42.json").exists());

        let sess: AgyPaneSessionRecord =
            serde_json::from_str(&fs::read_to_string(sessions_dir.join("42.json")).unwrap())
                .unwrap();
        assert_eq!(sess.conversation_id, cid);
        assert!(sess.active);

        let hook_st: AgyPaneHookState =
            serde_json::from_str(&fs::read_to_string(state_dir.join("42.json")).unwrap()).unwrap();
        assert_eq!(hook_st.state, "idle");
        assert_eq!(hook_st.event, "SessionResume");
        assert_eq!(hook_st.conversation_id.as_deref(), Some(cid));
        assert_eq!(hook_st.title.as_deref(), Some("Restored Title"));

        // Case 2: Second launch in same pane (pending file gone) does NOT inject --conversation.
        let second = plan_agy_invocation(
            &base_args,
            Some(42),
            Some("tok-1"),
            Some("D:\\Repo"),
            dirs,
            1001,
            1001_000,
        );
        assert_eq!(second, base_args);

        // Case 4b: Expired pending file is deleted without injecting.
        let expired = AgyPendingRestore {
            pane: 42,
            conversation_id: cid.to_string(),
            token: "tok-2".to_string(),
            cwd: None,
            expires_at: 500,
        };
        write_file_atomic(
            &pending_dir.join("42.json"),
            &serde_json::to_vec(&expired).unwrap(),
        )
        .unwrap();
        let exp_out = plan_agy_invocation(
            &base_args,
            Some(42),
            Some("tok-2"),
            Some("D:\\Repo"),
            dirs,
            1000,
            1000_000,
        );
        assert_eq!(exp_out, base_args);
        assert!(!pending_dir.join("42.json").exists());

        // Case 6: Explicit --conversation on normal launch passes through and records session.
        let explicit_cid = "774f93dc-da4c-4ab6-a2f9-4ef7aea743aa";
        let explicit_args = svec(&["--conversation", explicit_cid]);
        let exp_launch = plan_agy_invocation(
            &explicit_args,
            Some(55),
            None,
            Some("D:\\Repo2"),
            dirs,
            1002,
            1002_000,
        );
        assert_eq!(exp_launch, explicit_args);
        let sess55: AgyPaneSessionRecord =
            serde_json::from_str(&fs::read_to_string(sessions_dir.join("55.json")).unwrap())
                .unwrap();
        assert_eq!(sess55.conversation_id, explicit_cid);
        assert_eq!(sess55.source, "shim");

        // Case 7: Deleted conversation ID skips injection safely and removes stale session file.
        let missing_cid = "deadbeef-dead-beef-dead-beefdeadbeef";
        save_pane_session(&sessions_dir, 66, missing_cid, None, None, "hook", 900).unwrap();
        let pending_missing = AgyPendingRestore {
            pane: 66,
            conversation_id: missing_cid.to_string(),
            token: "tok-missing".to_string(),
            cwd: None,
            expires_at: 2000,
        };
        write_file_atomic(
            &pending_dir.join("66.json"),
            &serde_json::to_vec(&pending_missing).unwrap(),
        )
        .unwrap();
        let missing_out = plan_agy_invocation(
            &base_args,
            Some(66),
            Some("tok-missing"),
            Some("D:\\Repo"),
            dirs,
            1000,
            1000_000,
        );
        assert_eq!(missing_out, base_args);
        assert!(!pending_dir.join("66.json").exists());
        assert!(!sessions_dir.join("66.json").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn find_real_agy_and_sanitize_path_skip_shim_dirs() {
        let root = unique_temp_dir("find_agy");
        let self_dir = root.join("shim-v1");
        let other_shim = root.join("shim-v0");
        let real_dir = root.join("real-bin");
        fs::create_dir_all(&self_dir).unwrap();
        fs::create_dir_all(&other_shim).unwrap();
        fs::create_dir_all(&real_dir).unwrap();

        let bin = agy_bin_name();
        let self_exe = self_dir.join(bin);
        let other_exe = other_shim.join(bin);
        let real_exe = real_dir.join(bin);
        fs::write(&self_exe, b"shim1").unwrap();
        fs::write(&other_exe, b"shim0").unwrap();
        fs::write(&real_exe, b"real").unwrap();
        fs::write(other_shim.join(SHIM_MARKER_NAME), SHIM_MARKER_CONTENT).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&self_exe, &other_exe, &real_exe] {
                let mut perms = fs::metadata(p).unwrap().permissions();
                perms.set_mode(0o755);
                fs::set_permissions(p, perms).unwrap();
            }
        }

        let joined = env::join_paths([&self_dir, &other_shim, &real_dir]).unwrap();
        let found = find_real_agy_with(&self_exe, Some(&joined), 0, &[]).unwrap();
        assert!(same_path(&found, &real_exe));

        let sanitized = sanitize_child_path(Some(&joined), Some(&self_dir)).unwrap();
        let kept: Vec<PathBuf> = env::split_paths(&sanitized).collect();
        assert_eq!(kept.len(), 1);
        assert!(same_path(&kept[0], &real_dir));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_shim_into_dir_copies_marker_updates_active_dir_and_prunes_old() {
        let root = unique_temp_dir("sync");
        let src_dir = root.join("src");
        let base_dir = root.join("agy-shim");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(base_dir.join("v0-stale")).unwrap();

        let src_exe = src_dir.join("tern-agy-shim.exe");
        fs::write(&src_exe, b"dummy-shim-binary-bytes").unwrap();

        let active_dir = sync_shim_into_dir(&src_exe, &base_dir).unwrap();
        assert!(active_dir.join(agy_bin_name()).is_file());
        assert!(active_dir.join(SHIM_MARKER_NAME).is_file());
        assert!(!base_dir.join("v0-stale").exists());

        let active_txt = fs::read_to_string(base_dir.join(ACTIVE_DIR_FILE)).unwrap();
        assert_eq!(active_txt.trim(), strip_verbatim_prefix(&active_dir));

        let _ = fs::remove_dir_all(&root);
    }
}
