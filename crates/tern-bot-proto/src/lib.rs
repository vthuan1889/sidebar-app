pub mod bot;
pub mod extended;
pub mod fleet;
pub mod items;
pub mod rpc;

pub use bot::*;
pub use extended::*;
pub use fleet::*;
pub use items::*;
pub use rpc::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_ref_parse_and_slugify() {
        assert_eq!(
            BotRef::parse("localdev2/code-reviewer").unwrap(),
            BotRef::new("localdev2", "code-reviewer")
        );
        assert_eq!(BotRef::parse("orch").unwrap(), BotRef::new("local", "orch"));
        assert!(BotRef::parse("host/Bad_Slug").is_err());
        assert!(BotRef::parse("/orch").is_err());
        assert_eq!(slugify("Điều phối đa tác vụ #1"), "dieu-phoi-da-tac-vu-1");
        assert!(is_valid_slug(&slugify("Orchestrator Bot")));
    }

    #[test]
    fn rpc_and_bridge_roundtrip() {
        let msg = HubToBridge::BotsSnapshot {
            snapshot: BotsSnapshot {
                hosts: vec![HostBotStatus {
                    host_name: "localdev2".into(),
                    host_kind: "remote".into(),
                    address: Some("dev@localdev2".into()),
                    transport: HostTransportKind::Ssh,
                    online: true,
                    rtt_ms: Some(14.5),
                    daemon_version: Some("0.1.0".into()),
                    max_concurrent_workers: 4,
                    active_workers: 1,
                    last_error: None,
                    ..Default::default()
                }],
                bots: vec![],
                items: vec![],
                needs_you_total: 0,
                active_workers_total: 0,
                daemon_connected: true,
                generated_at: 1234567890,
                ..Default::default()
            },
        };
        let raw = serde_json::to_string(&msg).unwrap();
        let back: HubToBridge = serde_json::from_str(&raw).unwrap();
        assert_eq!(msg, back);
    }
}
