use tern_bot_proto::{FleetHost, HostTransportKind};

/// Classifies how to reach a host based on Tern's `ManagedHost` fields:
/// - `kind == "local"` -> `Local`
/// - Tern Relay endpoint IDs (66 hex chars starting with `01`, or 53 base32 alnum chars, optionally `user@<id>`) or missing address -> `TernRelay`
/// - Everything else (e.g., `dev@10.0.0.5`, `gpu-box`, `user@host:2222`) -> `Ssh`
pub fn classify_host_transport(host: &FleetHost) -> HostTransportKind {
    if host.kind == "local" {
        return HostTransportKind::Local;
    }
    let Some(raw_addr) = host.address.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return HostTransportKind::TernRelay;
    };
    if is_tern_endpoint_address(raw_addr) {
        HostTransportKind::TernRelay
    } else {
        HostTransportKind::Ssh
    }
}

pub fn is_tern_endpoint_address(address: &str) -> bool {
    let target = address
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(address);
    let host_part = target.split(':').next().unwrap_or(target).trim();
    if host_part.len() == 66
        && host_part.starts_with("01")
        && host_part.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return true;
    }
    if host_part.len() == 53
        && host_part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return true;
    }
    false
}
