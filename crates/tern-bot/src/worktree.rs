use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeReleaseOutcome {
    pub removed: bool,
    pub preserved_dirty: bool,
    pub branch_deleted: bool,
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(cwd).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("git_exec_failed ({}): {e}", args.join(" ")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "git_failed ({}): {}",
            args.join(" "),
            if stderr.is_empty() { stdout } else { stderr }
        ))
    }
}

pub fn git_repo_root(path: &Path) -> Result<PathBuf, String> {
    let top = run_git(path, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(top))
}

pub fn git_common_dir(repo_path: &Path) -> Result<PathBuf, String> {
    let raw = run_git(repo_path, &["rev-parse", "--git-common-dir"])?;
    let p = PathBuf::from(&raw);
    if p.is_absolute() {
        Ok(p)
    } else {
        Ok(repo_path.join(p))
    }
}

pub fn ensure_exclude_entry(repo_path: &Path) -> Result<(), String> {
    let common_dir = git_common_dir(repo_path)?;
    let info_dir = common_dir.join("info");
    fs::create_dir_all(&info_dir).map_err(|e| format!("create git info dir failed: {e}"))?;
    let exclude_path = info_dir.join("exclude");
    let existing = fs::read_to_string(&exclude_path).unwrap_or_default();
    let already = existing
        .lines()
        .any(|l| l.trim() == ".tern-bots/" || l.trim() == ".tern-bots");
    if !already {
        let mut next = existing;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(".tern-bots/\n");
        fs::write(&exclude_path, next).map_err(|e| format!("write git exclude failed: {e}"))?;
    }
    Ok(())
}

pub fn create_worktree(repo_path: &Path, dispatch_id: &str) -> Result<(PathBuf, String), String> {
    let root = git_repo_root(repo_path)?;
    ensure_exclude_entry(&root)?;
    let wt_base = root.join(".tern-bots").join("worktrees");
    fs::create_dir_all(&wt_base).map_err(|e| format!("create worktree dir failed: {e}"))?;
    let wt_path = wt_base.join(dispatch_id);
    let branch = format!("bot/{dispatch_id}");
    let wt_str = wt_path.to_string_lossy().to_string();
    run_git(&root, &["worktree", "add", "-b", &branch, &wt_str, "HEAD"])?;
    Ok((wt_path, branch))
}

pub fn is_worktree_dirty(worktree_path: &Path) -> Result<bool, String> {
    if !worktree_path.exists() {
        return Ok(false);
    }
    let status = run_git(worktree_path, &["status", "--porcelain"])?;
    Ok(!status.trim().is_empty())
}

pub fn remove_worktree(
    repo_path: &Path,
    worktree_path: &Path,
    branch: Option<&str>,
    force: bool,
    delete_branch: bool,
) -> Result<WorktreeReleaseOutcome, String> {
    let root = git_repo_root(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    if worktree_path.exists() {
        if !force && is_worktree_dirty(worktree_path)? {
            return Ok(WorktreeReleaseOutcome {
                removed: false,
                preserved_dirty: true,
                branch_deleted: false,
            });
        }
        let wt_str = worktree_path.to_string_lossy().to_string();
        if force {
            run_git(&root, &["worktree", "remove", "--force", &wt_str])?;
        } else {
            run_git(&root, &["worktree", "remove", &wt_str])?;
        }
    }
    let _ = run_git(&root, &["worktree", "prune"]);

    let mut branch_deleted = false;
    if delete_branch
        && let Some(b) = branch
        && !b.trim().is_empty()
    {
        let flag = if force { "-D" } else { "-d" };
        if run_git(&root, &["branch", flag, b]).is_ok() {
            branch_deleted = true;
        }
    }

    Ok(WorktreeReleaseOutcome {
        removed: true,
        preserved_dirty: false,
        branch_deleted,
    })
}
