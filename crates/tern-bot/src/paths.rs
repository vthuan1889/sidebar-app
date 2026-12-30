use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn resolve(explicit: Option<&Path>) -> io::Result<Self> {
        let root = if let Some(p) = explicit {
            p.to_path_buf()
        } else if let Ok(env_dir) = std::env::var("TERN_BOT_DATA_DIR")
            && !env_dir.trim().is_empty()
        {
            PathBuf::from(env_dir.trim())
        } else {
            let home = std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(PathBuf::from)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "cannot resolve home directory (USERPROFILE/HOME unset)",
                    )
                })?;
            home.join(".tern-bots")
        };
        Ok(Self { root })
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("bots.db")
    }

    pub fn bots_root(&self) -> PathBuf {
        self.root.join("bots")
    }

    pub fn bot_home(&self, slug: &str) -> PathBuf {
        self.bots_root().join(slug)
    }

    pub fn daemon_endpoint_path(&self) -> PathBuf {
        self.root.join("daemon.json")
    }

    pub fn daemon_token_path(&self) -> PathBuf {
        self.root.join("daemon.token")
    }

    pub fn dist_root(&self) -> PathBuf {
        self.root.join("dist")
    }

    pub fn dist_bin_path(&self, build_id: &str, os: &str, arch: &str) -> PathBuf {
        let bin_name = if os == "windows" {
            "tern-bot.exe"
        } else {
            "tern-bot"
        };
        let safe_id: String = build_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '+' || c == '-' || c == '_' { c } else { '_' })
            .collect();
        self.dist_root()
            .join(safe_id)
            .join(format!("{os}-{arch}"))
            .join(bin_name)
    }

    pub fn ensure_base_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(self.bots_root())?;
        Ok(())
    }
}

pub fn now_unix_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn today_iso_date() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

pub fn local_host_name() -> String {
    for key in ["TERN_BOT_HOST_NAME", "COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    #[cfg(unix)]
    {
        use std::sync::OnceLock;
        static UNIX_HOST: OnceLock<Option<String>> = OnceLock::new();
        let resolved = UNIX_HOST.get_or_init(|| {
            if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/hostname") {
                let h = raw.trim();
                if !h.is_empty() && !h.eq_ignore_ascii_case("local") {
                    return Some(h.to_string());
                }
            }
            if let Ok(raw) = fs::read_to_string("/etc/hostname")
                && let Some(line) = raw.lines().map(str::trim).find(|l| !l.is_empty())
                && !line.eq_ignore_ascii_case("local")
            {
                return Some(line.to_string());
            }
            if let Ok(out) = std::process::Command::new("hostname").output()
                && out.status.success()
            {
                let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !h.is_empty() && !h.eq_ignore_ascii_case("local") {
                    return Some(h);
                }
            }
            None
        });
        if let Some(h) = resolved {
            return h.clone();
        }
    }
    "local".to_string()
}

pub fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn is_win_drive_root(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
}

pub fn clean_dir_lexical(raw: &str) -> Option<String> {
    let s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`')).trim();
    if s.is_empty() {
        return None;
    }
    let mut cleaned = s.to_string();
    while cleaned.len() > 1
        && (cleaned.ends_with('/') || cleaned.ends_with('\\'))
        && !is_win_drive_root(&cleaned)
    {
        cleaned.pop();
    }
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

pub fn expand_tilde_and_clean_dir(raw: &str) -> Option<String> {
    let s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`')).trim();
    if s.is_empty() {
        return None;
    }
    let expanded: String = if s == "~" {
        user_home_dir()?.to_string_lossy().to_string()
    } else if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        let mut base = user_home_dir()?;
        if !rest.is_empty() {
            base = base.join(rest);
        }
        base.to_string_lossy().to_string()
    } else {
        s.to_string()
    };
    clean_dir_lexical(&expanded)
}

pub fn dir_compare_key(path: &str) -> String {
    let mut s = path.trim().to_string();
    if let Some(rest) = s.strip_prefix("\\\\?\\") {
        s = rest.to_string();
    }
    let had_backslash = s.contains('\\');
    s = s.replace('\\', "/");

    let is_unc = s.starts_with("//") && !s.starts_with("///");
    let sb = s.as_bytes();
    let starts_with_drive = sb.len() >= 2 && sb[0].is_ascii_alphabetic() && sb[1] == b':';

    let (prefix, rest, is_abs) = if is_unc {
        let after = &s[2..];
        let mut segs = after.split('/').filter(|seg| !seg.is_empty());
        match (segs.next(), segs.next()) {
            (Some(server), Some(share)) => {
                let mut rest_parts: Vec<&str> = segs.collect();
                let tail = if rest_parts.is_empty() {
                    ""
                } else {
                    rest_parts.clear();
                    // Re-slice from original after server/share so internal slashes stay intact.
                    let s_after = after.trim_start_matches('/');
                    let idx1 = s_after.find('/').unwrap_or(s_after.len());
                    let after_srv = s_after[idx1..].trim_start_matches('/');
                    let idx2 = after_srv.find('/').unwrap_or(after_srv.len());
                    &after_srv[idx2..]
                };
                (format!("//{server}/{share}"), tail, true)
            }
            _ => ("//".to_string(), after, true),
        }
    } else if starts_with_drive {
        if sb.len() >= 3 && sb[2] == b'/' {
            (format!("{}:/", sb[0] as char), &s[3..], true)
        } else {
            (format!("{}:", sb[0] as char), &s[2..], false)
        }
    } else if s.starts_with('/') {
        ("/".to_string(), &s[1..], true)
    } else {
        (String::new(), s.as_str(), false)
    };

    let mut parts: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if let Some(&last) = parts.last()
                && last != ".."
            {
                parts.pop();
            } else if !is_abs && !is_unc {
                parts.push("..");
            }
            continue;
        }
        parts.push(seg);
    }

    let mut norm = if prefix.is_empty() {
        parts.join("/")
    } else if parts.is_empty() {
        prefix
    } else if prefix.ends_with('/') {
        format!("{prefix}{}", parts.join("/"))
    } else {
        format!("{prefix}/{}", parts.join("/"))
    };

    while norm.len() > 1 && norm.ends_with('/') {
        let nb = norm.as_bytes();
        if (nb.len() == 2 && nb[0] == b'/' && nb[1] == b'/')
            || (nb.len() == 3 && nb[0].is_ascii_alphabetic() && nb[1] == b':' && nb[2] == b'/')
        {
            break;
        }
        norm.pop();
    }

    let is_win_style = is_unc
        || had_backslash
        || starts_with_drive
        || (cfg!(windows) && !norm.starts_with('/'));
    if is_win_style {
        norm = norm.to_ascii_lowercase();
    }
    norm
}

pub fn is_fs_root_key(key: &str) -> bool {
    if key.is_empty() || key == "/" || key == "//" {
        return true;
    }
    let b = key.as_bytes();
    (b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || (b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/')
}

pub fn is_strict_subpath_key(child_key: &str, parent_key: &str) -> bool {
    if parent_key.is_empty() || child_key.len() <= parent_key.len() {
        return false;
    }
    if !child_key.starts_with(parent_key) {
        return false;
    }
    parent_key.ends_with('/') || child_key.as_bytes().get(parent_key.len()) == Some(&b'/')
}

pub const MAX_WORKING_DIRS: usize = 16;

fn dedup_and_prune_working_dirs(
    entries: Vec<(String, String)>,
    exclude_keys: &[String],
    max_len: usize,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut deduped: Vec<(String, String)> = Vec::new();
    for (clean, key) in entries {
        if is_fs_root_key(&key) {
            continue;
        }
        if exclude_keys
            .iter()
            .any(|ek| key == *ek || is_strict_subpath_key(&key, ek))
        {
            continue;
        }
        if !seen.insert(key.clone()) {
            continue;
        }
        deduped.push((clean, key));
    }

    let mut out = Vec::new();
    for (i, (clean, key)) in deduped.iter().enumerate() {
        let has_ancestor = deduped
            .iter()
            .enumerate()
            .any(|(j, (_, other_key))| j != i && is_strict_subpath_key(key, other_key));
        if has_ancestor {
            continue;
        }
        out.push(clean.clone());
        if out.len() >= max_len {
            break;
        }
    }
    out
}

pub fn normalize_working_dirs(dirs: &[String], bot_home: &Path) -> Vec<String> {
    let mut exclude_keys = vec![dir_compare_key(&bot_home.to_string_lossy())];
    if let Ok(canon) = fs::canonicalize(bot_home) {
        let ck = dir_compare_key(&canon.to_string_lossy());
        if !exclude_keys.contains(&ck) {
            exclude_keys.push(ck);
        }
    }
    let entries: Vec<(String, String)> = dirs
        .iter()
        .filter_map(|raw| {
            let clean = expand_tilde_and_clean_dir(raw)?;
            let key = dir_compare_key(&clean);
            Some((clean, key))
        })
        .collect();
    dedup_and_prune_working_dirs(entries, &exclude_keys, MAX_WORKING_DIRS)
}

pub fn prune_working_dirs_lexical(dirs: &[String], home_dir: Option<&str>) -> Vec<String> {
    let exclude_keys: Vec<String> = home_dir
        .and_then(clean_dir_lexical)
        .map(|h| vec![dir_compare_key(&h)])
        .unwrap_or_default();
    let entries: Vec<(String, String)> = dirs
        .iter()
        .filter_map(|raw| {
            let clean = clean_dir_lexical(raw)?;
            let key = dir_compare_key(&clean);
            Some((clean, key))
        })
        .collect();
    dedup_and_prune_working_dirs(entries, &exclude_keys, MAX_WORKING_DIRS)
}

pub fn atomic_write_text(path: &Path, content: &str, private_mode: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), now_unix_ms()));
    fs::write(&tmp, content.as_bytes())?;
    #[cfg(unix)]
    if private_mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = private_mode;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TBL[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TBL[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TBL[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TBL[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() % 4 != 0 {
        return Err("invalid base64 length".into());
    }
    fn val(b: u8) -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' | b'-' => Ok(62),
            b'/' | b'_' => Ok(63),
            _ => Err(format!("invalid base64 byte '{}'", b as char)),
        }
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let v0 = val(chunk[0])? as u32;
        let v1 = val(chunk[1])? as u32;
        let p2 = chunk[2] == b'=';
        let p3 = chunk[3] == b'=';
        let v2 = if p2 { 0 } else { val(chunk[2])? as u32 };
        let v3 = if p3 { 0 } else { val(chunk[3])? as u32 };
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xff) as u8);
        if !p2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if !p3 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}
