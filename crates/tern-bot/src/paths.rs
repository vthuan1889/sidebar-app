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

pub fn expand_tilde_and_clean_dir(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`')).trim();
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
    s = expanded.trim();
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

pub fn dir_compare_key(path: &str) -> String {
    let mut s = path.trim().to_string();
    if let Some(rest) = s.strip_prefix("\\\\?\\") {
        s = rest.to_string();
    }
    s = s.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        let b = s.as_bytes();
        if b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
            break;
        }
        s.pop();
    }
    let is_win_style = cfg!(windows) || {
        let b = s.as_bytes();
        b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
    };
    if is_win_style {
        s = s.to_ascii_lowercase();
    }
    s
}

pub const MAX_WORKING_DIRS: usize = 16;

pub fn normalize_working_dirs(dirs: &[String], bot_home: &Path) -> Vec<String> {
    let home_key = dir_compare_key(&bot_home.to_string_lossy());
    let home_canon_key = fs::canonicalize(bot_home)
        .ok()
        .map(|p| dir_compare_key(&p.to_string_lossy()));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for raw in dirs {
        let Some(clean) = expand_tilde_and_clean_dir(raw) else {
            continue;
        };
        let key = dir_compare_key(&clean);
        if key == home_key || home_canon_key.as_deref() == Some(key.as_str()) {
            continue;
        }
        if !seen.insert(key) {
            continue;
        }
        out.push(clean);
        if out.len() >= MAX_WORKING_DIRS {
            break;
        }
    }
    out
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
