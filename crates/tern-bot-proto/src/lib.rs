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

    #[test]
    fn resolve_exec_config_cascade_and_cross_agent_safety() {
        let global = AutomationExecConfig {
            coordinator: AgentModelProfile {
                agent: Some("omp".into()),
                model: Some("anthropic/claude-opus-4-6".into()),
                effort: Some("high".into()),
            },
            worker: AgentModelProfile {
                agent: Some("omp".into()),
                model: Some("deepseek-v4.1-flash".into()),
                effort: Some("medium".into()),
            },
            swarm_enabled: Some(true),
            // [omp-persistent]
            omp_persistent: None,
        };
        let bot_base = AgentModelProfile {
            agent: Some("omp".into()),
            model: Some("base-model".into()),
            effort: Some("low".into()),
        };

        // 1. Inherit all from global when overrides are empty.
        let r1 = resolve_automation_exec_config(
            &global,
            &bot_base,
            &AutomationExecConfig::default(),
            &AutomationExecConfig::default(),
        );
        assert_eq!(r1.coordinator.agent, "omp");
        assert_eq!(r1.coordinator.model.as_deref(), Some("anthropic/claude-opus-4-6"));
        assert_eq!(r1.coordinator.effort.as_deref(), Some("high"));
        assert_eq!(r1.coordinator.source, "default");
        assert_eq!(r1.worker.agent, "omp");
        assert_eq!(r1.worker.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(r1.worker.effort.as_deref(), Some("medium"));
        assert!(r1.swarm_enabled);

        // 2. Per-bot switches Coordinator to agy WITHOUT specifying model -> must NOT leak omp model!
        let bot_override = AutomationExecConfig {
            coordinator: AgentModelProfile {
                agent: Some("agy".into()),
                model: None,
                effort: Some("xhigh".into()),
            },
            worker: AgentModelProfile {
                agent: None,
                model: Some("zai/glm-5".into()),
                effort: None,
            },
            swarm_enabled: None,
            // [omp-persistent]
            omp_persistent: None,
        };
        let r2 = resolve_automation_exec_config(
            &global,
            &bot_base,
            &bot_override,
            &AutomationExecConfig::default(),
        );
        assert_eq!(r2.coordinator.agent, "agy");
        assert_eq!(r2.coordinator.model, None);
        assert_eq!(r2.coordinator.effort.as_deref(), Some("xhigh"));
        assert_eq!(r2.coordinator.source, "bot");
        // Worker keeps global agent "omp" and inherits global effort "medium" with bot model "zai/glm-5".
        assert_eq!(r2.worker.agent, "omp");
        assert_eq!(r2.worker.model.as_deref(), Some("zai/glm-5"));
        assert_eq!(r2.worker.effort.as_deref(), Some("medium"));
        assert_eq!(r2.worker.source, "bot");

        // 3. Per-automation overrides worker to agy with specific model and disables swarm.
        let auto_override = AutomationExecConfig {
            coordinator: AgentModelProfile {
                agent: None,
                model: Some("gemini-4-neon-xhigh".into()),
                effort: None,
            },
            worker: AgentModelProfile {
                agent: Some("agy".into()),
                model: Some("gemini-4-hydrogen-medium".into()),
                effort: Some("medium".into()),
            },
            swarm_enabled: Some(false),
            // [omp-persistent]
            omp_persistent: None,
        };
        let r3 = resolve_automation_exec_config(&global, &bot_base, &bot_override, &auto_override);
        assert_eq!(r3.coordinator.agent, "agy");
        assert_eq!(r3.coordinator.model.as_deref(), Some("gemini-4-neon-xhigh"));
        assert_eq!(r3.coordinator.effort.as_deref(), Some("xhigh"));
        assert_eq!(r3.coordinator.source, "automation");
        assert_eq!(r3.worker.agent, "agy");
        assert_eq!(r3.worker.model.as_deref(), Some("gemini-4-hydrogen-medium"));
        assert_eq!(r3.worker.effort.as_deref(), Some("medium"));
        assert_eq!(r3.worker.source, "automation");
        assert!(!r3.swarm_enabled);
    }

    #[test]
    fn roundtrip_new_bridge_messages() {
        let msg = BridgeToHub::BotAutoDefaultsUpdate {
            config: AutomationExecConfig {
                coordinator: AgentModelProfile {
                    agent: Some("agy".into()),
                    model: Some("gemini-4-neon-xhigh".into()),
                    effort: Some("xhigh".into()),
                },
                worker: AgentModelProfile {
                    agent: Some("omp".into()),
                    model: Some("anthropic/claude-sonnet-5-5".into()),
                    effort: Some("medium".into()),
                },
                swarm_enabled: Some(true),
                // [omp-persistent]
                omp_persistent: None,
            },
        };
        let raw = serde_json::to_string(&msg).unwrap();
        let back: BridgeToHub = serde_json::from_str(&raw).unwrap();
        assert_eq!(msg, back);

        let reply = BridgeToHub::BotReplyPane {
            host: "local".into(),
            pane_id: 99,
            text: "Approve plan".into(),
            use_agent_ask: true,
        };
        let raw_reply = serde_json::to_string(&reply).unwrap();
        let back_reply: BridgeToHub = serde_json::from_str(&raw_reply).unwrap();
        assert_eq!(reply, back_reply);

        let legacy_pane: FleetPane = serde_json::from_str(r#"{"id":7,"title":"omp"}"#).unwrap();
        assert!(!legacy_pane.plan_pending);
        assert_eq!(legacy_pane.status, None);
        assert_eq!(legacy_pane.waiting_kind, None);
        assert_eq!(legacy_pane.waiting_prompt, None);
        assert!(legacy_pane.waiting_options.is_empty());

        let rich_pane = FleetPane {
            id: 8,
            title: "agy".into(),
            is_agent: true,
            agent_kind: Some("agy".into()),
            agent_state: Some("waiting_input".into()),
            plan_pending: false,
            status: Some("waiting".into()),
            waiting_kind: Some("question".into()),
            waiting_prompt: Some("Pick a strategy?".into()),
            waiting_options: vec!["Option A".into(), "Option B".into()],
            ..Default::default()
        };
        let raw_pane = serde_json::to_string(&rich_pane).unwrap();
        let back_pane: FleetPane = serde_json::from_str(&raw_pane).unwrap();
        assert_eq!(rich_pane, back_pane);

        let live_ny = LiveHarnessNeedsYou {
            id: "pane:8".into(),
            host_name: "local".into(),
            bot_ref: "local/orch".into(),
            bot_name: "Orch".into(),
            source_kind: "chat".into(),
            title: "Home Chat".into(),
            source_id: "chat_1".into(),
            session_name: Some("bot:orch".into()),
            pane_id: 8,
            agent: "agy".into(),
            waiting_kind: "question".into(),
            prompt: Some("Pick a strategy?".into()),
            options: vec!["Option A".into(), "Option B".into()],
        };
        let snap = BotsSnapshot {
            live_needs_you: vec![live_ny],
            needs_you_total: 1,
            ..Default::default()
        };
        let raw_snap = serde_json::to_string(&snap).unwrap();
        let back_snap: BotsSnapshot = serde_json::from_str(&raw_snap).unwrap();
        assert_eq!(snap, back_snap);
    }

    // [omp-persistent:start]
    #[test]
    fn omp_persistent_config_serde_normalization_and_cascade() {
        // Legacy JSON without omp_persistent deserializes cleanly.
        let legacy: AutomationExecConfig =
            serde_json::from_str(r#"{"coordinator":{"agent":"omp"},"swarm_enabled":true}"#).unwrap();
        assert_eq!(legacy.omp_persistent, None);

        // Normalization trims verify_cmd, treats off/none and zero rounds/minutes/timeout as None,
        // and preserves max_agents = Some(0) for solo mode.
        let raw_cfg = OmpPersistentConfig {
            enabled: Some(true),
            max_rounds: Some(0),
            max_minutes: Some(45),
            max_agents: Some(0),
            verify_cmd: Some("  cargo test  ".into()),
            verify_timeout_s: Some(0),
        };
        let norm = raw_cfg.normalized();
        assert_eq!(norm.enabled, Some(true));
        assert_eq!(norm.max_rounds, None);
        assert_eq!(norm.max_minutes, Some(45));
        assert_eq!(norm.max_agents, Some(0));
        assert_eq!(norm.verify_cmd.as_deref(), Some("cargo test"));
        assert_eq!(norm.verify_timeout_s, None);

        let off_cfg = OmpPersistentConfig {
            verify_cmd: Some("  OFF ".into()),
            ..Default::default()
        };
        assert!(off_cfg.is_empty());

        // Cascade: automation -> bot -> global.
        let global = AutomationExecConfig {
            omp_persistent: Some(OmpPersistentConfig {
                enabled: Some(true),
                max_rounds: Some(20),
                max_minutes: Some(60),
                max_agents: Some(2),
                verify_cmd: Some("npm test".into()),
                verify_timeout_s: Some(30),
            }),
            ..Default::default()
        };
        let bot_ovr = AutomationExecConfig {
            omp_persistent: Some(OmpPersistentConfig {
                max_rounds: Some(10),
                verify_cmd: Some("cargo test".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let auto_ovr = AutomationExecConfig {
            omp_persistent: Some(OmpPersistentConfig {
                enabled: Some(false),
                max_agents: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let resolved = resolve_automation_exec_config(
            &global,
            &AgentModelProfile::default(),
            &bot_ovr,
            &auto_ovr,
        );
        assert_eq!(resolved.omp_persistent.enabled, Some(false));
        assert_eq!(resolved.omp_persistent.max_rounds, Some(10));
        assert_eq!(resolved.omp_persistent.max_minutes, Some(60));
        assert_eq!(resolved.omp_persistent.max_agents, Some(0));
        assert_eq!(resolved.omp_persistent.verify_cmd.as_deref(), Some("cargo test"));
        assert_eq!(resolved.omp_persistent.verify_timeout_s, Some(30));
        assert!(!resolved.omp_persistent.is_auto_armed());

        // Roundtrip with omp_persistent present.
        let ser = serde_json::to_string(&auto_ovr).unwrap();
        let back: AutomationExecConfig = serde_json::from_str(&ser).unwrap();
        assert_eq!(back, auto_ovr);
    }
    // [omp-persistent:end]
}
