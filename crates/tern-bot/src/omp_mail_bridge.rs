//! Embedded OMP Mail Bridge extension materializer for interactive `BotAgent::Omp` chats.
//!
//! Provides direct local-daemon long-poll delivery (`hub.mail_wait_immediate`) for
//! `immediate` and `interrupt` mails with zero SSH/GUI-bridge latency.

use std::fs;
use std::path::PathBuf;

use crate::paths::{Paths, atomic_write_text};

pub const DISABLE_ENV: &str = "TERN_OMP_MAIL_BRIDGE_DISABLE";
const STAMP_FILE: &str = ".stamp";
const INDEX_SOURCE: &str = include_str!("../omp-mail-bridge/index.ts");

pub fn is_globally_disabled() -> bool {
    match std::env::var(DISABLE_ENV) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

pub fn runtime_dir(paths: &Paths) -> PathBuf {
    paths.root.join("runtime").join("omp-mail-bridge")
}

/// Materializes `<data_dir>/runtime/omp-mail-bridge/index.ts` stamped by `BUILD_ID`.
/// Returns `Ok(None)` when disabled via `TERN_OMP_MAIL_BRIDGE_DISABLE`.
pub fn ensure_extension_path(paths: &Paths) -> Result<Option<PathBuf>, String> {
    if is_globally_disabled() {
        return Ok(None);
    }
    let dir = runtime_dir(paths);
    let stamp_path = dir.join(STAMP_FILE);
    let index_path = dir.join("index.ts");
    let expected_stamp = crate::version::BUILD_ID;

    if index_path.is_file()
        && let Ok(current) = fs::read_to_string(&stamp_path)
        && current.trim() == expected_stamp
    {
        return Ok(Some(index_path));
    }

    fs::create_dir_all(&dir)
        .map_err(|e| format!("create omp-mail-bridge runtime dir failed: {e}"))?;
    atomic_write_text(&index_path, INDEX_SOURCE, false)
        .map_err(|e| format!("materialize omp-mail-bridge/index.ts failed: {e}"))?;
    atomic_write_text(&stamp_path, expected_stamp, false)
        .map_err(|e| format!("write omp-mail-bridge stamp failed: {e}"))?;
    Ok(Some(index_path))
}
