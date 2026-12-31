use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use tern_bot_proto::{HostTransportKind, HubToBridge, RemoteInstallState, UiCommandOp};

use crate::hub::Hub;
use crate::paths::{base64_encode, now_unix_ms};
use crate::transport::detect::classify_host_transport;
use crate::transport::ssh::resolve_ssh_target;
use crate::version;

pub const INSTALL_OK_MARKER: &str = "__TERN_BOT_INSTALL_OK__";
pub const PROBE_MARKER: &str = "__TB_PROBE__";
pub const PLUGIN_ID: &str = "sidebar-app";
pub const PLUGIN_SYNC_FILE: &str = ".sidebar-app-sync.json";
pub const PLUGIN_ARCHIVE_NAME: &str = "sidebar-app-plugin.tar.gz";
const MAX_CONCURRENT_INSTALLS: usize = 2;
const DEFAULT_RELEASE_REPO: &str = "vthuan1889/sidebar-app";
const PLUGIN_STAMP_TTL: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallChannel {
    Ssh,
    TernRelay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteProbeInfo {
    pub os: String,
    pub arch: String,
    pub home_dir: String,
    pub has_cargo: bool,
    pub has_docker: bool,
    pub installed_build_id: Option<String>,
    pub remote_bin_path: String,
    pub channel: InstallChannel,
    pub tern_bin: Option<String>,
    pub installed_plugin_version: Option<String>,
    pub plugin_linked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalPluginStatus {
    pub has_tern: bool,
    pub plugin_linked: bool,
    pub installed_stamp: Option<String>,
}

#[derive(Default)]
pub struct RemoteInstallCoordinator {
    in_flight: Mutex<HashSet<String>>,
    conc_lock: Mutex<usize>,
    conc_cv: Condvar,
    build_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

struct HostFlightGuard {
    coord: Arc<RemoteInstallCoordinator>,
    key: String,
}

impl Drop for HostFlightGuard {
    fn drop(&mut self) {
        self.coord.in_flight.lock().unwrap().remove(&self.key);
    }
}

struct ConcurrencyPermit {
    coord: Arc<RemoteInstallCoordinator>,
}

impl Drop for ConcurrencyPermit {
    fn drop(&mut self) {
        let mut active = self.coord.conc_lock.lock().unwrap();
        *active = active.saturating_sub(1);
        self.coord.conc_cv.notify_one();
    }
}

impl RemoteInstallCoordinator {
    fn try_enter(self: &Arc<Self>, host_name: &str) -> Option<Arc<HostFlightGuard>> {
        let key = host_name.to_ascii_lowercase();
        let mut guard = self.in_flight.lock().unwrap();
        if !guard.insert(key.clone()) {
            return None;
        }
        Some(Arc::new(HostFlightGuard {
            coord: Arc::clone(self),
            key,
        }))
    }

    fn acquire_concurrency_slot(self: &Arc<Self>) -> ConcurrencyPermit {
        let mut active = self.conc_lock.lock().unwrap();
        while *active >= MAX_CONCURRENT_INSTALLS {
            active = self.conc_cv.wait(active).unwrap();
        }
        *active += 1;
        ConcurrencyPermit {
            coord: Arc::clone(self),
        }
    }

    pub fn is_in_flight(&self, host_name: &str) -> bool {
        self.in_flight
            .lock()
            .unwrap()
            .contains(&host_name.to_ascii_lowercase())
    }

    pub fn in_flight_hosts(&self) -> Vec<String> {
        self.in_flight.lock().unwrap().iter().cloned().collect()
    }

    pub fn acquire_build_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut locks = self.build_locks.lock().unwrap();
        Arc::clone(locks.entry(key.to_string()).or_insert_with(|| Arc::new(Mutex::new(()))))
    }
}

pub fn normalize_os(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    if low.contains("linux") {
        "linux".into()
    } else if low.contains("darwin") || low.contains("macos") {
        "macos".into()
    } else if low.contains("windows")
        || low.contains("mingw")
        || low.contains("msys")
        || low.contains("cygwin")
    {
        "windows".into()
    } else {
        low
    }
}

pub fn normalize_arch(raw: &str) -> String {
    let low = raw.trim().to_ascii_lowercase();
    match low.as_str() {
        "x86_64" | "amd64" | "x64" => "x86_64".into(),
        "aarch64" | "arm64" => "aarch64".into(),
        _ => low,
    }
}

pub fn default_remote_bin_path(os: &str, home_dir: &str) -> String {
    if os == "windows" {
        let h = home_dir.trim_end_matches(['\\', '/']);
        format!("{h}\\.tern-bots\\bin\\tern-bot.exe")
    } else {
        let h = home_dir.trim_end_matches('/');
        format!("{h}/.tern-bots/bin/tern-bot")
    }
}

pub fn release_asset_name(os: &str, arch: &str) -> Option<String> {
    match (os, arch) {
        ("linux", "x86_64") => Some("tern-bot-linux-x86_64".into()),
        ("linux", "aarch64") => Some("tern-bot-linux-aarch64".into()),
        ("windows", "x86_64") => Some("tern-bot-windows-x86_64.exe".into()),
        ("macos", "aarch64") => Some("tern-bot-macos-aarch64".into()),
        ("macos", "x86_64") => Some("tern-bot-macos-x86_64".into()),
        _ => None,
    }
}

pub fn parse_probe_output(raw: &str, channel: InstallChannel) -> Option<RemoteProbeInfo> {
    for line in raw.lines() {
        let idx = match line.find(PROBE_MARKER) {
            Some(i) => i,
            None => continue,
        };
        let slice = line[idx..].trim();
        let parts: Vec<&str> = slice.split('|').collect();
        if parts.len() < 7 {
            continue;
        }
        let os = normalize_os(parts[1]);
        let arch = normalize_arch(parts[2]);
        if !matches!(os.as_str(), "linux" | "macos" | "windows")
            || !matches!(arch.as_str(), "x86_64" | "aarch64")
        {
            continue;
        }
        let home_dir = parts[3].trim().to_string();
        let has_cargo = parts[4].trim() == "1";
        let installed_build_id = version::parse_build_id(parts[5]);
        let raw_bin = parts[6].trim();
        let has_docker = parts.get(7).map(|s| s.trim() == "1").unwrap_or(false);
        let tern_bin = parts
            .get(8)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let installed_plugin_version = parts
            .get(9)
            .map(|s| s.trim())
            .filter(|s| is_valid_plugin_stamp(s))
            .map(ToString::to_string);
        let plugin_linked = parts.get(10).map(|s| s.trim() == "1").unwrap_or(false);
        let remote_bin_path = if raw_bin.is_empty() {
            default_remote_bin_path(&os, &home_dir)
        } else {
            raw_bin.to_string()
        };
        return Some(RemoteProbeInfo {
            os,
            arch,
            home_dir,
            has_cargo,
            has_docker,
            installed_build_id,
            remote_bin_path,
            channel,
            tern_bin,
            installed_plugin_version,
            plugin_linked,
        });
    }
    None
}

pub fn find_workspace_root() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("TERN_BOT_SOURCE_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir.trim());
        if is_valid_workspace_root(&p) {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if is_valid_workspace_root(anc) {
                return Some(anc.to_path_buf());
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors() {
            if is_valid_workspace_root(anc) {
                return Some(anc.to_path_buf());
            }
        }
    }
    None
}

fn is_valid_workspace_root(dir: &Path) -> bool {
    dir.join("crates/tern-bot/Cargo.toml").is_file()
        && dir.join("crates/tern-bot-proto/Cargo.toml").is_file()
}

fn is_valid_plugin_dir(dir: &Path) -> bool {
    let manifest = dir.join("plugin.toml");
    if !manifest.is_file() {
        return false;
    }
    fs::read_to_string(&manifest)
        .map(|s| s.lines().any(|l| {
            let t = l.trim();
            t == "id = \"sidebar-app\"" || t == "id=\"sidebar-app\""
        }))
        .unwrap_or(false)
}

pub fn is_valid_plugin_stamp(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    if let Some((ver, hex)) = s.split_once('+') {
        return !ver.is_empty()
            && ver.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            && hex.len() == 12
            && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let mut parts = s.split('.');
    let Some(a) = parts.next() else { return false };
    let Some(b) = parts.next() else { return false };
    let Some(c) = parts.next() else { return false };
    !a.is_empty()
        && !b.is_empty()
        && !c.is_empty()
        && a.bytes().all(|ch| ch.is_ascii_digit())
        && b.bytes().all(|ch| ch.is_ascii_digit())
        && c.bytes().all(|ch| ch.is_ascii_digit() || ch == b'-' || ch.is_ascii_alphabetic())
}

pub fn parse_plugin_version(plugin_dir: &Path) -> String {
    let manifest = plugin_dir.join("plugin.toml");
    let Ok(text) = fs::read_to_string(&manifest) else {
        return "0.0.0".into();
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let cleaned = val.trim().trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() {
                    return cleaned.to_string();
                }
            }
        }
    }
    "0.0.0".into()
}

pub fn plugin_semver(stamp_or_ver: &str) -> &str {
    stamp_or_ver.split_once('+').map(|(v, _)| v).unwrap_or(stamp_or_ver)
}

fn local_tern_plugins_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|v| PathBuf::from(v).join("Tern").join("plugins"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|v| {
            PathBuf::from(v)
                .join("Library")
                .join("Application Support")
                .join("Tern")
                .join("plugins")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
            Some(PathBuf::from(xdg).join("tern").join("plugins"))
        } else {
            std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".config").join("tern").join("plugins"))
        }
    }
}

fn resolve_linked_or_installed_plugin_dir(plugins_dir: &Path) -> Option<(PathBuf, bool)> {
    let link_file = plugins_dir.join(format!("{PLUGIN_ID}.path"));
    if link_file.is_file() {
        if let Ok(raw) = fs::read_to_string(&link_file) {
            let target = PathBuf::from(raw.trim());
            if is_valid_plugin_dir(&target) {
                return Some((target, true));
            }
        }
        return None;
    }
    let inst_dir = plugins_dir.join(PLUGIN_ID);
    if is_valid_plugin_dir(&inst_dir) {
        return Some((inst_dir, false));
    }
    None
}

pub fn find_plugin_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("TERN_SIDEBAR_PLUGIN_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir.trim());
        if is_valid_plugin_dir(&p) {
            return Some(p);
        }
    }
    if let Some(ws) = find_workspace_root() {
        let p = ws.join("plugin");
        if is_valid_plugin_dir(&p) {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("../../plugin");
        if is_valid_plugin_dir(&p) {
            return Some(p);
        }
    }
    if let Some(plugins_dir) = local_tern_plugins_dir()
        && let Some((p, _linked)) = resolve_linked_or_installed_plugin_dir(&plugins_dir)
    {
        return Some(p);
    }
    None
}

fn normalize_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn is_skipped_plugin_dir(name: &str) -> bool {
    matches!(name, ".git" | "tests" | "target" | "__pycache__")
}

fn is_skipped_plugin_file(name: &str) -> bool {
    matches!(name, "tern.d.luau" | ".tern-origin.json" | PLUGIN_SYNC_FILE)
}

fn collect_plugin_stamp_files(
    dir: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)
        .map_err(|e| format!("read plugin dir '{}': {e}", dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for ent in entries {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            if !is_skipped_plugin_dir(&name) {
                collect_plugin_stamp_files(&path, &rel, out)?;
            }
        } else if path.is_file() && !is_skipped_plugin_file(&name) {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase());
            if matches!(ext.as_deref(), Some("toml" | "luau" | "css")) {
                out.push((rel, path));
            }
        }
    }
    Ok(())
}

pub fn compute_plugin_stamp(plugin_dir: &Path) -> Result<String, String> {
    if !is_valid_plugin_dir(plugin_dir) {
        return Err(format!(
            "'{}' is not a valid sidebar-app plugin directory",
            plugin_dir.display()
        ));
    }
    let ver = parse_plugin_version(plugin_dir);
    let mut files = Vec::new();
    collect_plugin_stamp_files(plugin_dir, "", &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (rel, abs) in &files {
        let raw = fs::read(abs)
            .map_err(|e| format!("read plugin file '{}': {e}", abs.display()))?;
        let norm = normalize_lf(&raw);
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update(&norm);
        hasher.update([0u8]);
    }
    let digest = hasher.finalize();
    let short_hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(format!("{ver}+{short_hex}"))
}

fn plugin_stamp_cache() -> &'static Mutex<Option<(Instant, Option<String>)>> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Option<String>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub fn invalidate_plugin_stamp_cache() {
    if let Ok(mut g) = plugin_stamp_cache().lock() {
        *g = None;
    }
}

pub fn local_plugin_stamp_cached() -> Option<String> {
    if let Ok(g) = plugin_stamp_cache().lock()
        && let Some((ts, ref val)) = *g
        && ts.elapsed() < PLUGIN_STAMP_TTL
    {
        return val.clone();
    }
    let computed = find_plugin_dir().and_then(|d| compute_plugin_stamp(&d).ok());
    if let Ok(mut g) = plugin_stamp_cache().lock() {
        *g = Some((Instant::now(), computed.clone()));
    }
    computed
}

pub fn combined_target_key() -> String {
    format!(
        "{}|{}",
        version::BUILD_ID,
        local_plugin_stamp_cached().unwrap_or_default()
    )
}

fn find_local_tern_bin() -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        let bin_name = if cfg!(windows) { "tern.exe" } else { "tern" };
        for dir in std::env::split_paths(&paths) {
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(la) = std::env::var_os("LOCALAPPDATA") {
            let c = PathBuf::from(la).join("Programs").join("Tern").join("tern.exe");
            if c.is_file() {
                return Some(c);
            }
        }
        if let Some(up) = std::env::var_os("USERPROFILE") {
            let c = PathBuf::from(up).join(".local").join("bin").join("tern.exe");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(h) = std::env::var_os("HOME") {
            let home = PathBuf::from(h);
            for rel in [".local/bin/tern", ".tern/bin/tern"] {
                let c = home.join(rel);
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        for abs in ["/usr/local/bin/tern", "/opt/homebrew/bin/tern"] {
            let c = PathBuf::from(abs);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

pub fn read_plugin_sync_stamp(plugin_dir: &Path) -> Option<String> {
    let sync_file = plugin_dir.join(PLUGIN_SYNC_FILE);
    let raw = fs::read_to_string(&sync_file).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("stamp")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_plugin_stamp(s))
        .map(ToString::to_string)
}

pub fn detect_local_installed_plugin_status() -> LocalPluginStatus {
    let has_tern = find_local_tern_bin().is_some();
    let Some(plugins_dir) = local_tern_plugins_dir() else {
        return LocalPluginStatus {
            has_tern,
            ..Default::default()
        };
    };
    let link_file = plugins_dir.join(format!("{PLUGIN_ID}.path"));
    if link_file.is_file() {
        let linked_stamp = fs::read_to_string(&link_file)
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| is_valid_plugin_dir(p))
            .and_then(|p| compute_plugin_stamp(&p).ok());
        return LocalPluginStatus {
            has_tern,
            plugin_linked: true,
            installed_stamp: linked_stamp,
        };
    }
    let inst_dir = plugins_dir.join(PLUGIN_ID);
    let installed_stamp = if is_valid_plugin_dir(&inst_dir) {
        read_plugin_sync_stamp(&inst_dir).or_else(|| compute_plugin_stamp(&inst_dir).ok())
    } else {
        None
    };
    LocalPluginStatus {
        has_tern,
        plugin_linked: false,
        installed_stamp,
    }
}

pub fn pack_plugin_tarball(plugin_dir: &Path, stamp: &str) -> Result<Vec<u8>, String> {
    if !is_valid_plugin_dir(plugin_dir) {
        return Err(format!(
            "'{}' is not a valid sidebar-app plugin directory",
            plugin_dir.display()
        ));
    }
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut tar = tar::Builder::new(encoder);

    append_plugin_dir_filtered(&mut tar, plugin_dir, "")?;

    let ver = plugin_semver(stamp);
    let sync_json = serde_json::json!({
        "stamp": stamp,
        "version": ver,
        "synced_at": now_unix_ms(),
    })
    .to_string();
    let sync_bytes = sync_json.as_bytes();
    let mut h = tar::Header::new_gnu();
    h.set_size(sync_bytes.len() as u64);
    h.set_mode(0o644);
    h.set_mtime(0);
    h.set_cksum();
    tar.append_data(&mut h, PLUGIN_SYNC_FILE, sync_bytes)
        .map_err(|e| format!("tar append {PLUGIN_SYNC_FILE}: {e}"))?;

    let enc = tar
        .into_inner()
        .map_err(|e| format!("finalize plugin tar failed: {e}"))?;
    enc.finish()
        .map_err(|e| format!("finish plugin gzip failed: {e}"))
}

fn append_plugin_dir_filtered<W: Write>(
    tar: &mut tar::Builder<W>,
    abs_dir: &Path,
    rel_prefix: &str,
) -> Result<(), String> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(abs_dir)
        .map_err(|e| format!("read plugin dir '{}': {e}", abs_dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for ent in entries {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}/{name}")
        };
        if path.is_dir() {
            if is_skipped_plugin_dir(&name) {
                continue;
            }
            append_plugin_dir_filtered(tar, &path, &rel)?;
        } else if path.is_file() {
            if is_skipped_plugin_file(&name) || name.ends_with(".db") || name.ends_with(".png") {
                continue;
            }
            let bytes = fs::read(&path)
                .map_err(|e| format!("read plugin file '{}': {e}", path.display()))?;
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(0);
            h.set_cksum();
            tar.append_data(&mut h, &rel, &bytes[..])
                .map_err(|e| format!("tar append plugin '{rel}': {e}"))?;
        }
    }
    Ok(())
}

pub fn pack_minimal_source_tarball(workspace_root: &Path) -> Result<Vec<u8>, String> {
    if !is_valid_workspace_root(workspace_root) {
        return Err("workspace_root does not contain crates/tern-bot and crates/tern-bot-proto".into());
    }
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut tar = tar::Builder::new(encoder);

    let root_toml = b"[workspace]\nmembers = [\"crates/tern-bot-proto\", \"crates/tern-bot\"]\nresolver = \"2\"\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 4\nstrip = \"symbols\"\n";
    let mut header = tar::Header::new_gnu();
    header.set_size(root_toml.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(0);
    header.set_cksum();
    tar.append_data(&mut header, "Cargo.toml", &root_toml[..])
        .map_err(|e| format!("tar append Cargo.toml: {e}"))?;

    for sub in ["crates/tern-bot-proto", "crates/tern-bot"] {
        let abs_sub = workspace_root.join(sub);
        append_dir_filtered(&mut tar, &abs_sub, sub)?;
    }

    let enc = tar
        .into_inner()
        .map_err(|e| format!("finalize tar failed: {e}"))?;
    enc.finish()
        .map_err(|e| format!("finish gzip failed: {e}"))
}

fn append_dir_filtered<W: Write>(
    tar: &mut tar::Builder<W>,
    abs_dir: &Path,
    rel_prefix: &str,
) -> Result<(), String> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(abs_dir)
        .map_err(|e| format!("read dir '{}': {e}", abs_dir.display()))?
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for ent in entries {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name == "target" || name == ".git" || name.ends_with(".db") || name.ends_with(".png") {
            continue;
        }
        let rel = format!("{rel_prefix}/{name}");
        if path.is_dir() {
            append_dir_filtered(tar, &path, &rel)?;
        } else if path.is_file() {
            let bytes = fs::read(&path)
                .map_err(|e| format!("read source file '{}': {e}", path.display()))?;
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(0);
            h.set_cksum();
            tar.append_data(&mut h, &rel, &bytes[..])
                .map_err(|e| format!("tar append '{rel}': {e}"))?;
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("write temp binary failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename binary failed: {e}"))?;
    Ok(())
}

const POSIX_PROBE_SCRIPT: &str = "\
u=$(uname -s 2>/dev/null || echo unknown)\n\
case \"$u\" in MINGW*|MSYS*|CYGWIN*) exit 1;; esac\n\
m=$(uname -m 2>/dev/null || echo unknown)\n\
hc=0\n\
if command -v cargo >/dev/null 2>&1 || [ -x \"$HOME/.cargo/bin/cargo\" ]; then hc=1; fi\n\
hd=0\n\
if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then hd=1; fi\n\
bin=\"$HOME/.tern-bots/bin/tern-bot\"\n\
if [ ! -x \"$bin\" ]; then bin=$(command -v tern-bot 2>/dev/null || true); fi\n\
bid=\"\"\n\
if [ -n \"$bin\" ]; then bid=$(\"$bin\" build-id 2>/dev/null || \"$bin\" --version 2>/dev/null || true); fi\n\
tbin=$(command -v tern 2>/dev/null || true)\n\
if [ -z \"$tbin\" ]; then\n\
  for c in \"$HOME/.local/bin/tern\" \"$HOME/.tern/bin/tern\" /usr/local/bin/tern /opt/homebrew/bin/tern; do\n\
    if [ -x \"$c\" ]; then tbin=\"$c\"; break; fi\n\
  done\n\
fi\n\
if [ \"$u\" = \"Darwin\" ]; then pdir=\"$HOME/Library/Application Support/Tern/plugins\"; else pdir=\"${XDG_CONFIG_HOME:-$HOME/.config}/tern/plugins\"; fi\n\
plink=0\n\
if [ -f \"$pdir/sidebar-app.path\" ]; then plink=1; fi\n\
pstamp=\"\"\n\
if [ -f \"$pdir/sidebar-app/.sidebar-app-sync.json\" ]; then\n\
  pstamp=$(sed -n 's/.*\"stamp\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p' \"$pdir/sidebar-app/.sidebar-app-sync.json\" 2>/dev/null | head -n 1 || true)\n\
fi\n\
printf \"__TB_PROBE__|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s\\n\" \"$u\" \"$m\" \"$HOME\" \"$hc\" \"$bid\" \"$bin\" \"$hd\" \"$tbin\" \"$pstamp\" \"$plink\"\n";

const POSIX_PROBE_CMD: &str = "sh -c 'u=$(uname -s 2>/dev/null || echo unknown); m=$(uname -m 2>/dev/null || echo unknown); hc=0; (command -v cargo >/dev/null 2>&1 || [ -x \"$HOME/.cargo/bin/cargo\" ]) && hc=1; hd=0; (command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1) && hd=1; bin=\"$HOME/.tern-bots/bin/tern-bot\"; [ -x \"$bin\" ] || bin=$(command -v tern-bot 2>/dev/null || true); bid=\"\"; [ -n \"$bin\" ] && bid=$(\"$bin\" build-id 2>/dev/null || \"$bin\" --version 2>/dev/null || true); tbin=$(command -v tern 2>/dev/null || true); if [ -z \"$tbin\" ]; then for c in \"$HOME/.local/bin/tern\" \"$HOME/.tern/bin/tern\" /usr/local/bin/tern /opt/homebrew/bin/tern; do [ -x \"$c\" ] && tbin=\"$c\" && break; done; fi; if [ \"$u\" = \"Darwin\" ]; then pdir=\"$HOME/Library/Application Support/Tern/plugins\"; else pdir=\"${XDG_CONFIG_HOME:-$HOME/.config}/tern/plugins\"; fi; plink=0; [ -f \"$pdir/sidebar-app.path\" ] && plink=1; pstamp=\"\"; [ -f \"$pdir/sidebar-app/.sidebar-app-sync.json\" ] && pstamp=$(sed -n \"s/.*\\\"stamp\\\"[[:space:]]*:[[:space:]]*\\\"\\([^\\\"]*\\)\\\".*/\\1/p\" \"$pdir/sidebar-app/.sidebar-app-sync.json\" 2>/dev/null | head -n 1 || true); printf \"__TB_PROBE__|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s\\n\" \"$u\" \"$m\" \"$HOME\" \"$hc\" \"$bid\" \"$bin\" \"$hd\" \"$tbin\" \"$pstamp\" \"$plink\"'";

fn powershell_encoded_command(script: &str) -> String {
    let mut utf16 = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    format!("powershell -NoProfile -EncodedCommand {}", base64_encode(&utf16))
}

fn win_probe_cmd() -> String {
    powershell_encoded_command(
        "$u='Windows';$m=$env:PROCESSOR_ARCHITECTURE;$hc=if(Get-Command cargo -ErrorAction SilentlyContinue){1}else{0};$h=$env:USERPROFILE;$bin=Join-Path $h '.tern-bots\\bin\\tern-bot.exe';if(!(Test-Path $bin)){$c=Get-Command tern-bot -ErrorAction SilentlyContinue;if($c){$bin=$c.Source}else{$bin=''}};$bid='';if($bin){$bid=(& $bin build-id 2>$null);if(!$bid){$bid=(& $bin --version 2>$null) -join ' '}};$tbin='';$tc=Get-Command tern -ErrorAction SilentlyContinue;if($tc){$tbin=$tc.Source}else{foreach($c in @((Join-Path $env:LOCALAPPDATA 'Programs\\Tern\\tern.exe'),(Join-Path $h '.local\\bin\\tern.exe'))){if(Test-Path $c){$tbin=$c;break}}};$pdir=Join-Path $env:APPDATA 'Tern\\plugins';$plink=if(Test-Path (Join-Path $pdir 'sidebar-app.path')){1}else{0};$pstamp='';$sf=Join-Path $pdir 'sidebar-app\\.sidebar-app-sync.json';if(Test-Path $sf){try{$pstamp=(Get-Content $sf -Raw | ConvertFrom-Json).stamp}catch{}};Write-Output \"__TB_PROBE__|$u|$m|$h|$hc|$bid|$bin|0|$tbin|$pstamp|$plink\"",
    )
}

pub fn clean_powershell_stderr(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.contains("#< CLIXML") && !trimmed.contains("<Objs") {
        return trimmed.chars().take(220).collect();
    }
    let mut msgs = Vec::new();
    let mut rest = trimmed;
    while let Some(start) = rest.find("<S S=\"Error\">") {
        let after = &rest[start + "<S S=\"Error\">".len()..];
        let Some(end) = after.find("</S>") else {
            break;
        };
        let decoded = after[..end]
            .replace("_x000D__x000A_", " ")
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'");
        let compact = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
        if !compact.is_empty() && !compact.starts_with("At line:") && !compact.starts_with("+ ") {
            msgs.push(compact);
        }
        rest = &after[end + 4..];
    }
    if msgs.is_empty() {
        trimmed.chars().take(220).collect()
    } else {
        msgs.join(" | ").chars().take(220).collect()
    }
}

fn apply_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

fn wait_with_timeout(
    mut child: std::process::Child,
    timeout: Duration,
    label: &str,
) -> Result<(i32, String, String), String> {
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timeout waiting for {label}"));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("wait for {label} failed: {e}")),
        }
    };
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok((status.code().unwrap_or(-1), stdout, stderr))
}

fn run_ssh_capture(
    address: &str,
    remote_cmd: &str,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=8",
        address,
        remote_cmd,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn ssh to '{address}' failed: {e}"))?;
    wait_with_timeout(child, timeout, &format!("ssh '{address}'"))
}

fn run_ssh_pipe_stdin(
    address: &str,
    remote_cmd: &str,
    payload: &[u8],
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        address,
        remote_cmd,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn ssh upload to '{address}' failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let data = payload.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
            let _ = stdin.flush();
        });
    }
    wait_with_timeout(child, timeout, &format!("ssh upload '{address}'"))
}

fn run_ssh_download_stdout(
    address: &str,
    remote_cmd: &str,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        address,
        remote_cmd,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn ssh download from '{address}' failed: {e}"))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).to_string()
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timeout downloading binary from '{address}'"));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("wait ssh download failed: {e}")),
        }
    };
    let data = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "ssh download failed ({}): {}",
            status.code().unwrap_or(-1),
            stderr.trim()
        ));
    }
    Ok(data)
}

fn run_scp_upload(
    local_path: &Path,
    address: &str,
    remote_dest: &str,
    timeout: Duration,
) -> Result<(), String> {
    let mut cmd = Command::new("scp");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        &local_path.to_string_lossy(),
        &format!("{address}:{remote_dest}"),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn scp to '{address}' failed: {e}"))?;
    let (code, _out, err) = wait_with_timeout(child, timeout, &format!("scp '{address}'"))?;
    if code != 0 {
        return Err(format!("scp upload failed ({code}): {}", err.trim()));
    }
    Ok(())
}

fn is_host_still_enabled(hub: &Hub, host_name: &str) -> bool {
    hub.engine
        .db
        .get_remote_host(host_name)
        .ok()
        .flatten()
        .map(|r| r.enabled)
        .unwrap_or(false)
}

fn set_step(hub: &Hub, host_name: &str, state: RemoteInstallState, step: &str) {
    let _ = hub.engine.db.update_remote_host_install(
        host_name,
        state,
        Some(step),
        None,
        None,
        None,
        None,
        None,
        None,
    );
    hub.broadcast_snapshot();
}

fn probe_ssh_address(addr: &str) -> Result<RemoteProbeInfo, String> {
    let (code, out, err) =
        run_ssh_pipe_stdin(addr, "sh -s", POSIX_PROBE_SCRIPT.as_bytes(), Duration::from_secs(12))?;
    if code == 0
        && let Some(info) = parse_probe_output(&out, InstallChannel::Ssh)
    {
        return Ok(info);
    }
    let (wcode, wout, werr) = run_ssh_capture(addr, &win_probe_cmd(), Duration::from_secs(12))?;
    if wcode == 0
        && let Some(info) = parse_probe_output(&wout, InstallChannel::Ssh)
    {
        return Ok(info);
    }
    Err(format!(
        "ssh probe failed: {}",
        if !werr.trim().is_empty() {
            werr.trim().to_string()
        } else if !err.trim().is_empty() {
            err.trim().to_string()
        } else {
            format!("exit posix={code}, win={wcode}")
        }
    ))
}

fn probe_relay_host(hub: &Hub, host_name: &str) -> Result<RemoteProbeInfo, String> {
    let ack = hub.execute_ui_command(
        UiCommandOp::RemoteExecViaTernPane {
            host: host_name.to_string(),
            command: POSIX_PROBE_CMD.to_string(),
            cwd: None,
            timeout_ms: Some(20_000),
        },
        Duration::from_secs(24),
    )?;
    if let Some(info) = ack
        .output
        .as_deref()
        .and_then(|o| parse_probe_output(o, InstallChannel::TernRelay))
    {
        return Ok(info);
    }
    let ack_w = hub.execute_ui_command(
        UiCommandOp::RemoteExecViaTernPane {
            host: host_name.to_string(),
            command: win_probe_cmd(),
            cwd: None,
            timeout_ms: Some(20_000),
        },
        Duration::from_secs(24),
    )?;
    ack_w
        .output
        .as_deref()
        .and_then(|o| parse_probe_output(o, InstallChannel::TernRelay))
        .ok_or_else(|| "relay probe did not return __TB_PROBE__ output".into())
}

struct ResolvedBinary {
    local_path: Option<PathBuf>,
    release_url: Option<String>,
    expected_sha256: Option<String>,
}

fn release_base_urls() -> Vec<String> {
    if let Ok(v) = std::env::var("TERN_BOT_ARTIFACT_BASE_URL")
        && !v.trim().is_empty()
    {
        return vec![v.trim().trim_end_matches('/').to_string()];
    }
    let repo = std::env::var("TERN_BOT_RELEASE_REPO")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASE_REPO.to_string());
    let mut urls = vec![format!("https://github.com/{repo}/releases/latest/download")];
    if let Some(pstamp) = local_plugin_stamp_cached() {
        let pver = plugin_semver(&pstamp);
        if pver != version::PKG_VERSION && !pver.is_empty() {
            urls.push(format!("https://github.com/{repo}/releases/download/v{pver}"));
        }
    }
    urls.push(format!(
        "https://github.com/{repo}/releases/download/v{}",
        version::PKG_VERSION
    ));
    urls
}

fn parse_sha256sums(txt: &str, asset: &str) -> Option<String> {
    for line in txt.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(fname) = parts.next() else { continue };
        let clean_name = fname.trim_start_matches('*');
        if (clean_name == asset || clean_name.ends_with(&format!("/{asset}")))
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn try_tier2_release(
    hub: &Hub,
    probe: &RemoteProbeInfo,
    download_to_cache: bool,
) -> Option<(Option<PathBuf>, String, String)> {
    let asset = release_asset_name(&probe.os, &probe.arch)?;
    let mut matched_base: Option<(String, String)> = None;
    for base in release_base_urls() {
        let Ok(bid_resp) = ureq::get(&format!("{base}/build_id.txt"))
            .timeout(Duration::from_secs(6))
            .call()
        else {
            continue;
        };
        let Ok(remote_bid) = bid_resp.into_string() else {
            continue;
        };
        if remote_bid.trim() != version::BUILD_ID {
            continue;
        }
        let Ok(sums_resp) = ureq::get(&format!("{base}/SHA256SUMS.txt"))
            .timeout(Duration::from_secs(6))
            .call()
        else {
            continue;
        };
        let Ok(sums_txt) = sums_resp.into_string() else {
            continue;
        };
        if let Some(sha) = parse_sha256sums(&sums_txt, &asset) {
            matched_base = Some((base, sha));
            break;
        }
    }
    let (base, expected_sha) = matched_base?;
    let asset_url = format!("{base}/{asset}");

    if !download_to_cache {
        return Some((None, asset_url, expected_sha));
    }

    let bin_resp = ureq::get(&asset_url)
        .timeout(Duration::from_secs(60))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    bin_resp.into_reader().read_to_end(&mut bytes).ok()?;
    let actual_sha = sha256_hex(&bytes);
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        return None;
    }
    let cache_path = hub
        .engine
        .paths
        .dist_bin_path(version::BUILD_ID, &probe.os, &probe.arch);
    atomic_write_bytes(&cache_path, &bytes).ok()?;
    Some((Some(cache_path), asset_url, expected_sha))
}

fn try_release_plugin_asset(expected_stamp: &str) -> Option<(String, String)> {
    for base in release_base_urls() {
        let Ok(st_resp) = ureq::get(&format!("{base}/plugin_stamp.txt"))
            .timeout(Duration::from_secs(6))
            .call()
        else {
            continue;
        };
        let Ok(remote_stamp) = st_resp.into_string() else {
            continue;
        };
        if remote_stamp.trim() != expected_stamp {
            continue;
        }
        let Ok(sums_resp) = ureq::get(&format!("{base}/SHA256SUMS.txt"))
            .timeout(Duration::from_secs(6))
            .call()
        else {
            continue;
        };
        let Ok(sums_txt) = sums_resp.into_string() else {
            continue;
        };
        if let Some(sha) = parse_sha256sums(&sums_txt, PLUGIN_ARCHIVE_NAME) {
            return Some((format!("{base}/{PLUGIN_ARCHIVE_NAME}"), sha));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_on_ssh_builder_and_cache(
    hub: &Hub,
    host_name: &str,
    builder_name: &str,
    builder_ssh: &str,
    probe: &RemoteProbeInfo,
    ws_root: &Path,
    ui_state: RemoteInstallState,
    use_docker: bool,
) -> Result<PathBuf, String> {
    let mode_label = if use_docker { "Docker musl static" } else { "Cargo" };
    set_step(
        hub,
        host_name,
        ui_state,
        &format!(
            "Đang đóng gói & biên dịch ({mode_label}) trên {builder_name} ({}/{})...",
            probe.os, probe.arch
        ),
    );
    let tarball = pack_minimal_source_tarball(ws_root)?;
    let prep_cmd = "mkdir -p $HOME/.tern-bots/build && cat > $HOME/.tern-bots/build/src.tar.gz";
    let (ucode, _uout, uerr) =
        run_ssh_pipe_stdin(builder_ssh, prep_cmd, &tarball, Duration::from_secs(30))?;
    if ucode != 0 {
        return Err(format!("upload source bundle failed ({ucode}): {}", uerr.trim()));
    }

    let musl_target = format!("{}-unknown-linux-musl", probe.arch);
    let build_script = if use_docker {
        format!(
            "set -e\n\
             rm -rf \"$HOME/.tern-bots/build/{bid}\"\n\
             mkdir -p \"$HOME/.tern-bots/build/{bid}\" \"$HOME/.tern-bots/build/cargo-home\" \"$HOME/.tern-bots/build/target\"\n\
             tar -m -xzf \"$HOME/.tern-bots/build/src.tar.gz\" -C \"$HOME/.tern-bots/build/{bid}\"\n\
             if ! docker image inspect tern-bot-builder:alpine >/dev/null 2>&1; then\n\
               printf \"FROM rust:1-alpine\\nRUN apk add --no-cache build-base\\n\" | docker build -t tern-bot-builder:alpine -\n\
             fi\n\
             docker run --rm -u \"$(id -u):$(id -g)\" \\\n\
               -v \"$HOME/.tern-bots/build:/work\" \\\n\
               -w \"/work/{bid}\" \\\n\
               -e HOME=/work/cargo-home \\\n\
               -e CARGO_HOME=/work/cargo-home \\\n\
               -e CARGO_TARGET_DIR=/work/target \\\n\
               -e RUSTFLAGS=\"-C target-feature=+crt-static\" \\\n\
               tern-bot-builder:alpine \\\n\
               sh -c \"cargo clean --release --target {musl_target} -p tern-bot-proto -p tern-bot || true; cargo build --release --target {musl_target} -p tern-bot\"\n",
            bid = version::BUILD_ID
        )
    } else {
        format!(
            "set -e\n\
             export PATH=\"$HOME/.cargo/bin:$PATH\"\n\
             rm -rf \"$HOME/.tern-bots/build/{bid}\"\n\
             mkdir -p \"$HOME/.tern-bots/build/{bid}\"\n\
             tar -m -xzf \"$HOME/.tern-bots/build/src.tar.gz\" -C \"$HOME/.tern-bots/build/{bid}\"\n\
             CARGO_TARGET_DIR=\"$HOME/.tern-bots/build/target\" cargo clean --release --manifest-path \"$HOME/.tern-bots/build/{bid}/Cargo.toml\" -p tern-bot-proto -p tern-bot || true\n\
             CARGO_TARGET_DIR=\"$HOME/.tern-bots/build/target\" cargo build --release --manifest-path \"$HOME/.tern-bots/build/{bid}/Cargo.toml\" -p tern-bot\n",
            bid = version::BUILD_ID
        )
    };
    let build_timeout = if use_docker {
        Duration::from_secs(600)
    } else {
        Duration::from_secs(360)
    };
    let (bcode, _bout, berr) =
        run_ssh_pipe_stdin(builder_ssh, "sh -s", build_script.as_bytes(), build_timeout)?;
    if bcode != 0 {
        return Err(format!(
            "build on '{builder_name}' failed ({bcode}): {}",
            berr.lines().rev().take(4).collect::<Vec<_>>().join(" | ")
        ));
    }

    let remote_artifact = if use_docker {
        format!("cat $HOME/.tern-bots/build/target/{musl_target}/release/tern-bot")
    } else {
        "cat $HOME/.tern-bots/build/target/release/tern-bot".to_string()
    };
    let bin_bytes = run_ssh_download_stdout(builder_ssh, &remote_artifact, Duration::from_secs(60))?;
    if bin_bytes.len() < 100_000 {
        return Err("downloaded compiled binary is unexpectedly small".into());
    }
    let cache_path = hub
        .engine
        .paths
        .dist_bin_path(version::BUILD_ID, &probe.os, &probe.arch);
    atomic_write_bytes(&cache_path, &bin_bytes)?;
    Ok(cache_path)
}

fn resolve_binary(
    hub: &Hub,
    host_name: &str,
    host_addr: Option<&str>,
    probe: &RemoteProbeInfo,
    ui_state: RemoteInstallState,
) -> Result<ResolvedBinary, String> {
    let bin_name = if probe.os == "windows" {
        "tern-bot.exe"
    } else {
        "tern-bot"
    };

    // Tier 1a: same OS/Arch as local running tern-bot executable.
    if probe.os == version::TARGET_OS
        && probe.arch == version::TARGET_ARCH
        && let Ok(exe) = std::env::current_exe()
        && exe
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase().starts_with("tern-bot"))
            .unwrap_or(false)
        && exe.is_file()
    {
        return Ok(ResolvedBinary {
            local_path: Some(exe),
            release_url: None,
            expected_sha256: None,
        });
    }

    // Tier 1b: local dist cache ~/.tern-bots/dist/<BUILD_ID>/<os>-<arch>/ or bundled plugin dist/.
    let cache_path = hub
        .engine
        .paths
        .dist_bin_path(version::BUILD_ID, &probe.os, &probe.arch);
    let mut tier1_candidates = vec![cache_path];
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let sub = format!("dist/{}-{}/{bin_name}", probe.os, probe.arch);
        tier1_candidates.push(exe_dir.join(&sub));
        tier1_candidates.push(exe_dir.join("../../plugin").join(&sub));
    }
    if let Some(found) = tier1_candidates.into_iter().find(|p| p.is_file()) {
        if probe.channel == InstallChannel::TernRelay {
            // Check Tier 2 for direct download URL if Relay cannot pipe local bytes.
            if let Some((_p, url, sha)) = try_tier2_release(hub, probe, false) {
                return Ok(ResolvedBinary {
                    local_path: Some(found),
                    release_url: Some(url),
                    expected_sha256: Some(sha),
                });
            }
        }
        return Ok(ResolvedBinary {
            local_path: Some(found),
            release_url: None,
            expected_sha256: None,
        });
    }

    // Tier 2: GitHub Release matching exact BUILD_ID.
    set_step(
        hub,
        host_name,
        ui_state,
        &format!("Đang kiểm tra Release ({}-{})...", probe.os, probe.arch),
    );
    let need_local = probe.channel == InstallChannel::Ssh;
    if let Some((local_path, url, sha)) = try_tier2_release(hub, probe, need_local) {
        return Ok(ResolvedBinary {
            local_path,
            release_url: Some(url),
            expected_sha256: Some(sha),
        });
    }

    // Tier 3: Singleflight build once per (BUILD_ID, os, arch) on an SSH host with cargo/docker.
    if probe.channel == InstallChannel::Ssh
        && probe.os != "windows"
        && let Some(ws_root) = find_workspace_root()
    {
        let lock_key = format!("{}:{}:{}", version::BUILD_ID, probe.os, probe.arch);
        let build_lock = hub.install_coord.acquire_build_lock(&lock_key);
        let _build_guard = build_lock.lock().unwrap();
        let recheck_cache = hub
            .engine
            .paths
            .dist_bin_path(version::BUILD_ID, &probe.os, &probe.arch);
        if recheck_cache.is_file() {
            return Ok(ResolvedBinary {
                local_path: Some(recheck_cache),
                release_url: None,
                expected_sha256: None,
            });
        }
        if (probe.has_cargo || (probe.os == "linux" && probe.has_docker))
            && let Some(ssh_t) = host_addr
        {
            let built = build_on_ssh_builder_and_cache(
                hub,
                host_name,
                host_name,
                ssh_t,
                probe,
                &ws_root,
                ui_state,
                !probe.has_cargo,
            )?;
            return Ok(ResolvedBinary {
                local_path: Some(built),
                release_url: None,
                expected_sha256: None,
            });
        }

        // Look for another SSH-reachable host matching (os, arch) that has Cargo or Docker.
        let fleet = hub.fleet_snapshot();
        for other in fleet
            .hosts
            .iter()
            .filter(|h| h.kind == "remote" && h.state == "connected" && h.name != host_name)
        {
            if classify_host_transport(other) != HostTransportKind::Ssh {
                continue;
            }
            let other_ssh = resolve_ssh_target(&other.name, other.address.as_deref());
            if other_ssh.is_empty() {
                continue;
            }
            if let Ok(other_probe) = probe_ssh_address(&other_ssh)
                && other_probe.os == probe.os
                && other_probe.arch == probe.arch
                && (other_probe.has_cargo || (probe.os == "linux" && other_probe.has_docker))
            {
                let built = build_on_ssh_builder_and_cache(
                    hub,
                    host_name,
                    &other.name,
                    &other_ssh,
                    probe,
                    &ws_root,
                    ui_state,
                    !other_probe.has_cargo,
                )?;
                return Ok(ResolvedBinary {
                    local_path: Some(built),
                    release_url: None,
                    expected_sha256: None,
                });
            }
        }
    }

    if probe.channel == InstallChannel::TernRelay {
        return Err(format!(
            "Host Relay cần bản GitHub Release khớp BUILD_ID '{}' hoặc kết nối SSH trực tiếp để cài bản dev.",
            version::BUILD_ID
        ));
    }
    Err(format!(
        "Không tìm thấy binary {}-{} (chưa có GitHub Release khớp BUILD_ID '{}' và chưa tìm thấy host có Cargo/Docker để build).",
        probe.os, probe.arch, version::BUILD_ID
    ))
}

fn install_ssh_posix(addr: &str, local_bin: &Path, _target_bin: &str) -> Result<(), String> {
    let bytes = fs::read(local_bin).map_err(|e| format!("read local binary failed: {e}"))?;
    let upload_cmd = "mkdir -p $HOME/.tern-bots/bin && cat > $HOME/.tern-bots/bin/tern-bot.new && chmod +x $HOME/.tern-bots/bin/tern-bot.new";
    let (ucode, _out, uerr) =
        run_ssh_pipe_stdin(addr, upload_cmd, &bytes, Duration::from_secs(60))?;
    if ucode != 0 {
        return Err(format!("upload tern-bot binary failed ({ucode}): {}", uerr.trim()));
    }

    let swap_script = format!(
        "set -e\n\
         NEW=\"$HOME/.tern-bots/bin/tern-bot.new\"\n\
         DST=\"$HOME/.tern-bots/bin/tern-bot\"\n\
         VER=$(\"$NEW\" build-id 2>/dev/null || \"$NEW\" --version 2>/dev/null || true)\n\
         case \"$VER\" in\n\
           *\"{bid}\"*) ;;\n\
           *) rm -f \"$NEW\"; echo \"build_id_mismatch:$VER\" >&2; exit 2;;\n\
         esac\n\
         if [ -x \"$DST\" ]; then \"$DST\" rpc --method daemon.shutdown >/dev/null 2>&1 || true; fi\n\
         if [ -f \"$HOME/.tern-bots/daemon.json\" ]; then\n\
           DPID=$(sed -n 's/.*\"pid\"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p' \"$HOME/.tern-bots/daemon.json\" 2>/dev/null | head -n 1 || true)\n\
           if [ -n \"$DPID\" ] && ps -p \"$DPID\" -o args= 2>/dev/null | grep -q 'tern-bot.*daemon'; then\n\
             kill -TERM \"$DPID\" 2>/dev/null || true\n\
             sleep 0.25\n\
           fi\n\
           if [ -z \"$DPID\" ] || ! kill -0 \"$DPID\" 2>/dev/null; then rm -f \"$HOME/.tern-bots/daemon.json\"; fi\n\
         fi\n\
         mv -f \"$NEW\" \"$DST\"\n\
         \"$DST\" init --json >/dev/null\n\
         if [ -f \"$HOME/.profile\" ] && ! grep -q \".tern-bots/bin\" \"$HOME/.profile\" 2>/dev/null; then\n\
           printf \"\\nexport PATH=\\\"\\$HOME/.tern-bots/bin:\\$PATH\\\"\\n\" >> \"$HOME/.profile\"\n\
         fi\n",
        bid = version::BUILD_ID
    );
    let (scode, _sout, serr) =
        run_ssh_pipe_stdin(addr, "sh -s", swap_script.as_bytes(), Duration::from_secs(20))?;
    if scode != 0 {
        return Err(format!("remote atomic install failed ({scode}): {}", serr.trim()));
    }
    Ok(())
}

pub fn windows_swap_core_script() -> &'static str {
    "$gwTasks=@(Get-ScheduledTask -TaskName 'StudioOSGateway*' -ErrorAction SilentlyContinue | Where-Object { $_.State -eq 'Running' } | Select-Object -ExpandProperty TaskName);\
foreach($tn in $gwTasks){ Stop-ScheduledTask -TaskName $tn -ErrorAction SilentlyContinue };\
if(Test-Path $dst){ & $dst rpc --method daemon.shutdown 2>$null | Out-Null; Start-Sleep -Milliseconds 250 };\
Get-Process tern-bot -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue;\
if(Test-Path $old){ Remove-Item -Force $old -ErrorAction SilentlyContinue };\
if(Test-Path $dst){ Move-Item -Force $dst $old };\
Move-Item -Force $new $dst;\
& $dst init --json | Out-Null;\
foreach($tn in $gwTasks){\
  for($i=0;$i -lt 25;$i++){\
    $st=(Get-ScheduledTask -TaskName $tn -ErrorAction SilentlyContinue).State;\
    if($st -ne 'Running'){ break };\
    Start-Sleep -Milliseconds 200\
  };\
  Start-ScheduledTask -TaskName $tn -ErrorAction SilentlyContinue;\
  Start-Sleep -Milliseconds 500;\
  $st2=(Get-ScheduledTask -TaskName $tn -ErrorAction SilentlyContinue).State;\
  if($st2 -ne 'Running'){ Start-ScheduledTask -TaskName $tn -ErrorAction SilentlyContinue }\
};"
}

pub fn windows_swap_script(build_id: &str) -> String {
    let core = windows_swap_core_script();
    format!(
        "$ErrorActionPreference='Stop';\
         $dir=Join-Path $env:USERPROFILE '.tern-bots\\bin';\
         $new=Join-Path $dir 'tern-bot.new.exe';\
         $dst=Join-Path $dir 'tern-bot.exe';\
         $old=Join-Path $dir 'tern-bot.old.exe';\
         Remove-Item -Force (Join-Path $dir 'tern-bot.exe.new') -ErrorAction SilentlyContinue;\
         $bid=(& $new build-id 2>$null);\
         if($bid -ne '{build_id}'){{ Remove-Item -Force $new -ErrorAction SilentlyContinue; throw \"build_id mismatch: $bid\" }};\
         {core}\
         $up=[Environment]::GetEnvironmentVariable('Path','User');\
         if(-not ($up -like ('*' + $dir + '*'))){{ [Environment]::SetEnvironmentVariable('Path', $(if($up){{ $dir + ';' + $up }}else{{ $dir }}), 'User') }}"
    )
}

pub fn windows_relay_install_script(url: &str, expected_sha: &str) -> String {
    let core = windows_swap_core_script();
    format!(
        "$ErrorActionPreference='Stop';\
         $dir=Join-Path $env:USERPROFILE '.tern-bots\\bin';\
         New-Item -ItemType Directory -Force -Path $dir|Out-Null;\
         $new=Join-Path $dir 'tern-bot.new.exe';\
         $dst=Join-Path $dir 'tern-bot.exe';\
         $old=Join-Path $dir 'tern-bot.old.exe';\
         Invoke-WebRequest -UseBasicParsing '{url}' -OutFile $new;\
         $h=(Get-FileHash $new -Algorithm SHA256).Hash.ToLower();\
         if($h -ne '{expected_sha}'){{Remove-Item -Force $new;throw 'sha256 mismatch'}};\
         {core}\
         Write-Output '{INSTALL_OK_MARKER}'"
    )
}

fn install_ssh_windows(addr: &str, local_bin: &Path) -> Result<(), String> {
    let mkdir_cmd = powershell_encoded_command(
        "New-Item -ItemType Directory -Force -Path (Join-Path $env:USERPROFILE '.tern-bots\\bin') | Out-Null",
    );
    let (mcode, _mo, me) = run_ssh_capture(addr, &mkdir_cmd, Duration::from_secs(12))?;
    if mcode != 0 {
        return Err(format!(
            "create remote Windows bin dir failed: {}",
            clean_powershell_stderr(&me)
        ));
    }
    run_scp_upload(
        local_bin,
        addr,
        ".tern-bots/bin/tern-bot.new.exe",
        Duration::from_secs(60),
    )?;

    let swap_script = windows_swap_script(version::BUILD_ID);
    let (scode, _so, se) = run_ssh_capture(
        addr,
        &powershell_encoded_command(&swap_script),
        Duration::from_secs(45),
    )?;
    if scode != 0 {
        return Err(format!(
            "remote Windows atomic swap failed ({scode}): {}",
            clean_powershell_stderr(&se)
        ));
    }
    Ok(())
}

fn install_via_relay(
    hub: &Hub,
    host_name: &str,
    probe: &RemoteProbeInfo,
    url: &str,
    expected_sha: &str,
) -> Result<(), String> {
    let cmd = if probe.os == "windows" {
        let script = windows_relay_install_script(url, expected_sha);
        powershell_encoded_command(&script)
    } else {
        format!(
            "sh -lc 'set -e; DIR=\"$HOME/.tern-bots/bin\"; mkdir -p \"$DIR\"; NEW=\"$DIR/tern-bot.new\"; DST=\"$DIR/tern-bot\"; if command -v curl >/dev/null 2>&1; then curl -fsSL \"{url}\" -o \"$NEW\"; else wget -qO \"$NEW\" \"{url}\"; fi; if command -v sha256sum >/dev/null 2>&1; then echo \"{expected_sha}  $NEW\" | sha256sum -c -; elif command -v shasum >/dev/null 2>&1; then echo \"{expected_sha}  $NEW\" | shasum -a 256 -c -; fi; chmod +x \"$NEW\"; if [ -x \"$DST\" ]; then \"$DST\" rpc --method daemon.shutdown >/dev/null 2>&1 || true; fi; if [ -f \"$HOME/.tern-bots/daemon.json\" ]; then DPID=$(sed -n \"s/.*\\\"pid\\\"[[:space:]]*:[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p\" \"$HOME/.tern-bots/daemon.json\" 2>/dev/null | head -n 1 || true); if [ -n \"$DPID\" ] && ps -p \"$DPID\" -o args= 2>/dev/null | grep -q \"tern-bot.*daemon\"; then kill -TERM \"$DPID\" 2>/dev/null || true; sleep 0.25; fi; if [ -z \"$DPID\" ] || ! kill -0 \"$DPID\" 2>/dev/null; then rm -f \"$HOME/.tern-bots/daemon.json\"; fi; fi; mv -f \"$NEW\" \"$DST\"; \"$DST\" init --json >/dev/null; echo \"{INSTALL_OK_MARKER}\"'"
        )
    };
    let ack = hub.execute_ui_command(
        UiCommandOp::RemoteExecViaTernPane {
            host: host_name.to_string(),
            command: cmd,
            cwd: None,
            timeout_ms: Some(120_000),
        },
        Duration::from_secs(125),
    )?;
    let out = ack.output.unwrap_or_default();
    if !out.contains(INSTALL_OK_MARKER) {
        return Err("Relay install pane finished without completion marker".into());
    }
    Ok(())
}

fn install_plugin_ssh_posix(addr: &str, tern_bin: &str, tarball: &[u8]) -> Result<(), String> {
    let upload_cmd = "mkdir -p $HOME/.tern-bots && cat > $HOME/.tern-bots/plugin-stage.tar.gz";
    let (ucode, _out, uerr) =
        run_ssh_pipe_stdin(addr, upload_cmd, tarball, Duration::from_secs(60))?;
    if ucode != 0 {
        return Err(format!("upload plugin tarball failed ({ucode}): {}", uerr.trim()));
    }
    let escaped_tern = tern_bin.replace('\'', "'\\''");
    let script = format!(
        "set -e\n\
         if [ -z \"${{XDG_RUNTIME_DIR:-}}\" ] && [ -d \"/run/user/$(id -u)\" ]; then\n\
           export XDG_RUNTIME_DIR=\"/run/user/$(id -u)\"\n\
         fi\n\
         ARCHIVE=\"$HOME/.tern-bots/plugin-stage.tar.gz\"\n\
         STAGE=\"$HOME/.tern-bots/plugin-stage\"\n\
         rm -rf \"$STAGE\"\n\
         mkdir -p \"$STAGE\"\n\
         tar -xzf \"$ARCHIVE\" -C \"$STAGE\"\n\
         '{escaped_tern}' plugin install \"$STAGE\" --force\n\
         rm -rf \"$STAGE\" \"$ARCHIVE\"\n"
    );
    let (icode, _iout, ierr) =
        run_ssh_pipe_stdin(addr, "sh -s", script.as_bytes(), Duration::from_secs(45))?;
    if icode != 0 {
        return Err(format!("remote plugin install failed ({icode}): {}", ierr.trim()));
    }
    Ok(())
}

fn install_plugin_ssh_windows(addr: &str, tern_bin: &str, tarball: &[u8]) -> Result<(), String> {
    let local_tmp = std::env::temp_dir().join(format!(
        "tern_plugin_stage_{}_{}.tar.gz",
        std::process::id(),
        now_unix_ms()
    ));
    fs::write(&local_tmp, tarball).map_err(|e| format!("write temp plugin archive failed: {e}"))?;

    let mkdir_cmd = powershell_encoded_command(
        "New-Item -ItemType Directory -Force -Path (Join-Path $env:USERPROFILE '.tern-bots') | Out-Null",
    );
    let mkdir_res = run_ssh_capture(addr, &mkdir_cmd, Duration::from_secs(12));
    if let Err(e) = mkdir_res {
        let _ = fs::remove_file(&local_tmp);
        return Err(e);
    }
    let (mcode, _mo, me) = mkdir_res.unwrap();
    if mcode != 0 {
        let _ = fs::remove_file(&local_tmp);
        return Err(format!(
            "create remote Windows .tern-bots dir failed: {}",
            clean_powershell_stderr(&me)
        ));
    }

    let scp_res = run_scp_upload(
        &local_tmp,
        addr,
        ".tern-bots/plugin-stage.tar.gz",
        Duration::from_secs(60),
    );
    let _ = fs::remove_file(&local_tmp);
    scp_res?;

    let escaped_tern = tern_bin.replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop';\
         $archive=Join-Path $env:USERPROFILE '.tern-bots\\plugin-stage.tar.gz';\
         $stage=Join-Path $env:USERPROFILE '.tern-bots\\plugin-stage';\
         if(Test-Path $stage){{ Remove-Item -Recurse -Force $stage }};\
         New-Item -ItemType Directory -Force -Path $stage | Out-Null;\
         & tar -xzf $archive -C $stage;\
         if($LASTEXITCODE -ne 0){{ throw \"tar extract failed ($LASTEXITCODE)\" }};\
         & '{escaped_tern}' plugin install $stage --force;\
         if($LASTEXITCODE -ne 0){{ throw \"tern plugin install failed ($LASTEXITCODE)\" }};\
         Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue;\
         Remove-Item -Force $archive -ErrorAction SilentlyContinue"
    );
    let (icode, _io, ie) = run_ssh_capture(
        addr,
        &powershell_encoded_command(&script),
        Duration::from_secs(45),
    )?;
    if icode != 0 {
        return Err(format!(
            "remote Windows plugin install failed ({icode}): {}",
            clean_powershell_stderr(&ie)
        ));
    }
    Ok(())
}

fn install_plugin_via_relay(
    hub: &Hub,
    host_name: &str,
    probe: &RemoteProbeInfo,
    tern_bin: &str,
    stamp: &str,
) -> Result<(), String> {
    let repo = std::env::var("TERN_BOT_RELEASE_REPO")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASE_REPO.to_string());
    let release_match = try_release_plugin_asset(stamp);
    let cmd = if probe.os == "windows" {
        let escaped_tern = tern_bin.replace('\'', "''");
        let script = if let Some((url, expected_sha)) = release_match {
            format!(
                "$ErrorActionPreference='Stop';$archive=Join-Path $env:USERPROFILE '.tern-bots\\plugin-stage.tar.gz';$stage=Join-Path $env:USERPROFILE '.tern-bots\\plugin-stage';New-Item -ItemType Directory -Force -Path (Join-Path $env:USERPROFILE '.tern-bots')|Out-Null;Invoke-WebRequest -UseBasicParsing '{url}' -OutFile $archive;$h=(Get-FileHash $archive -Algorithm SHA256).Hash.ToLower();if($h -ne '{expected_sha}'){{Remove-Item -Force $archive;throw 'plugin sha256 mismatch'}};if(Test-Path $stage){{Remove-Item -Recurse -Force $stage}};New-Item -ItemType Directory -Force -Path $stage|Out-Null;& tar -xzf $archive -C $stage;if($LASTEXITCODE -ne 0){{throw 'tar failed'}};& '{escaped_tern}' plugin install $stage --force;if($LASTEXITCODE -ne 0){{throw 'plugin install failed'}};Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue;Remove-Item -Force $archive -ErrorAction SilentlyContinue;Write-Output '{INSTALL_OK_MARKER}'"
            )
        } else {
            format!(
                "$ErrorActionPreference='Stop';& '{escaped_tern}' plugin install github.com/{repo}/plugin --force;if($LASTEXITCODE -ne 0){{throw 'plugin install failed'}};Write-Output '{INSTALL_OK_MARKER}'"
            )
        };
        powershell_encoded_command(&script)
    } else {
        let escaped_tern = tern_bin.replace('\'', "'\\''");
        if let Some((url, expected_sha)) = release_match {
            format!(
                "sh -lc 'set -e; ARCHIVE=\"$HOME/.tern-bots/plugin-stage.tar.gz\"; STAGE=\"$HOME/.tern-bots/plugin-stage\"; mkdir -p \"$HOME/.tern-bots\"; if command -v curl >/dev/null 2>&1; then curl -fsSL \"{url}\" -o \"$ARCHIVE\"; else wget -qO \"$ARCHIVE\" \"{url}\"; fi; if command -v sha256sum >/dev/null 2>&1; then echo \"{expected_sha}  $ARCHIVE\" | sha256sum -c -; elif command -v shasum >/dev/null 2>&1; then echo \"{expected_sha}  $ARCHIVE\" | shasum -a 256 -c -; fi; rm -rf \"$STAGE\"; mkdir -p \"$STAGE\"; tar -xzf \"$ARCHIVE\" -C \"$STAGE\"; \"{escaped_tern}\" plugin install \"$STAGE\" --force; rm -rf \"$STAGE\" \"$ARCHIVE\"; echo \"{INSTALL_OK_MARKER}\"'"
            )
        } else {
            format!(
                "sh -lc 'set -e; \"{escaped_tern}\" plugin install github.com/{repo}/plugin --force; echo \"{INSTALL_OK_MARKER}\"'"
            )
        }
    };
    let ack = hub.execute_ui_command(
        UiCommandOp::RemoteExecViaTernPane {
            host: host_name.to_string(),
            command: cmd,
            cwd: None,
            timeout_ms: Some(120_000),
        },
        Duration::from_secs(125),
    )?;
    let out = ack.output.unwrap_or_default();
    if !out.contains(INSTALL_OK_MARKER) {
        return Err("Relay plugin install finished without completion marker".into());
    }
    Ok(())
}

pub fn spawn_provision_or_update(hub: Arc<Hub>, host_name: String, force: bool) {
    let Some(flight_guard) = hub.install_coord.try_enter(&host_name) else {
        return;
    };
    std::thread::Builder::new()
        .name(format!("tern-bot-prov-{host_name}"))
        .spawn(move || {
            let _guard = flight_guard;
            let _ = provision_or_update_host_sync(&hub, &host_name, force);
        })
        .ok();
}

struct InstallStateGuard<'a> {
    hub: &'a Arc<Hub>,
    host_name: String,
    committed: bool,
}

impl<'a> InstallStateGuard<'a> {
    fn new(hub: &'a Arc<Hub>, host_name: &str) -> Self {
        Self {
            hub,
            host_name: host_name.to_string(),
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for InstallStateGuard<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Ok(Some(rec)) = self.hub.engine.db.get_remote_host(&self.host_name)
            && matches!(
                rec.install_state,
                RemoteInstallState::Installing | RemoteInstallState::Updating
            )
        {
            let fallback = if !rec.enabled {
                RemoteInstallState::Disabled
            } else if rec.installed_build_id.as_deref() == Some(version::BUILD_ID) {
                RemoteInstallState::Ready
            } else {
                RemoteInstallState::Outdated
            };
            let _ = self.hub.engine.db.update_remote_host_install(
                &self.host_name,
                fallback,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            );
            self.hub.broadcast_snapshot();
        }
    }
}

pub fn provision_or_update_host_sync(
    hub: &Arc<Hub>,
    host_name: &str,
    force: bool,
) -> Result<(), String> {
    invalidate_plugin_stamp_cache();
    if !is_host_still_enabled(hub, host_name) {
        return Err("host_disabled: host is toggled off".into());
    }
    let rec = hub
        .engine
        .db
        .get_remote_host(host_name)?
        .ok_or_else(|| format!("host_not_found: '{host_name}'"))?;
    let ui_state = if rec.installed_build_id.is_some() {
        RemoteInstallState::Updating
    } else {
        RemoteInstallState::Installing
    };

    let mut state_guard = InstallStateGuard::new(hub, host_name);
    set_step(hub, host_name, ui_state, "Đang chờ lượt cập nhật...");
    let _slot = hub.install_coord.acquire_concurrency_slot();
    if !is_host_still_enabled(hub, host_name) {
        return Err("host_disabled: cancelled before start".into());
    }

    let fleet = hub.fleet_snapshot();
    let fh = fleet
        .hosts
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(host_name))
        .cloned();
    let address = fh
        .as_ref()
        .and_then(|h| h.address.clone())
        .or_else(|| rec.address.clone());
    let transport = fh
        .as_ref()
        .map(classify_host_transport)
        .unwrap_or(rec.transport);
    if let Some(f) = &fh
        && f.state != "connected"
    {
        return Err(format!("host_offline: '{}' is currently {}", host_name, f.state));
    }

    let res: Result<(), String> = (|| {
        set_step(
            hub,
            host_name,
            ui_state,
            "Đang kiểm tra OS/Arch và phiên bản trên host...",
        );

        let ssh_target = resolve_ssh_target(host_name, address.as_deref());
        let probe = if transport == HostTransportKind::Ssh && !ssh_target.is_empty() {
            match probe_ssh_address(&ssh_target) {
                Ok(p) => p,
                Err(ssh_err) => {
                    if hub.has_bridge_subscriber() {
                        probe_relay_host(hub, host_name)?
                    } else {
                        return Err(ssh_err);
                    }
                }
            }
        } else if hub.has_bridge_subscriber() {
            probe_relay_host(hub, host_name)?
        } else {
            return Err("Không thể kết nối SSH và chưa có cửa sổ Tern cho Tern Relay".into());
        };

        if !is_host_still_enabled(hub, host_name) {
            return Err("host_disabled: cancelled during probe".into());
        }

        let canonical_bin = default_remote_bin_path(&probe.os, &probe.home_dir);
        let _ = hub.engine.db.update_remote_host_install(
            host_name,
            ui_state,
            Some("Đã nhận diện hệ thống; đang chuẩn bị cập nhật..."),
            Some(&probe.os),
            Some(&probe.arch),
            Some(&canonical_bin),
            probe.installed_build_id.as_deref(),
            None,
            None,
        );
        let _ = hub.engine.db.update_remote_host_plugin(
            host_name,
            Some(probe.installed_plugin_version.as_deref()),
            Some(probe.tern_bin.is_some()),
            Some(probe.plugin_linked),
        );
        hub.broadcast_snapshot();

        let needs_bot_install = force
            || probe.installed_build_id.as_deref() != Some(version::BUILD_ID)
            || probe.remote_bin_path != canonical_bin;

        if needs_bot_install {
            let ssh_opt = if !ssh_target.is_empty() {
                Some(ssh_target.as_str())
            } else {
                None
            };
            let resolved = resolve_binary(hub, host_name, ssh_opt, &probe, ui_state)?;
            if !is_host_still_enabled(hub, host_name) {
                return Err("host_disabled: cancelled before upload".into());
            }

            set_step(
                hub,
                host_name,
                ui_state,
                &format!("Đang cài đặt vào {canonical_bin}..."),
            );
            match probe.channel {
                InstallChannel::Ssh => {
                    let addr = ssh_opt.ok_or_else(|| "missing SSH target".to_string())?;
                    let local_bin = resolved
                        .local_path
                        .as_deref()
                        .ok_or_else(|| "missing local binary for SSH upload".to_string())?;
                    if probe.os == "windows" {
                        install_ssh_windows(addr, local_bin)?;
                    } else {
                        install_ssh_posix(addr, local_bin, &canonical_bin)?;
                    }
                }
                InstallChannel::TernRelay => {
                    let url = resolved
                        .release_url
                        .as_deref()
                        .ok_or_else(|| "missing release download URL for Tern Relay".to_string())?;
                    let sha = resolved
                        .expected_sha256
                        .as_deref()
                        .ok_or_else(|| "missing SHA256 checksum for Tern Relay".to_string())?;
                    install_via_relay(hub, host_name, &probe, url, sha)?;
                }
            }
        }

        let local_plugin_dir = find_plugin_dir();
        let local_plugin_stamp = local_plugin_dir
            .as_deref()
            .and_then(|d| compute_plugin_stamp(d).ok());
        let needs_plugin_install = probe.tern_bin.is_some()
            && !probe.plugin_linked
            && local_plugin_stamp.is_some()
            && (force || probe.installed_plugin_version.as_deref() != local_plugin_stamp.as_deref());
        let mut synced_plugin_stamp: Option<String> = None;

        if needs_plugin_install
            && let (Some(tern_bin), Some(plugin_dir), Some(stamp)) = (
                probe.tern_bin.as_deref(),
                local_plugin_dir.as_deref(),
                local_plugin_stamp.as_deref(),
            )
        {
            if !is_host_still_enabled(hub, host_name) {
                return Err("host_disabled: cancelled before plugin sync".into());
            }
            set_step(
                hub,
                host_name,
                ui_state,
                &format!("Đang cài đặt/cập nhật plugin {PLUGIN_ID} ({})...", plugin_semver(stamp)),
            );
            match probe.channel {
                InstallChannel::Ssh => {
                    let addr = if !ssh_target.is_empty() {
                        ssh_target.as_str()
                    } else {
                        return Err("missing SSH target for plugin sync".into());
                    };
                    let tarball = pack_plugin_tarball(plugin_dir, stamp)?;
                    if probe.os == "windows" {
                        install_plugin_ssh_windows(addr, tern_bin, &tarball)?;
                    } else {
                        install_plugin_ssh_posix(addr, tern_bin, &tarball)?;
                    }
                }
                InstallChannel::TernRelay => {
                    install_plugin_via_relay(hub, host_name, &probe, tern_bin, stamp)?;
                }
            }
            let _ = hub.engine.db.update_remote_host_plugin(
                host_name,
                Some(Some(stamp)),
                Some(true),
                Some(false),
            );
            synced_plugin_stamp = Some(stamp.to_string());
        }

        set_step(
            hub,
            host_name,
            ui_state,
            "Đang xác minh kết nối & đồng bộ Bot...",
        );
        hub.invalidate_remote_transport(host_name);
        let _ = hub.engine.db.update_remote_host_install(
            host_name,
            RemoteInstallState::Ready,
            None,
            Some(&probe.os),
            Some(&probe.arch),
            Some(&canonical_bin),
            Some(version::BUILD_ID),
            None,
            Some(None),
        );
        if hub.sync_remote_host(host_name).is_err() && probe.channel == InstallChannel::TernRelay {
            hub.mark_remote_cache_ready(
                host_name,
                version::BUILD_ID,
                synced_plugin_stamp.as_deref().or(probe.installed_plugin_version.as_deref()),
            );
        }
        hub.broadcast_snapshot();
        let detail = if let Some(ref ps) = synced_plugin_stamp {
            format!(
                "tern-bot {} · plugin {} ({}/{})",
                version::BUILD_ID,
                ps,
                probe.os,
                probe.arch
            )
        } else {
            format!(
                "tern-bot {} ({}/{})",
                version::BUILD_ID,
                probe.os,
                probe.arch
            )
        };
        hub.broadcast(HubToBridge::Notice {
            level: "success".into(),
            title: format!("Host {host_name} đã sẵn sàng"),
            detail: Some(detail),
        });
        Ok(())
    })();

    if res.is_ok() {
        state_guard.commit();
    } else if let Err(err) = &res
        && is_host_still_enabled(hub, host_name)
    {
        let failed_key = combined_target_key();
        let _ = hub.engine.db.update_remote_host_install(
            host_name,
            RemoteInstallState::Error,
            None,
            None,
            None,
            None,
            None,
            Some(err),
            Some(Some(&failed_key)),
        );
        state_guard.commit();
        hub.clear_remote_cache_online(host_name, Some(err.clone()));
        hub.broadcast_snapshot();
        hub.broadcast(HubToBridge::Notice {
            level: "error".into(),
            title: format!("Cài/Cập nhật {host_name} thất bại"),
            detail: Some(err.clone()),
        });
    }
    res
}
