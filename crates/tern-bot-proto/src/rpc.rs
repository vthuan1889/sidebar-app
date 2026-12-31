use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bot::{BotSummary, CreateBotInput, HostBotStatus};
use crate::extended::{
    AgentCatalogEntry, AutomationExecConfig, AutomationSummary, BotGroupSummary,
    BotMemberSummary, ConnectorSummary, RunSummary,
};
use crate::fleet::FleetSnapshot;
use crate::items::WorkItemSummary;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BotsSnapshot {
    #[serde(default)]
    pub hosts: Vec<HostBotStatus>,
    #[serde(default)]
    pub bots: Vec<BotSummary>,
    #[serde(default)]
    pub items: Vec<WorkItemSummary>,
    #[serde(default)]
    pub runs: Vec<RunSummary>,
    #[serde(default)]
    pub automations: Vec<AutomationSummary>,
    #[serde(default)]
    pub groups: Vec<BotGroupSummary>,
    #[serde(default)]
    pub connectors: Vec<ConnectorSummary>,
    #[serde(default)]
    pub members: Vec<BotMemberSummary>,
    #[serde(default)]
    pub active_workers_total: u32,
    #[serde(default)]
    pub daemon_connected: bool,
    #[serde(default)]
    pub automation_defaults: AutomationExecConfig,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_catalog: Vec<AgentCatalogEntry>,
    #[serde(default)]
    pub local_build_id: Option<String>,
    #[serde(default)]
    pub local_plugin_version: Option<String>,
    #[serde(default)]
    pub generated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiCommandOp {
    OpenBotChat {
        host: String,
        bot_slug: String,
        chat_id: String,
        session_name: String,
        cwd: String,
        program: String,
        args: Vec<String>,
        #[serde(default)]
        env: HashMap<String, String>,
        #[serde(default)]
        use_tern_native_agent: bool,
        #[serde(default)]
        initial_prompt: Option<String>,
        #[serde(default)]
        existing_pane_id: Option<u64>,
        #[serde(default)]
        focus: bool,
        #[serde(default)]
        tab_title: Option<String>,
    },
    PromoteHeadlessPane {
        host: String,
        bot_slug: String,
        chat_id: String,
        source_pane_id: u64,
        source_session_name: String,
        target_session_name: String,
        #[serde(default)]
        focus: bool,
        #[serde(default)]
        tab_title: Option<String>,
    },
    SpawnWorkerPane {
        host: String,
        session_name: String,
        cwd: String,
        program: String,
        args: Vec<String>,
        #[serde(default)]
        env: HashMap<String, String>,
        #[serde(default)]
        use_tern_native_agent: bool,
        #[serde(default)]
        initial_prompt: Option<String>,
        #[serde(default)]
        focus: bool,
        #[serde(default)]
        tab_title: Option<String>,
    },
    SendToPane {
        pane_id: u64,
        text: String,
        #[serde(default)]
        use_agent_ask: bool,
        #[serde(default)]
        allow_when_working: bool,
    },
    ReadPane {
        pane_id: u64,
        #[serde(default)]
        lines: Option<u32>,
        #[serde(default)]
        transcript: bool,
    },
    FocusPane {
        #[serde(default)]
        host: Option<String>,
        #[serde(default)]
        session_name: Option<String>,
        #[serde(default)]
        pane_id: Option<u64>,
    },
    InterruptPane {
        pane_id: u64,
    },
    ClosePane {
        pane_id: u64,
    },
    RemoteExecViaTernPane {
        host: String,
        command: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    RemoteRpcViaHostSend {
        host: String,
        method: String,
        params_b64: String,
        #[serde(default)]
        remote_bin: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiCommand {
    pub id: String,
    pub op: UiCommandOp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiCommandAck {
    pub id: String,
    pub ok: bool,
    #[serde(default)]
    pub pane_id: Option<u64>,
    #[serde(default)]
    pub session_id: Option<u64>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// NDJSON messages sent from `plugin/window.luau` -> `tern-bot bridge-stdio` -> `tern-bot daemon`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeToHub {
    FleetSnapshot(FleetSnapshot),
    TernEvent {
        event: String,
        #[serde(default)]
        pane_id: Option<u64>,
        #[serde(default)]
        status: Option<i64>,
        #[serde(default)]
        state: Option<String>,
        #[serde(default)]
        result: Option<String>,
    },
    UiCommandAck(UiCommandAck),
    BotCreate(CreateBotInput),
    BotUpdateSettings {
        bot_ref: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        automation_config: Option<AutomationExecConfig>,
        #[serde(default)]
        working_dirs: Option<Vec<String>>,
    },
    BotDiscoverWorkingDirs {
        bot_ref: String,
    },
    BotAutoDefaultsUpdate {
        config: AutomationExecConfig,
    },
    BotRefreshCatalog,
    BotTogglePause {
        bot_ref: String,
        paused: bool,
    },
    BotOpenChat {
        bot_ref: String,
        #[serde(default)]
        chat_id: Option<String>,
        #[serde(default)]
        thread_key: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        new_chat: bool,
        #[serde(default)]
        agent: Option<String>,
    },
    BotPromoteHeadless {
        bot_ref: String,
        chat_id: String,
    },
    BotStopHeadless {
        bot_ref: String,
        chat_id: String,
    },
    BotOpenWorker {
        host: String,
        #[serde(default)]
        session_name: Option<String>,
        #[serde(default)]
        pane_id: Option<u64>,
    },
    BotDelete {
        bot_ref: String,
        #[serde(default)]
        delete_folder: bool,
    },
    BotRequestHomeFiles {
        bot_ref: String,
    },
    BotSaveHomeFile {
        bot_ref: String,
        file: String,
        content: String,
    },
    BotRequestMail {
        bot_ref: String,
        #[serde(default)]
        limit: Option<usize>,
    },
    BotWakeMail {
        bot_ref: String,
        mail_id: String,
        #[serde(default)]
        wake_mode: Option<String>,
    },
    BotAckMail {
        bot_ref: String,
        mail_id: String,
    },
    BotAddItem {
        bot_ref: String,
        title: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        done_means: Option<String>,
        #[serde(default)]
        dispatch: bool,
        #[serde(default)]
        wake_mode: Option<String>,
    },
    BotUpdateItemStatus {
        bot_ref: String,
        item_id: i64,
        status: String,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        force: bool,
    },
    BotWorkerStop {
        host: String,
        dispatch_id: String,
    },
    BotWorkerRelease {
        host: String,
        dispatch_id: String,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        delete_branch: bool,
    },
    BotAutoCreate {
        bot_ref: String,
        name: String,
        #[serde(default)]
        description: Option<String>,
        trigger_kind: String,
        #[serde(default)]
        trigger_spec: Value,
        prompt: String,
        #[serde(default)]
        target_chat_mode: Option<String>,
        #[serde(default)]
        exec_config: Option<AutomationExecConfig>,
    },
    BotAutoUpdate {
        bot_ref: String,
        automation_id: String,
        name: String,
        #[serde(default)]
        description: Option<String>,
        trigger_kind: String,
        #[serde(default)]
        trigger_spec: Value,
        prompt: String,
        #[serde(default)]
        target_chat_mode: Option<String>,
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        exec_config: Option<AutomationExecConfig>,
    },
    BotAutoToggle {
        bot_ref: String,
        automation_id: String,
        enabled: bool,
    },
    BotAutoRunNow {
        bot_ref: String,
        automation_id: String,
    },
    BotAutoDelete {
        bot_ref: String,
        automation_id: String,
    },
    BotGroupCreate {
        name: String,
        members: Vec<String>,
    },
    BotGroupPost {
        group_id: String,
        from: String,
        text: String,
    },
    BotGroupDelete {
        group_id: String,
    },
    BotConnectorToggle {
        bot_ref: String,
        connector_id: String,
        enabled: bool,
    },
    BotMemberSetAllowed {
        bot_ref: String,
        member_id: String,
        allowed: bool,
    },
    BotHostSetEnabled {
        host_name: String,
        enabled: bool,
    },
    BotHostUpdate {
        host_name: String,
        #[serde(default)]
        force: bool,
    },
    BotHostUpdateAll {
        #[serde(default)]
        force: bool,
    },
    BotRefresh,
}

/// NDJSON messages sent from `tern-bot daemon` -> `tern-bot bridge-stdio` -> `plugin/window.luau`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HubToBridge {
    BotsSnapshot {
        snapshot: BotsSnapshot,
    },
    AgentCatalog {
        catalog: Vec<AgentCatalogEntry>,
    },
    BotHomeFiles {
        bot_ref: String,
        soul: String,
        memory: String,
    },
    BotMail {
        bot_ref: String,
        messages: Vec<crate::MailMessageSummary>,
    },
    UiCommand(UiCommand),
    Notice {
        level: String,
        title: String,
        #[serde(default)]
        detail: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcRequest {
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn ok(id: impl Into<String>, result: Value) -> Self {
        Self {
            id: id.into(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: impl Into<String>, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ok: false,
            result: None,
            error: Some(RpcError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurnStreamRequest {
    pub slug: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub thread_key: Option<String>,
    #[serde(default)]
    pub topic: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ChatTurnStreamEvent {
    Started {
        chat_id: String,
        thread_key: String,
        bot_ref: String,
    },
    Delta {
        text: String,
    },
    ToolBlocked {
        tool_name: String,
        reason: String,
    },
    Done {
        chat_id: String,
        thread_key: String,
        #[serde(default)]
        provider_session_id: Option<String>,
        #[serde(default)]
        preview: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}
