pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_ID: &str = env!("TERN_BOT_BUILD_ID");
pub const TARGET_OS: &str = env!("TERN_BOT_TARGET_OS");
pub const TARGET_ARCH: &str = env!("TERN_BOT_TARGET_ARCH");

/// Parses `<version>+<hex>` from `tern-bot --version`, `tern-bot build-id`, or probe tokens.
pub fn parse_build_id(raw: &str) -> Option<String> {
    for tok in raw.split_whitespace() {
        let trimmed = tok.trim();
        if let Some((ver, hash)) = trimmed.split_once('+')
            && !ver.is_empty()
            && hash.len() >= 8
            && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(trimmed.to_string());
        }
    }
    None
}
