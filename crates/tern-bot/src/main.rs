use std::path::PathBuf;

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use tern_bot_proto::{BotRef, BotRole, ChatTurnStreamEvent, ChatTurnStreamRequest, CreateBotInput, HostTransportKind, RpcRequest};

use tern_bot::bridge::run_bridge_stdio;
use tern_bot::daemon::{call_daemon_rpc, read_daemon_endpoint, run_daemon};
use tern_bot::engine::LocalEngine;
use tern_bot::gateway::{DEFAULT_GATEWAY_PORT, GatewayConfig, run_gateway_server};
use tern_bot::paths::{Paths, base64_decode};
use tern_bot::serve_stdio::run_serve_stdio;
use tern_bot::transport::HostTransport;
use tern_bot::transport::gateway::{
    GatewayHostConfig, ScopedGatewayTransport, find_gateway_host, remove_gateway_host,
    save_gateway_host,
};
use tern_bot::transport::relay::{RPC_BEGIN_MARKER, RPC_END_MARKER};

fn non_blank_value(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        Err("value must not be blank".into())
    } else {
        Ok(value.to_string())
    }
}

#[derive(Parser)]
#[command(
    name = "tern-bot",
    version = tern_bot::version::BUILD_ID,
    about = "TTbot core engine, multi-host federation, and CLI"
)]
struct Cli {
    #[arg(long, global = true, help = "Override bot data directory (default ~/.tern-bots)")]
    data_dir: Option<PathBuf>,

    #[arg(long, global = true, help = "Output machine-readable JSON")]
    json: bool,

    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize bot data directory and SQLite database
    Init,
    /// Run background daemon for local hub, scheduler, and remote host sync
    Daemon {
        #[arg(long)]
        listen: Option<String>,
    },
    /// Run JSON-RPC server over stdin/stdout (used by SSH transport on remote hosts)
    ServeStdio,
    /// Run NDJSON bridge between Tern window.luau and local tern-bot daemon
    BridgeStdio,
    /// Execute one JSON-RPC call locally and print response (used by Tern Relay fallback)
    Rpc {
        #[arg(long)]
        method: String,
        #[arg(long)]
        params_b64: Option<String>,
        #[arg(long)]
        framed: bool,
    },
    /// Show daemon status and bot counts
    Status,
    /// Create a new bot on local or remote host
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "local")]
        host: String,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long, default_value = "")]
        purpose: String,
        #[arg(long)]
        template: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long = "work-dir")]
        work_dirs: Vec<String>,
    },
    /// List bots across local and connected remote hosts
    List {
        #[arg(long)]
        host: Option<String>,
    },
    /// Show detailed bot info
    Show {
        bot: String,
    },
    /// Update bot settings
    Set {
        bot: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long)]
        purpose: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        auto_coord_agent: Option<String>,
        #[arg(long)]
        auto_coord_model: Option<String>,
        #[arg(long)]
        auto_coord_effort: Option<String>,
        #[arg(long)]
        auto_worker_agent: Option<String>,
        #[arg(long)]
        auto_worker_model: Option<String>,
        #[arg(long)]
        auto_worker_effort: Option<String>,
        #[arg(long)]
        auto_swarm: Option<bool>,
        // [omp-persistent:start]
        #[arg(long)]
        auto_omp_persistent: Option<bool>,
        #[arg(long)]
        auto_omp_max_rounds: Option<u32>,
        #[arg(long)]
        auto_omp_max_minutes: Option<u32>,
        #[arg(long)]
        auto_omp_max_agents: Option<u32>,
        #[arg(long)]
        auto_omp_verify: Option<String>,
        #[arg(long)]
        auto_omp_verify_timeout: Option<u32>,
        // [omp-persistent:end]
        #[arg(long)]
        clear_auto_override: bool,
        #[arg(long = "work-dir")]
        work_dirs: Vec<String>,
        #[arg(long = "add-work-dir")]
        add_work_dirs: Vec<String>,
        #[arg(long = "rm-work-dir")]
        rm_work_dirs: Vec<String>,
        #[arg(long = "clear-work-dirs")]
        clear_work_dirs: bool,
        #[arg(long = "discover-work-dirs")]
        discover_work_dirs: bool,
    },
    /// Pause a bot
    Pause { bot: String },
    /// Resume a paused bot
    Resume { bot: String },
    /// Delete a bot
    Delete {
        bot: String,
        #[arg(long)]
        delete_folder: bool,
    },
    /// Manage bot chats
    Chat {
        #[command(subcommand)]
        sub: ChatCommands,
    },
    /// Manage bot MEMORY.md
    Memory {
        #[command(subcommand)]
        sub: MemoryCommands,
    },
    /// Manage bot skills/
    Skill {
        #[command(subcommand)]
        sub: SkillCommands,
    },
    /// Inspect Tern hosts, sessions, tabs, and panes
    Fleet {
        #[command(subcommand)]
        sub: FleetCommands,
    },
    /// Manage Work Items
    Item {
        #[command(subcommand)]
        sub: ItemCommands,
    },
    /// Manage Orchestrator runs (Phase 2)
    Run {
        #[command(subcommand)]
        sub: RunCommands,
    },
    /// Manage Task DAG nodes inside a run (Phase 2)
    Task {
        #[command(subcommand)]
        sub: TaskCommands,
    },
    /// Manage worker dispatches across local and remote hosts (Phase 2)
    Worker {
        #[command(subcommand)]
        sub: WorkerCommands,
    },
    /// Send/check/ask/reply/done via FIFO leased mailbox (Phase 2 & 5)
    Mail {
        #[command(subcommand)]
        sub: MailCommands,
    },
    /// Manage schedules, Look-Around & Memory Upkeep (Phase 4)
    Auto {
        #[command(subcommand)]
        sub: AutoCommands,
    },
    /// Manage cross-host Bot Groups (Phase 5)
    Group {
        #[command(subcommand)]
        sub: GroupCommands,
    },
    /// Manage outbound-only External Connectors (Phase 6)
    Connector {
        #[command(subcommand)]
        sub: ConnectorCommands,
    },
    /// Manage external sender Allowlist (Phase 6)
    Member {
        #[command(subcommand)]
        sub: MemberCommands,
    },
    /// Manage remote host installation and auto-updates
    Host {
        #[command(subcommand)]
        sub: HostCommands,
    },
    /// Run Zero-SSH Scoped Bot Gateway server for Studio OS nodes (:55895)
    Gateway {
        #[arg(long, default_value_t = format!("127.0.0.1:{DEFAULT_GATEWAY_PORT}"))]
        listen: String,
        #[arg(long)]
        secret: Option<String>,
        #[arg(long)]
        env_file: Option<PathBuf>,
        #[arg(long)]
        node_id: Option<String>,
    },
    /// Chat remotely with a scoped bot over Zero-SSH Gateway (no SSH/terminal)
    ChatRemote {
        bot: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    /// Discover available AI agents, models, and effort options
    Models {
        #[arg(long)]
        refresh: bool,
    },
    /// Print deterministic source BUILD_ID
    BuildId,
    /// Print deterministic sidebar-app plugin stamp (<version>+<hash>)
    PluginStamp,
    /// Internal: run detached headless turn loop for a bot thread chat
    #[command(hide = true)]
    HeadlessTurn {
        #[arg(long)]
        slug: String,
        #[arg(long)]
        chat: String,
        #[arg(long)]
        thread: String,
    },
    /// Internal: live-tail an active headless session and seamlessly hand off to interactive CLI
    #[command(hide = true)]
    HeadlessAttach {
        #[arg(long)]
        slug: String,
        #[arg(long)]
        chat: String,
    },
    // [omp-persistent:start]
    /// Internal callback used by the embedded OMP persistent-mode extension
    #[command(hide = true, name = "omp-persistent-event")]
    OmpPersistentEvent {
        #[arg(long)]
        payload_b64: String,
    },
    // [omp-persistent:end]
}

#[derive(Subcommand)]
enum ChatCommands {
    List {
        bot: String,
        #[arg(long)]
        all: bool,
    },
    Open {
        bot: String,
        #[arg(long)]
        chat: Option<String>,
        #[arg(long)]
        new: bool,
    },
}

#[derive(Subcommand)]
enum MemoryCommands {
    List { bot: String },
    Add {
        bot: String,
        #[arg(long)]
        fact: String,
    },
    Forget {
        bot: String,
        #[arg(long)]
        fact: String,
    },
    History { bot: String },
    Undo { bot: String },
}

#[derive(Subcommand)]
enum SkillCommands {
    List { bot: String },
    Sync { bot: String },
}

#[derive(Subcommand)]
enum FleetCommands {
    Ls {
        #[arg(long)]
        host: Option<String>,
    },
    Read {
        pane_id: u64,
        #[arg(long)]
        lines: Option<u32>,
        #[arg(long)]
        transcript: bool,
    },
    Send {
        pane_id: u64,
        #[arg(long)]
        text: String,
        #[arg(long)]
        ask: bool,
    },
    Focus {
        #[arg(long)]
        pane: Option<u64>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        host: Option<String>,
    },
    Interrupt {
        pane_id: u64,
    },
}

#[derive(Subcommand)]
enum RunCommands {
    Create {
        #[arg(long, default_value = "local/orch")]
        bot: String,
        #[arg(long)]
        objective: String,
        #[arg(long, default_value = ".")]
        cwd: String,
    },
    List {
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        status: Option<String>,
    },
    Show {
        id: String,
        #[arg(long, default_value = "local")]
        host: String,
    },
    Complete {
        id: String,
        #[arg(long, default_value = "completed")]
        status: String,
        #[arg(long)]
        force: bool,
        #[arg(long, default_value = "local")]
        host: String,
    },
}

#[derive(Subcommand)]
enum TaskCommands {
    Create {
        #[arg(long, value_parser = non_blank_value)]
        run: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        spec: String,
        #[arg(long, value_parser = non_blank_value)]
        deps: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        host: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        repo: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value = "keep", value_parser = non_blank_value)]
        worktree: String,
        #[arg(long)]
        auto_dispatch: bool,
        #[arg(long)]
        item: Option<i64>,
    },
    List {
        #[arg(long, value_parser = non_blank_value)]
        run: String,
        #[arg(long)]
        ready: bool,
    },
}

#[derive(Subcommand)]
enum WorkerCommands {
    Start {
        #[arg(long, value_parser = non_blank_value)]
        run: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        task: Option<String>,
        #[arg(long)]
        spec: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        host: Option<String>,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        repo: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        worktree: Option<String>,
        #[arg(long, default_value = "tern_pane")]
        mode: String,
        #[arg(long, value_parser = non_blank_value)]
        reuse_dispatch: Option<String>,
        #[arg(long)]
        terminal: Option<u64>,
        #[arg(long, value_parser = non_blank_value)]
        creator_dispatch: Option<String>,
        #[arg(long)]
        no_wait_ui: bool,
        #[arg(long)]
        focus: bool,
        // [omp-persistent:start]
        /// Auto-arm OMP persistent mode on this worker (OMP only)
        #[arg(long)]
        persistent: bool,
        #[arg(long)]
        max_rounds: Option<u32>,
        #[arg(long)]
        max_minutes: Option<u32>,
        #[arg(long)]
        max_agents: Option<u32>,
        #[arg(long)]
        verify: Option<String>,
        #[arg(long)]
        verify_timeout: Option<u32>,
        // [omp-persistent:end]
    },
    List {
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        active: bool,
    },
    Read {
        dispatch_id: String,
        #[arg(long)]
        lines: Option<u32>,
        #[arg(long)]
        transcript: bool,
    },
    Send {
        dispatch_id: String,
        #[arg(long)]
        body: String,
        #[arg(long)]
        nudge: bool,
        #[arg(long, default_value = "follow_up")]
        msg_type: String,
        /// Mail id of the worker question this follow-up answers.
        #[arg(long = "for")]
        for_mail: Option<String>,
    },
    Stop { dispatch_id: String },
    Release {
        dispatch_id: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        delete_branch: bool,
    },
    Retain { dispatch_id: String },
    Abandon { dispatch_id: String },
}

#[derive(Subcommand)]
enum MailCommands {
    Send {
        #[arg(long)]
        to: String,
        #[arg(long)]
        from: Option<String>,
        #[arg(long, default_value = "note")]
        msg_type: String,
        #[arg(long, default_value = "")]
        subject: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        item: Option<i64>,
        #[arg(long)]
        to_chat: Option<String>,
        /// Store passively without waking the target bot (piggybacked on its next turn)
        #[arg(long)]
        no_wake: bool,
        /// Wake/steer the target bot immediately even while it is Working
        #[arg(long, alias = "wake-now", conflicts_with = "no_wake")]
        urgent: bool,
        /// Interrupt the target bot's current turn before delivering this mail
        #[arg(long, conflicts_with = "no_wake")]
        interrupt: bool,
        /// Mail urgency: passive | normal | immediate | interrupt
        #[arg(long)]
        urgency: Option<String>,
        /// Deprecated alias: waking bot targets is now the default
        #[arg(long, hide = true, conflicts_with = "no_wake")]
        nudge: bool,
        #[arg(long, default_value = "auto")]
        wake_mode: String,
    },
    Read {
        id: String,
        #[arg(long)]
        host: Option<String>,
    },
    Ask {
        #[arg(long)]
        dispatch_id: Option<String>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        question: String,
        #[arg(long)]
        options: Option<String>,
        #[arg(long, default_value_t = 600000)]
        timeout_ms: u64,
        #[arg(long)]
        resume: Option<String>,
        #[arg(long)]
        thread: Option<String>,
        /// Store passively without waking the target bot (piggybacked on its next turn)
        #[arg(long)]
        no_wake: bool,
        /// Wake/steer the target bot immediately even while it is Working
        #[arg(long, alias = "wake-now", conflicts_with = "no_wake")]
        urgent: bool,
        /// Interrupt the target bot's current turn before delivering this mail
        #[arg(long, conflicts_with = "no_wake")]
        interrupt: bool,
        /// Mail urgency: passive | normal | immediate | interrupt
        #[arg(long)]
        urgency: Option<String>,
        /// Deprecated alias: waking bot targets is now the default
        #[arg(long, hide = true, conflicts_with = "no_wake")]
        nudge: bool,
        #[arg(long, default_value = "auto")]
        wake_mode: String,
    },
    Check {
        #[arg(long)]
        to: String,
        #[arg(long, value_parser = non_blank_value)]
        types: Option<String>,
        #[arg(long, value_parser = non_blank_value)]
        ack: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 15000)]
        timeout_ms: u64,
    },
    Reply {
        id: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<String>,
        #[arg(long)]
        from: Option<String>,
        /// Store passively without waking the target bot (piggybacked on its next turn)
        #[arg(long)]
        no_wake: bool,
        /// Wake/steer the target bot immediately even while it is Working
        #[arg(long, alias = "wake-now", conflicts_with = "no_wake")]
        urgent: bool,
        /// Interrupt the target bot's current turn before delivering this mail
        #[arg(long, conflicts_with = "no_wake")]
        interrupt: bool,
        /// Mail urgency: passive | normal | immediate | interrupt
        #[arg(long)]
        urgency: Option<String>,
        /// Deprecated alias: waking bot targets is now the default
        #[arg(long, hide = true, conflicts_with = "no_wake")]
        nudge: bool,
        #[arg(long, default_value = "auto")]
        wake_mode: String,
    },
    Done {
        #[arg(long)]
        dispatch_id: Option<String>,
        #[arg(long, default_value = "succeeded")]
        outcome: String,
        #[arg(long, default_value = "Worker done")]
        subject: String,
        #[arg(long)]
        body: String,
        #[arg(long)]
        files: Option<String>,
    },
}

#[derive(clap::Args, Debug, Clone, Default)]
struct AutoExecArgs {
    #[arg(long)]
    coord_agent: Option<String>,
    #[arg(long)]
    coord_model: Option<String>,
    #[arg(long)]
    coord_effort: Option<String>,
    #[arg(long)]
    worker_agent: Option<String>,
    #[arg(long)]
    worker_model: Option<String>,
    #[arg(long)]
    worker_effort: Option<String>,
    #[arg(long)]
    swarm: Option<bool>,
    // [omp-persistent:start]
    #[arg(long)]
    omp_persistent: Option<bool>,
    #[arg(long)]
    omp_max_rounds: Option<u32>,
    #[arg(long)]
    omp_max_minutes: Option<u32>,
    #[arg(long)]
    omp_max_agents: Option<u32>,
    #[arg(long)]
    omp_verify: Option<String>,
    #[arg(long)]
    omp_verify_timeout: Option<u32>,
    // [omp-persistent:end]
}

impl AutoExecArgs {
    fn has_any(&self) -> bool {
        self.coord_agent.is_some()
            || self.coord_model.is_some()
            || self.coord_effort.is_some()
            || self.worker_agent.is_some()
            || self.worker_model.is_some()
            || self.worker_effort.is_some()
            || self.swarm.is_some()
            // [omp-persistent:start]
            || self.omp_persistent.is_some()
            || self.omp_max_rounds.is_some()
            || self.omp_max_minutes.is_some()
            || self.omp_max_agents.is_some()
            || self.omp_verify.is_some()
            || self.omp_verify_timeout.is_some()
            // [omp-persistent:end]
    }
}

#[derive(Subcommand)]
enum AutoDefaultsCommands {
    Show,
    Set {
        #[command(flatten)]
        exec: AutoExecArgs,
        #[arg(long)]
        reset: bool,
    },
}

#[derive(Subcommand)]
enum AutoCommands {
    Add {
        #[arg(long)]
        bot: String,
        #[arg(long)]
        name: String,
        #[arg(long, short = 'd')]
        description: Option<String>,
        #[arg(long)]
        cron: Option<String>,
        #[arg(long)]
        every: Option<String>,
        #[arg(long = "in")]
        in_dur: Option<String>,
        #[arg(long)]
        event: Option<String>,
        #[arg(long)]
        look_around: bool,
        #[arg(long)]
        memory_upkeep: bool,
        #[arg(long, default_value = "")]
        prompt: String,
        #[arg(long, default_value = "new")]
        chat: String,
        #[arg(long)]
        expires_in: Option<String>,
        /// Work Item this automation wakes the bot for (keeps the item open until it ends).
        #[arg(long)]
        item: Option<i64>,
        #[command(flatten)]
        exec: AutoExecArgs,
    },
    #[command(visible_alias = "update")]
    Edit {
        id: String,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, short = 'd')]
        description: Option<String>,
        #[arg(long)]
        cron: Option<String>,
        #[arg(long)]
        every: Option<String>,
        #[arg(long = "in")]
        in_dur: Option<String>,
        #[arg(long)]
        event: Option<String>,
        #[arg(long)]
        look_around: bool,
        #[arg(long)]
        memory_upkeep: bool,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        chat: Option<String>,
        #[arg(long)]
        expires_in: Option<String>,
        #[arg(long)]
        clear_expires: bool,
        #[arg(long)]
        item: Option<i64>,
        #[command(flatten)]
        exec: AutoExecArgs,
        #[arg(long)]
        clear_exec_override: bool,
    },
    Defaults {
        #[command(subcommand)]
        sub: AutoDefaultsCommands,
    },
    Report {
        #[arg(long)]
        run: String,
        #[arg(long, default_value = "succeeded")]
        status: String,
        #[arg(long, default_value = "")]
        summary: String,
    },
    List {
        #[arg(long)]
        bot: Option<String>,
    },
    Enable { id: String },
    Disable { id: String },
    Delete { id: String },
    RunNow {
        id: String,
        #[arg(long)]
        bot: Option<String>,
    },
    History {
        id: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Subcommand)]
enum GroupCommands {
    Create {
        #[arg(long)]
        name: String,
        #[arg(long = "member")]
        members: Vec<String>,
    },
    List,
    Show { group: String },
    AddMember {
        group: String,
        bot: String,
    },
    RemoveMember {
        group: String,
        bot: String,
    },
    Delete { group: String },
    Messages {
        group: String,
        #[arg(long, default_value_t = 40)]
        limit: usize,
    },
    Post {
        group: String,
        #[arg(long, default_value = "owner")]
        from: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        text_file: Option<String>,
        #[arg(long, default_value_t = 0)]
        handoff_depth: u32,
        #[arg(long, default_value = "auto")]
        wake_mode: String,
    },
}

#[derive(Subcommand)]
enum ConnectorCommands {
    Add {
        #[arg(long)]
        bot: String,
        #[arg(long)]
        kind: String,
        #[arg(long)]
        config_json: Option<String>,
        #[arg(long)]
        bot_token: Option<String>,
        #[arg(long)]
        app_token: Option<String>,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        secret: Option<String>,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        listen: Option<String>,
    },
    List {
        #[arg(long)]
        bot: Option<String>,
    },
    Enable { id: String },
    Disable { id: String },
    Delete { id: String },
    Test { id: String },
}

#[derive(Subcommand)]
enum MemberCommands {
    List {
        #[arg(long)]
        bot: Option<String>,
    },
    Allow { id: String },
    Deny { id: String },
}

#[derive(Subcommand)]
enum HostCommands {
    Ls,
    Enable { host: String },
    Disable { host: String },
    Update {
        host: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        force: bool,
    },
    /// Connect a remote Studio OS node via Zero-SSH Scoped Bot Gateway
    AddGateway {
        #[arg(long)]
        name: String,
        #[arg(long)]
        url: String,
        #[arg(long)]
        token: String,
    },
    /// Remove a configured Scoped Bot Gateway host
    RemoveGateway {
        name: String,
    },
}

#[derive(Subcommand)]
enum ItemCommands {
    Add {
        #[arg(long)]
        bot: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        done_means: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        dispatch: bool,
        #[arg(long, default_value = "auto")]
        wake_mode: String,
        #[arg(long)]
        from: Option<String>,
    },
    List {
        #[arg(long)]
        bot: Option<String>,
        #[arg(long)]
        all: bool,
    },
    Show {
        id: i64,
        #[arg(long, default_value = "local")]
        host: String,
    },
    Set {
        id: i64,
        #[arg(long, default_value = "local")]
        host: String,
        #[arg(long)]
        expected_version: Option<i64>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        done_means: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        comment: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        reason: Option<String>,
    },
    Done {
        id: i64,
        #[arg(long, default_value = "local")]
        host: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        reason: Option<String>,
    },
    Cancel {
        id: i64,
        #[arg(long, default_value = "local")]
        host: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        force: bool,
    },
    Comment {
        id: i64,
        #[arg(long, default_value = "local")]
        host: String,
        #[arg(long)]
        text: String,
    },
    Reassign {
        id: i64,
        #[arg(long, default_value = "local")]
        host: String,
        /// `owner`, or a bot on the item's host (`<slug>` or `<host>/<slug>`).
        #[arg(long)]
        to: String,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        expected_version: Option<i64>,
    },
}

fn main() {
    let handle = std::thread::Builder::new()
        .name("tern-bot-main".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let cli = Cli::parse();
            let json_mode = cli.json;
            let res = run(cli);
            if let Err(err) = res {
                let exit_code = if err.starts_with("ask_timeout:") {
                    124
                } else if err.starts_with("consumer_fenced:") {
                    2
                } else {
                    1
                };
                if json_mode {
                    let (code, msg) = err.split_once(':').unwrap_or(("error", &err));
                    println!(
                        "{}",
                        json!({ "ok": false, "error": code.trim(), "message": msg.trim() })
                    );
                } else {
                    eprintln!("tern-bot: {err}");
                }
                std::process::exit(exit_code);
            }
        })
        .expect("spawn main thread");
    if handle.join().is_err() {
        std::process::exit(101);
    }
}

fn env_chat_and_pane() -> (Option<String>, Option<u64>) {
    let chat_id = std::env::var("TERN_BOT_CHAT_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let pane_id = std::env::var("TERN_PANE")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok());
    (chat_id, pane_id)
}

fn resolve_cli_from_addr(explicit: Option<String>, fallback: &str) -> String {
    let env_slug = std::env::var("TERN_BOT_SLUG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let env_host = std::env::var("TERN_BOT_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    match explicit.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        None => {
            if let Some(sl) = env_slug {
                format!("bot:{}/{sl}", env_host.unwrap_or_else(|| "local".into()))
            } else {
                fallback.to_string()
            }
        }
        Some(raw) => {
            if !raw.contains(':')
                && let (Some(h), Some(sl)) = (env_host, env_slug)
                && raw.eq_ignore_ascii_case(&sl)
            {
                format!("bot:{h}/{sl}")
            } else {
                raw
            }
        }
    }
}

fn resolve_cli_from_chat_and_pane(resolved_from: &str) -> (Option<String>, Option<u64>) {
    let Some(rest) = resolved_from.strip_prefix("bot:") else {
        return (None, None);
    };
    let (env_chat, env_pane) = env_chat_and_pane();
    let env_slug = std::env::var("TERN_BOT_SLUG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(sl) = env_slug {
        let (_, resolved_slug) = rest.split_once('/').unwrap_or(("local", rest));
        if !resolved_slug.eq_ignore_ascii_case(&sl) {
            return (None, None);
        }
    }
    (env_chat, env_pane)
}

fn default_mail_ask_target(paths: &Paths, dispatch_id: Option<&str>) -> String {
    if let Some(did) = dispatch_id
        && let Ok(eng) = LocalEngine::open(paths.clone())
        && let Ok(Some(disp)) = eng.db.get_dispatch(did)
        && let Some(parent_id) = disp.creator_dispatch_id
        && let Ok(Some(parent)) = eng.db.get_dispatch(&parent_id)
        && parent.run_id == disp.run_id
        && matches!(
            parent.status.as_str(),
            "spawning" | "running" | "waiting_reply"
        )
    {
        return format!("dispatch:{}", parent.id);
    }
    "bot:local/orch".into()
}

fn resolve_dispatch_id_from_env(paths: &Paths, explicit: Option<String>) -> Option<String> {
    if let Some(d) = explicit.filter(|s| !s.trim().is_empty()) {
        return Some(d);
    }
    if let Ok(d) = std::env::var("TERN_BOT_DISPATCH_ID")
        && !d.trim().is_empty()
    {
        return Some(d);
    }
    let pid = std::env::var("TERN_PANE")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())?;
    let res = call_host_or_local(paths, "local", "workers.resolve_pane", json!({ "pane_id": pid })).ok()?;
    res.get("dispatch")
        .and_then(|d| d.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
}

fn call_host_or_local(
    paths: &Paths,
    host: &str,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    if read_daemon_endpoint(paths).is_some()
        && let Ok(v) = call_daemon_rpc(
            paths,
            "hub.route",
            json!({
                "host": host,
                "method": method,
                "params": params,
            }),
        )
    {
        return Ok(v);
    }
    if host.trim().is_empty() || host.eq_ignore_ascii_case("local") {
        let eng = LocalEngine::open(paths.clone())?;
        let resp = eng.handle_rpc(RpcRequest {
            id: "cli".into(),
            method: method.into(),
            params,
        });
        if resp.ok {
            return Ok(resp.result.unwrap_or(Value::Null));
        }
        let err = resp.error.unwrap();
        return Err(format!("{}: {}", err.code, err.message));
    }
    // Check if host matches local host name directly.
    let eng = LocalEngine::open(paths.clone())?;
    if host.eq_ignore_ascii_case(&eng.local_host_name()) {
        let resp = eng.handle_rpc(RpcRequest {
            id: "cli".into(),
            method: method.into(),
            params,
        });
        if resp.ok {
            return Ok(resp.result.unwrap_or(Value::Null));
        }
        let err = resp.error.unwrap();
        return Err(format!("{}: {}", err.code, err.message));
    }
    if let Some(gw) = find_gateway_host(paths, host) {
        let tr = ScopedGatewayTransport::from_config(&gw);
        return tr.call(method, params, std::time::Duration::from_secs(20));
    }
    Err(format!(
        "daemon_required: remote host '{host}' requires running tern-bot daemon"
    ))
}

fn run(cli: Cli) -> Result<(), String> {
    let paths = Paths::resolve(cli.data_dir.as_deref())
        .map_err(|e| format!("resolve data dir failed: {e}"))?;

    match cli.cmd {
        Commands::Init => {
            let eng = LocalEngine::open(paths.clone())?;
            let out = json!({
                "ok": true,
                "data_dir": paths.root.to_string_lossy(),
                "db_path": paths.db_path().to_string_lossy(),
                "host_name": eng.local_host_name(),
            });
            print_val(&out, cli.json, || {
                format!("Initialized tern-bot at {}", paths.root.display())
            });
            Ok(())
        }
        Commands::Daemon { listen } => run_daemon(paths, listen.as_deref()),
        Commands::ServeStdio => {
            let eng = LocalEngine::open(paths)?;
            run_serve_stdio(&eng)
        }
        Commands::BridgeStdio => run_bridge_stdio(&paths),
        Commands::Rpc {
            method,
            params_b64,
            framed,
        } => {
            let _ = tern_bot::home::sync_builtin_global_skill();
            let params = match params_b64 {
                Some(b64) => {
                    let bytes = base64_decode(&b64)?;
                    serde_json::from_slice::<Value>(&bytes)
                        .map_err(|e| format!("decode params json: {e}"))?
                }
                None => Value::Object(Default::default()),
            };
            let resp = if method == "daemon.shutdown" {
                let shutting_down = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "daemon.shutdown", params).is_ok()
                } else {
                    false
                };
                tern_bot_proto::RpcResponse::ok("relay", json!({ "shutting_down": shutting_down }))
            } else {
                let eng = LocalEngine::open(paths)?;
                eng.handle_rpc(RpcRequest {
                    id: "relay".into(),
                    method,
                    params,
                })
            };
            let encoded = serde_json::to_string(&resp)
                .map_err(|e| format!("encode rpc response: {e}"))?;
            if framed {
                println!("{RPC_BEGIN_MARKER}{encoded}{RPC_END_MARKER}");
            } else {
                println!("{encoded}");
            }
            Ok(())
        }
        Commands::Status => {
            let status_res = call_daemon_rpc(&paths, "hub.status", json!({}));
            let daemon_up = match status_res {
                Ok(v) => Some(v),
                Err(e) if e.contains("unknown_method") => {
                    call_daemon_rpc(&paths, "hub.snapshot", json!({})).ok().map(|snap| {
                        let bots_count = snap
                            .get("bots")
                            .and_then(Value::as_array)
                            .map(|a| a.len())
                            .unwrap_or(0);
                        let hosts = snap
                            .get("hosts")
                            .and_then(Value::as_array)
                            .map(|a| a.len())
                            .unwrap_or(1);
                        json!({
                            "daemon_running": true,
                            "local_build_id": snap.get("local_build_id").cloned().unwrap_or(json!(tern_bot::version::BUILD_ID)),
                            "hosts": hosts,
                            "bots": bots_count,
                        })
                    })
                }
                Err(_) => None,
            };
            if let Some(st) = daemon_up {
                let bots_count = st.get("bots").and_then(Value::as_u64).unwrap_or(0) as usize;
                let hosts = st.get("hosts").and_then(Value::as_u64).unwrap_or(1) as usize;
                let daemon_build_id = st
                    .get("local_build_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .or_else(|| read_daemon_endpoint(&paths).map(|ep| ep.build_id));
                let cli_daemon_mismatch = daemon_build_id
                    .as_deref()
                    .is_some_and(|d| d != tern_bot::version::BUILD_ID);
                let out = json!({
                    "ok": true,
                    "daemon_running": true,
                    "build_id": tern_bot::version::BUILD_ID,
                    "cli_build_id": tern_bot::version::BUILD_ID,
                    "local_build_id": daemon_build_id.clone().unwrap_or_else(|| tern_bot::version::BUILD_ID.to_string()),
                    "cli_daemon_mismatch": cli_daemon_mismatch,
                    "hosts": hosts,
                    "bots": bots_count,
                });
                print_val(&out, cli.json, || {
                    if cli_daemon_mismatch {
                        format!(
                            "tern-bot daemon ({}): running (WARNING: cli={} != daemon={}) · {hosts} host(s) · {bots_count} bot(s)",
                            daemon_build_id.as_deref().unwrap_or("unknown"),
                            tern_bot::version::BUILD_ID,
                            daemon_build_id.as_deref().unwrap_or("unknown")
                        )
                    } else {
                        format!(
                            "tern-bot daemon ({}): running · {hosts} host(s) · {bots_count} bot(s)",
                            tern_bot::version::BUILD_ID
                        )
                    }
                });
            } else {
                let eng = LocalEngine::open(paths)?;
                let bots = eng.list_bots()?;
                let out = json!({
                    "ok": true,
                    "daemon_running": false,
                    "build_id": tern_bot::version::BUILD_ID,
                    "host": eng.local_host_name(),
                    "bots": bots.len(),
                });
                print_val(&out, cli.json, || {
                    format!(
                        "tern-bot local ({}) · {} · {} bot(s)",
                        tern_bot::version::BUILD_ID,
                        eng.local_host_name(),
                        bots.len()
                    )
                });
            }
            Ok(())
        }
        Commands::Create {
            name,
            host,
            slug,
            purpose,
            template,
            agent,
            model,
            effort,
            role,
            cwd,
            work_dirs,
        } => {
            let input = CreateBotInput {
                host: host.clone(),
                name,
                slug,
                purpose,
                template,
                agent,
                model,
                effort,
                role: role.as_deref().map(BotRole::from_str_lossy),
                default_cwd: cwd,
                working_dirs: work_dirs,
            };
            let res = call_host_or_local(
                &paths,
                &host,
                "bots.create",
                serde_json::to_value(input).unwrap_or_default(),
            )?;
            let out = json!({ "ok": true, "bot": res.get("bot").cloned().unwrap_or(res) });
            print_val(&out, cli.json, || {
                let b = &out["bot"];
                format!(
                    "Created bot {}/{} ({}, agent: {})",
                    b["host_name"].as_str().unwrap_or(&host),
                    b["slug"].as_str().unwrap_or(""),
                    b["role"].as_str().unwrap_or("worker_bot"),
                    b["agent"].as_str().unwrap_or("omp"),
                )
            });
            Ok(())
        }
        Commands::List { host } => {
            if let Some(h) = host {
                let res = call_host_or_local(&paths, &h, "bots.list", json!({}))?;
                let out = json!({ "ok": true, "bots": res.get("bots").cloned().unwrap_or(json!([])) });
                print_val(&out, cli.json, || format_bot_list(&out["bots"]));
                return Ok(());
            }
            if let Ok(snap) = call_daemon_rpc(&paths, "hub.snapshot", json!({})) {
                let out = json!({
                    "ok": true,
                    "hosts": snap["hosts"],
                    "bots": snap["bots"],
                });
                print_val(&out, cli.json, || format_bot_list(&out["bots"]));
            } else {
                let eng = LocalEngine::open(paths)?;
                let bots = eng.list_bots()?;
                let out = json!({ "ok": true, "bots": bots });
                print_val(&out, cli.json, || format_bot_list(&out["bots"]));
            }
            Ok(())
        }
        Commands::Show { bot } => {
            let br = BotRef::parse(&bot)?;
            let res =
                call_host_or_local(&paths, &br.host, "bots.show", json!({ "slug": br.slug }))?;
            let out = json!({ "ok": true, "bot": res["bot"] });
            print_val(&out, cli.json, || {
                serde_json::to_string_pretty(&out["bot"]).unwrap_or_default()
            });
            Ok(())
        }
        Commands::Set {
            bot,
            agent,
            model,
            effort,
            purpose,
            role,
            auto_coord_agent,
            auto_coord_model,
            auto_coord_effort,
            auto_worker_agent,
            auto_worker_model,
            auto_worker_effort,
            auto_swarm,
            // [omp-persistent:start]
            auto_omp_persistent,
            auto_omp_max_rounds,
            auto_omp_max_minutes,
            auto_omp_max_agents,
            auto_omp_verify,
            auto_omp_verify_timeout,
            // [omp-persistent:end]
            clear_auto_override,
            work_dirs,
            add_work_dirs,
            rm_work_dirs,
            clear_work_dirs,
            discover_work_dirs,
        } => {
            let br = BotRef::parse(&bot)?;
            let mut params = serde_json::Map::new();
            params.insert("slug".into(), json!(br.slug));
            if let Some(a) = agent {
                params.insert("agent".into(), json!(a));
            }
            if let Some(m) = model {
                params.insert("model".into(), json!(m));
            }
            if let Some(e) = effort {
                params.insert("effort".into(), json!(e));
            }
            if let Some(p) = purpose {
                params.insert("purpose".into(), json!(p));
            }
            if let Some(r) = role {
                params.insert("role".into(), json!(r));
            }
            if clear_work_dirs {
                params.insert("clear_working_dirs".into(), json!(true));
            } else if !work_dirs.is_empty() {
                params.insert("working_dirs".into(), json!(work_dirs));
            }
            if !add_work_dirs.is_empty() {
                params.insert("add_working_dirs".into(), json!(add_work_dirs));
            }
            if !rm_work_dirs.is_empty() {
                params.insert("remove_working_dirs".into(), json!(rm_work_dirs));
            }
            if discover_work_dirs {
                params.insert("discover_working_dirs".into(), json!(true));
            }
            let auto_exec = AutoExecArgs {
                coord_agent: auto_coord_agent,
                coord_model: auto_coord_model,
                coord_effort: auto_coord_effort,
                worker_agent: auto_worker_agent,
                worker_model: auto_worker_model,
                worker_effort: auto_worker_effort,
                swarm: auto_swarm,
                // [omp-persistent:start]
                omp_persistent: auto_omp_persistent,
                omp_max_rounds: auto_omp_max_rounds,
                omp_max_minutes: auto_omp_max_minutes,
                omp_max_agents: auto_omp_max_agents,
                omp_verify: auto_omp_verify,
                omp_verify_timeout: auto_omp_verify_timeout,
                // [omp-persistent:end]
            };
            if clear_auto_override {
                params.insert("automation_config".into(), Value::Null);
            } else if auto_exec.has_any() {
                let existing = call_host_or_local(
                    &paths,
                    &br.host,
                    "bots.show",
                    json!({ "slug": br.slug }),
                )?;
                let base = serde_json::from_value::<tern_bot_proto::AutomationExecConfig>(
                    existing["bot"]["automation_config"].clone(),
                )
                .unwrap_or_default();
                let merged = merge_auto_exec_config(base, &auto_exec);
                params.insert("automation_config".into(), json!(merged));
            }
            let res =
                call_host_or_local(&paths, &br.host, "bots.update", Value::Object(params))?;
            let out = json!({ "ok": true, "bot": res["bot"] });
            print_val(&out, cli.json, || format!("Updated bot {br}"));
            Ok(())
        }
        Commands::Pause { bot } => {
            let br = BotRef::parse(&bot)?;
            let res = call_host_or_local(
                &paths,
                &br.host,
                "bots.set_paused",
                json!({ "slug": br.slug, "paused": true }),
            )?;
            let warnings = res.get("warnings").cloned().unwrap_or_else(|| json!([]));
            for warning in warnings.as_array().into_iter().flatten().filter_map(Value::as_str) {
                eprintln!("warning: {warning}");
            }
            let out = json!({ "ok": true, "bot": res["bot"], "warnings": warnings });
            print_val(&out, cli.json, || format!("Paused {br}"));
            Ok(())
        }
        Commands::Resume { bot } => {
            let br = BotRef::parse(&bot)?;
            let res = call_host_or_local(
                &paths,
                &br.host,
                "bots.set_paused",
                json!({ "slug": br.slug, "paused": false }),
            )?;
            let warnings = res.get("warnings").cloned().unwrap_or_else(|| json!([]));
            for warning in warnings.as_array().into_iter().flatten().filter_map(Value::as_str) {
                eprintln!("warning: {warning}");
            }
            let out = json!({ "ok": true, "bot": res["bot"], "warnings": warnings });
            print_val(&out, cli.json, || format!("Resumed {br}"));
            Ok(())
        }
        Commands::Delete { bot, delete_folder } => {
            let br = BotRef::parse(&bot)?;
            let res = call_host_or_local(
                &paths,
                &br.host,
                "bots.delete",
                json!({ "slug": br.slug, "delete_folder": delete_folder }),
            )?;
            let out = json!({ "ok": true, "deleted": res["deleted"] });
            print_val(&out, cli.json, || format!("Deleted {br}"));
            Ok(())
        }
        Commands::Chat { sub } => match sub {
            ChatCommands::List { bot, all } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "bots.list_chats",
                    json!({ "slug": br.slug, "all": all }),
                )?;
                let out = json!({ "ok": true, "chats": res["chats"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["chats"]).unwrap_or_default()
                });
                Ok(())
            }
            ChatCommands::Open { bot, chat, new } => {
                let br = BotRef::parse(&bot)?;
                if read_daemon_endpoint(&paths).is_none() {
                    return Err("daemon_not_running: cannot open GUI chat tab without a running daemon + Tern window bridge".into());
                }
                let res = call_daemon_rpc(
                    &paths,
                    "hub.open_chat",
                    json!({
                        "host": br.host,
                        "slug": br.slug,
                        "chat_id": chat,
                        "new_chat": new,
                        "focus": true,
                    }),
                )?;
                let out = json!({
                    "ok": true,
                    "opened": res.get("opened").and_then(Value::as_bool).unwrap_or(true),
                    "chat": res["chat"],
                    "pane_id": res["pane_id"],
                    "delivered_mail_ids": res.get("delivered_mail_ids").cloned().unwrap_or_else(|| json!([])),
                });
                print_val(&out, cli.json, || {
                    format!(
                        "Opened chat for {br}: {} (pane {:?})",
                        out["chat"]["id"].as_str().unwrap_or(""),
                        out["pane_id"].as_u64()
                    )
                });
                Ok(())
            }
        },
        Commands::Memory { sub } => match sub {
            MemoryCommands::List { bot } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "memory.list",
                    json!({ "slug": br.slug }),
                )?;
                let out = json!({ "ok": true, "memory": res["memory"] });
                print_val(&out, cli.json, || {
                    res["memory"].as_str().unwrap_or("").to_string()
                });
                Ok(())
            }
            MemoryCommands::Add { bot, fact } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "memory.add",
                    json!({ "slug": br.slug, "fact": fact }),
                )?;
                let out = json!({ "ok": true, "added": res["added"] });
                print_val(&out, cli.json, || {
                    format!("Added: {}", res["added"].as_str().unwrap_or(""))
                });
                Ok(())
            }
            MemoryCommands::Forget { bot, fact } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "memory.forget",
                    json!({ "slug": br.slug, "fact": fact }),
                )?;
                let out = json!({ "ok": true, "removed": res["removed"] });
                print_val(&out, cli.json, || {
                    format!("Removed {} line(s)", res["removed"].as_u64().unwrap_or(0))
                });
                Ok(())
            }
            MemoryCommands::History { bot } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "memory.history",
                    json!({ "slug": br.slug }),
                )?;
                let out = json!({ "ok": true, "history": res["history"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["history"]).unwrap_or_default()
                });
                Ok(())
            }
            MemoryCommands::Undo { bot } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "memory.undo",
                    json!({ "slug": br.slug }),
                )?;
                let out = json!({ "ok": true, "restored": res["restored"] });
                print_val(&out, cli.json, || {
                    res["restored"]
                        .as_str()
                        .map(|s| format!("Restored: {s}"))
                        .unwrap_or_else(|| "Nothing to undo".into())
                });
                Ok(())
            }
        },
        Commands::Skill { sub } => match sub {
            SkillCommands::List { bot } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "skills.list",
                    json!({ "slug": br.slug }),
                )?;
                let out = json!({ "ok": true, "skills": res["skills"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["skills"]).unwrap_or_default()
                });
                Ok(())
            }
            SkillCommands::Sync { bot } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "skills.sync",
                    json!({ "slug": br.slug }),
                )?;
                let out = json!({ "ok": true, "warnings": res["warnings"] });
                print_val(&out, cli.json, || format!("Synced skills for {br}"));
                Ok(())
            }
        },
        Commands::Fleet { sub } => match sub {
            FleetCommands::Ls { host } => {
                let mut fleet = call_daemon_rpc(&paths, "hub.fleet", json!({}))?;
                if let Some(filter_host) = host
                    && let Some(sessions) = fleet.get("sessions").and_then(Value::as_array)
                {
                    let filtered: Vec<Value> = sessions
                        .iter()
                        .filter(|s| {
                            s.get("host_name")
                                .and_then(Value::as_str)
                                .map(|n| n.eq_ignore_ascii_case(&filter_host))
                                .unwrap_or(false)
                        })
                        .cloned()
                        .collect();
                    fleet["sessions"] = Value::Array(filtered);
                }
                let out = json!({ "ok": true, "fleet": fleet });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["fleet"]).unwrap_or_default()
                });
                Ok(())
            }
            FleetCommands::Read {
                pane_id,
                lines,
                transcript,
            } => {
                let res = call_daemon_rpc(
                    &paths,
                    "hub.fleet_read",
                    json!({ "pane_id": pane_id, "lines": lines, "transcript": transcript }),
                )?;
                let out = json!({ "ok": true, "pane_id": pane_id, "output": res["output"] });
                print_val(&out, cli.json, || {
                    out["output"].as_str().unwrap_or("").to_string()
                });
                Ok(())
            }
            FleetCommands::Send { pane_id, text, ask } => {
                call_daemon_rpc(
                    &paths,
                    "hub.fleet_send",
                    json!({ "pane_id": pane_id, "text": text, "use_agent_ask": ask }),
                )?;
                let out = json!({ "ok": true, "pane_id": pane_id });
                print_val(&out, cli.json, || format!("Sent text to pane {pane_id}"));
                Ok(())
            }
            FleetCommands::Focus {
                pane,
                session,
                host,
            } => {
                call_daemon_rpc(
                    &paths,
                    "hub.fleet_focus",
                    json!({ "pane_id": pane, "session_name": session, "host": host }),
                )?;
                let out = json!({ "ok": true });
                print_val(&out, cli.json, || "Focused target pane/session".into());
                Ok(())
            }
            FleetCommands::Interrupt { pane_id } => {
                call_daemon_rpc(
                    &paths,
                    "hub.fleet_interrupt",
                    json!({ "pane_id": pane_id }),
                )?;
                let out = json!({ "ok": true, "pane_id": pane_id });
                print_val(&out, cli.json, || format!("Interrupted pane {pane_id}"));
                Ok(())
            }
        },
        Commands::Item { sub } => match sub {
            ItemCommands::Add {
                bot,
                title,
                description,
                done_means,
                status,
                dispatch,
                wake_mode,
                from,
            } => {
                let br = BotRef::parse(&bot)?;
                let (origin_chat_id, pane_id) = env_chat_and_pane();
                let resolved_from = resolve_cli_from_addr(from, "owner");
                let res = if dispatch {
                    if read_daemon_endpoint(&paths).is_some() {
                        call_daemon_rpc(
                            &paths,
                            "hub.item_add",
                            json!({
                                "host": br.host,
                                "slug": br.slug,
                                "title": title,
                                "description": description,
                                "done_means": done_means,
                                "status": status,
                                "origin_chat_id": origin_chat_id,
                                "pane_id": pane_id,
                                "dispatch": true,
                                "wake_mode": wake_mode,
                                "from": resolved_from,
                            }),
                        )?
                    } else {
                        let added = call_host_or_local(
                            &paths,
                            &br.host,
                            "items.add",
                            json!({
                                "slug": br.slug,
                                "title": title,
                                "description": description,
                                "done_means": done_means,
                                "status": status,
                                "origin_chat_id": origin_chat_id,
                                "pane_id": pane_id,
                            }),
                        )?;
                        let item_id = added["item"]["id"].as_i64().unwrap_or(0);
                        let mut body_parts = vec![format!("# Work Item #{item_id}: {title}")];
                        if let Some(d) = description.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            body_parts.push(d.to_string());
                        }
                        if let Some(dm) = done_means.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                            body_parts.push(format!("Done means: {dm}"));
                        }
                        body_parts.push(format!("Inspect details with: `tern-bot item show {item_id}`"));
                        let sent = call_host_or_local(
                            &paths,
                            &br.host,
                            "mail.send",
                            json!({
                                "from": resolved_from,
                                "to": format!("bot:{}/{}", br.host, br.slug),
                                "item_id": item_id,
                                "thread_key": format!("item:{item_id}"),
                                "msg_type": "note",
                                "subject": title,
                                "body": body_parts.join("\n\n"),
                                "wake_state": "pending",
                                "wake_mode": wake_mode,
                            }),
                        )?;
                        json!({
                            "item": added["item"],
                            "mail": sent["mail"],
                            "delivery": { "status": "queued_no_daemon" },
                        })
                    }
                } else {
                    call_host_or_local(
                        &paths,
                        &br.host,
                        "items.add",
                        json!({
                            "slug": br.slug,
                            "title": title,
                            "description": description,
                            "done_means": done_means,
                            "status": status,
                            "origin_chat_id": origin_chat_id,
                            "pane_id": pane_id,
                        }),
                    )?
                };
                let mut out = json!({ "ok": true, "item": res["item"] });
                if let Some(m) = res.get("mail")
                    && !m.is_null()
                {
                    out["mail"] = m.clone();
                }
                if let Some(d) = res.get("delivery")
                    && !d.is_null()
                {
                    out["delivery"] = d.clone();
                }
                print_val(&out, cli.json, || {
                    let base = format!(
                        "Item #{}: {}",
                        out["item"]["id"].as_i64().unwrap_or(0),
                        out["item"]["title"].as_str().unwrap_or("")
                    );
                    if let Some(st) = out
                        .get("delivery")
                        .and_then(|d| d.get("status"))
                        .and_then(Value::as_str)
                    {
                        format!("{base} ({st})")
                    } else {
                        base
                    }
                });
                Ok(())
            }
            ItemCommands::List { bot, all } => {
                if let Some(b) = bot {
                    let br = BotRef::parse(&b)?;
                    let res = call_host_or_local(
                        &paths,
                        &br.host,
                        "items.list",
                        json!({ "slug": br.slug, "all": all }),
                    )?;
                    let out = json!({ "ok": true, "items": res["items"] });
                    print_val(&out, cli.json, || format_item_list(&out["items"]));
                } else if !all && let Ok(snap) = call_daemon_rpc(&paths, "hub.snapshot", json!({})) {
                    let out = json!({ "ok": true, "items": snap["items"] });
                    print_val(&out, cli.json, || format_item_list(&out["items"]));
                } else {
                    let res =
                        call_host_or_local(&paths, "local", "items.list", json!({ "all": all }))?;
                    let out = json!({ "ok": true, "items": res["items"] });
                    print_val(&out, cli.json, || format_item_list(&out["items"]));
                }
                Ok(())
            }
            ItemCommands::Show { id, host } => {
                let res = call_host_or_local(&paths, &host, "items.show", json!({ "id": id }))?;
                let out = json!({
                    "ok": true,
                    "item": res["item"],
                    "comments": res["comments"],
                });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out).unwrap_or_default()
                });
                Ok(())
            }
            ItemCommands::Set {
                id,
                host,
                expected_version,
                title,
                description,
                done_means,
                status,
                note,
                comment,
                force,
                reason,
            } => {
                let (origin_chat_id, pane_id) = env_chat_and_pane();
                let res = call_host_or_local(
                    &paths,
                    &host,
                    "items.set",
                    json!({
                        "id": id,
                        "expected_version": expected_version,
                        "title": title,
                        "description": description,
                        "done_means": done_means,
                        "status": status,
                        "note": note,
                        "comment": comment,
                        "force": force,
                        "reason": reason,
                        "origin_chat_id": origin_chat_id,
                        "pane_id": pane_id,
                    }),
                )?;
                let out = json!({ "ok": true, "item": res["item"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Item #{} -> {} (v{})",
                        id,
                        out["item"]["status"].as_str().unwrap_or(""),
                        out["item"]["version"].as_i64().unwrap_or(1)
                    )
                });
                Ok(())
            }
            ItemCommands::Done {
                id,
                host,
                force,
                reason,
            } => {
                let res = call_host_or_local(
                    &paths,
                    &host,
                    "items.set",
                    json!({ "id": id, "status": "done", "force": force, "reason": reason }),
                )?;
                let out = json!({ "ok": true, "item": res["item"] });
                print_val(&out, cli.json, || format!("Closed item #{id} (done)"));
                Ok(())
            }
            ItemCommands::Cancel {
                id,
                host,
                reason,
                force,
            } => {
                let res = call_host_or_local(
                    &paths,
                    &host,
                    "items.set",
                    json!({ "id": id, "status": "canceled", "reason": reason, "force": force }),
                )?;
                let out = json!({ "ok": true, "item": res["item"] });
                print_val(&out, cli.json, || format!("Canceled item #{id}"));
                Ok(())
            }
            ItemCommands::Comment { id, host, text } => {
                let res = call_host_or_local(&paths, &host, "items.comment", json!({ "id": id, "text": text }))?;
                let out = json!({ "ok": true, "item": res["item"] });
                print_val(&out, cli.json, || format!("Commented on item #{id}"));
                Ok(())
            }
            ItemCommands::Reassign {
                id,
                host,
                to,
                note,
                expected_version,
            } => {
                let res = call_host_or_local(
                    &paths,
                    &host,
                    "items.reassign",
                    json!({ "id": id, "to": to, "note": note, "expected_version": expected_version }),
                )?;
                let out = json!({ "ok": true, "item": res["item"], "unchanged": res["unchanged"] });
                print_val(&out, cli.json, || {
                    if out["unchanged"].as_bool().unwrap_or(false) {
                        format!("Item #{id} is already assigned to {to}")
                    } else {
                        format!("Reassigned item #{id} to {to}")
                    }
                });
                Ok(())
            }
        },
        Commands::Run { sub } => match sub {
            RunCommands::Create {
                bot,
                objective,
                cwd,
            } => {
                let br = BotRef::parse(&bot)?;
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "runs.create",
                    json!({ "slug": br.slug, "objective": objective, "cwd": cwd }),
                )?;
                let out = json!({ "ok": true, "run": res["run"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Created run {}: {}",
                        out["run"]["id"].as_str().unwrap_or(""),
                        out["run"]["objective"].as_str().unwrap_or("")
                    )
                });
                Ok(())
            }
            RunCommands::List { bot, status } => {
                let (host, slug) = if let Some(b) = bot {
                    let br = BotRef::parse(&b)?;
                    (br.host, Some(br.slug))
                } else {
                    ("local".into(), None)
                };
                let res = call_host_or_local(
                    &paths,
                    &host,
                    "runs.list",
                    json!({ "slug": slug, "status": status }),
                )?;
                let out = json!({ "ok": true, "runs": res["runs"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["runs"]).unwrap_or_default()
                });
                Ok(())
            }
            RunCommands::Show { id, host } => {
                let res = call_host_or_local(&paths, &host, "runs.show", json!({ "id": id }))?;
                let out = json!({ "ok": true, "run": res["run"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["run"]).unwrap_or_default()
                });
                Ok(())
            }
            RunCommands::Complete {
                id,
                status,
                force,
                host,
            } => {
                let res = call_host_or_local(
                    &paths,
                    &host,
                    "runs.complete",
                    json!({ "id": id, "status": status, "force": force }),
                )?;
                let out = json!({ "ok": true, "run": res["run"] });
                print_val(&out, cli.json, || {
                    format!("Run {id} -> {}", out["run"]["status"].as_str().unwrap_or(""))
                });
                Ok(())
            }
        },
        Commands::Task { sub } => match sub {
            TaskCommands::Create {
                run,
                title,
                spec,
                deps,
                host,
                repo,
                agent,
                worktree,
                auto_dispatch,
                item,
            } => {
                let run_id = run
                    .or_else(|| std::env::var("TERN_BOT_RUN_ID").ok())
                    .ok_or_else(|| "invalid_params: missing --run <run_id>".to_string())?;
                let dep_vec: Vec<String> = deps
                    .map(|d| {
                        d.split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let creator_dispatch_id = std::env::var("TERN_BOT_DISPATCH_ID").ok();
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "tasks.create",
                    json!({
                        "run_id": run_id,
                        "title": title.unwrap_or_default(),
                        "spec": spec,
                        "deps": dep_vec,
                        "target_host": host,
                        "repo_path": repo,
                        "agent": agent,
                        "worktree_mode": worktree,
                        "auto_dispatch": auto_dispatch,
                        "item_id": item,
                        "creator_dispatch_id": creator_dispatch_id,
                    }),
                )?;
                let out = json!({ "ok": true, "task": res["task"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Task {} [{}]: {}",
                        out["task"]["id"].as_str().unwrap_or(""),
                        out["task"]["status"].as_str().unwrap_or(""),
                        out["task"]["title"].as_str().unwrap_or("")
                    )
                });
                Ok(())
            }
            TaskCommands::List { run, ready } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "tasks.list",
                    json!({ "run_id": run, "ready_only": ready }),
                )?;
                let out = json!({ "ok": true, "tasks": res["tasks"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["tasks"]).unwrap_or_default()
                });
                Ok(())
            }
        },
        Commands::Worker { sub } => match sub {
            WorkerCommands::Start {
                run,
                task,
                spec,
                title,
                host,
                agent,
                model,
                effort,
                repo,
                worktree,
                mode,
                reuse_dispatch,
                terminal,
                creator_dispatch,
                no_wait_ui,
                focus,
                // [omp-persistent:start]
                persistent,
                max_rounds,
                max_minutes,
                max_agents,
                verify,
                verify_timeout,
                // [omp-persistent:end]
            } => {
                let run_id = run
                    .or_else(|| std::env::var("TERN_BOT_RUN_ID").ok())
                    .ok_or_else(|| "invalid_params: missing --run <run_id>".to_string())?;
                let c_disp = creator_dispatch.or_else(|| std::env::var("TERN_BOT_DISPATCH_ID").ok());
                // [omp-persistent:start]
                let omp_persistent_cfg = tern_bot::omp_persistent::parse_persistent_params(&json!({
                    "persistent": if persistent { json!(true) } else { Value::Null },
                    "max_rounds": max_rounds,
                    "max_minutes": max_minutes,
                    "max_agents": max_agents,
                    "verify_cmd": verify,
                    "verify_timeout_s": verify_timeout,
                }));
                // [omp-persistent:end]
                let params = json!({
                    "run_id": run_id,
                    "task_id": task,
                    "spec": spec,
                    "title": title,
                    "host": host,
                    "agent": agent,
                    "model": model,
                    "effort": effort,
                    "repo_path": repo,
                    "worktree": worktree,
                    "mode": mode,
                    "reuse_dispatch": reuse_dispatch,
                    "terminal": terminal,
                    "creator_dispatch_id": c_disp,
                    "no_wait_ui": no_wait_ui,
                    "focus": focus,
                    // [omp-persistent]
                    "omp_persistent": omp_persistent_cfg,
                });
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hub.worker_start", params)?
                } else {
                    let eng = LocalEngine::open(paths.clone())?;
                    let prep = eng.prepare_worker_start_local(&params)?;
                    json!({ "dispatch": prep.dispatch })
                };
                let out = json!({ "ok": true, "dispatch": res["dispatch"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Started worker {} on {} [{}]",
                        out["dispatch"]["id"].as_str().unwrap_or(""),
                        out["dispatch"]["target_host"].as_str().unwrap_or(""),
                        out["dispatch"]["status"].as_str().unwrap_or(""),
                    )
                });
                Ok(())
            }
            WorkerCommands::List { run, active } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "workers.list",
                    json!({ "run_id": run, "active_only": active }),
                )?;
                let out = json!({ "ok": true, "workers": res["workers"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["workers"]).unwrap_or_default()
                });
                Ok(())
            }
            WorkerCommands::Read {
                dispatch_id,
                lines,
                transcript,
            } => {
                let res = call_daemon_rpc(
                    &paths,
                    "hub.worker_read",
                    json!({ "dispatch_id": dispatch_id, "lines": lines, "transcript": transcript }),
                )?;
                let out = json!({ "ok": true, "dispatch": res["dispatch"], "output": res["output"] });
                print_val(&out, cli.json, || {
                    out["output"].as_str().unwrap_or("(no pane output)").to_string()
                });
                Ok(())
            }
            WorkerCommands::Send {
                dispatch_id,
                body,
                nudge,
                msg_type,
                for_mail,
            } => {
                let params = json!({
                    "from": "coordinator",
                    "to": format!("dispatch:{dispatch_id}"),
                    "msg_type": msg_type,
                    "body": body,
                    "nudge": nudge,
                    "reply_to_id": for_mail,
                });
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hub.mail_send", params)?
                } else {
                    call_host_or_local(&paths, "local", "mail.send", params)?
                };
                let out = json!({ "ok": true, "mail": res["mail"] });
                print_val(&out, cli.json, || format!("Sent message to dispatch:{dispatch_id}"));
                Ok(())
            }
            WorkerCommands::Stop { dispatch_id } => {
                let res = call_daemon_rpc(
                    &paths,
                    "hub.worker_stop",
                    json!({ "dispatch_id": dispatch_id }),
                )?;
                let out = json!({ "ok": true, "dispatch": res["dispatch"] });
                print_val(&out, cli.json, || format!("Interrupted worker {dispatch_id}"));
                Ok(())
            }
            WorkerCommands::Release {
                dispatch_id,
                force,
                delete_branch,
            } => {
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(
                        &paths,
                        "hub.worker_release",
                        json!({
                            "dispatch_id": dispatch_id,
                            "status": "released",
                            "force": force,
                            "delete_branch": delete_branch,
                        }),
                    )?
                } else {
                    call_host_or_local(
                        &paths,
                        "local",
                        "workers.mark_released",
                        json!({ "dispatch_id": dispatch_id, "status": "released" }),
                    )?
                };
                let out = json!({
                    "ok": true,
                    "released": res.get("released").and_then(Value::as_bool).unwrap_or(true),
                    "worktree_preserved_dirty": res.get("worktree_preserved_dirty").and_then(Value::as_bool).unwrap_or(false),
                    "dispatch": res["dispatch"],
                });
                print_val(&out, cli.json, || {
                    if out["worktree_preserved_dirty"] == json!(true) {
                        format!("Worker {dispatch_id}: worktree dirty preserved (use --force)")
                    } else {
                        format!("Released worker {dispatch_id}")
                    }
                });
                Ok(())
            }
            WorkerCommands::Retain { dispatch_id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "workers.mark_released",
                    json!({ "dispatch_id": dispatch_id, "status": "retained" }),
                )?;
                let out = json!({ "ok": true, "dispatch": res["dispatch"] });
                print_val(&out, cli.json, || format!("Retained pane for {dispatch_id}"));
                Ok(())
            }
            WorkerCommands::Abandon { dispatch_id } => {
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(
                        &paths,
                        "hub.worker_release",
                        json!({
                            "dispatch_id": dispatch_id,
                            "status": "abandoned",
                            "force": true,
                            "delete_branch": false,
                        }),
                    )?
                } else {
                    call_host_or_local(
                        &paths,
                        "local",
                        "workers.mark_released",
                        json!({ "dispatch_id": dispatch_id, "status": "abandoned" }),
                    )?
                };
                let out = json!({ "ok": true, "dispatch": res["dispatch"] });
                print_val(&out, cli.json, || format!("Abandoned worker {dispatch_id}"));
                Ok(())
            }
        },
        Commands::Mail { sub } => match sub {
            MailCommands::Send {
                to,
                from,
                msg_type,
                subject,
                body,
                body_file,
                thread,
                item,
                to_chat,
                no_wake,
                urgent,
                interrupt,
                urgency,
                nudge: _,
                wake_mode,
            } => {
                let body_text = resolve_text_input(body, body_file, "--body", "--body-file")?;
                let resolved_from = resolve_cli_from_addr(from, "owner");
                let (from_chat_id, from_pane_id) = resolve_cli_from_chat_and_pane(&resolved_from);
                let eff_nudge = !no_wake && urgency.as_deref().is_none_or(|u| !u.trim().eq_ignore_ascii_case("passive"));
                let eff_wake_mode = if !eff_nudge {
                    "passive".to_string()
                } else {
                    wake_mode
                };
                let params = json!({
                    "from": resolved_from,
                    "from_chat_id": from_chat_id,
                    "from_pane_id": from_pane_id,
                    "to": to,
                    "to_chat_id": to_chat,
                    "msg_type": msg_type,
                    "subject": subject,
                    "body": body_text,
                    "thread_key": thread,
                    "item_id": item,
                    "no_wake": no_wake,
                    "urgent": urgent,
                    "interrupt": interrupt,
                    "urgency": urgency,
                    "nudge": eff_nudge,
                    "wake_mode": eff_wake_mode,
                });
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hub.mail_send", params)?
                } else {
                    call_host_or_local(&paths, "local", "mail.send", params)?
                };
                let mut out = json!({ "ok": true, "mail": res["mail"] });
                if let Some(dlv) = res.get("delivery")
                    && !dlv.is_null()
                {
                    out["delivery"] = dlv.clone();
                }
                print_val(&out, cli.json, || {
                    let urg = out["mail"]["urgency"].as_str().unwrap_or("normal");
                    let urg_tag = if urg != "normal" && !urg.is_empty() {
                        format!(" [{urg}]")
                    } else {
                        String::new()
                    };
                    let st = out
                        .get("delivery")
                        .and_then(|d| d.get("status"))
                        .and_then(Value::as_str);
                    if let Some(s) = st {
                        format!(
                            "Mail {}{urg_tag} -> {to} ({s})",
                            out["mail"]["id"].as_str().unwrap_or("")
                        )
                    } else {
                        format!(
                            "Mail {}{urg_tag} -> {to}",
                            out["mail"]["id"].as_str().unwrap_or("")
                        )
                    }
                });
                Ok(())
            }
            MailCommands::Read { id, host } => {
                let h = host.as_deref().unwrap_or("local");
                let res = call_host_or_local(&paths, h, "mail.get", json!({ "id": id }))?;
                if res["mail"].is_null() {
                    return Err(format!("message_not_found: '{id}'"));
                }
                let out = json!({ "ok": true, "mail": res["mail"] });
                print_val(&out, cli.json, || {
                    out["mail"]["body"].as_str().unwrap_or("").to_string()
                });
                Ok(())
            }
            MailCommands::Ask {
                dispatch_id,
                from,
                to,
                question,
                options,
                timeout_ms,
                resume,
                thread,
                no_wake,
                urgent,
                interrupt,
                urgency,
                nudge: _,
                wake_mode,
            } => {
                let did = resolve_dispatch_id_from_env(&paths, dispatch_id);
                let from_addr = from
                    .or_else(|| did.as_ref().map(|d| format!("dispatch:{d}")))
                    .unwrap_or_else(|| resolve_cli_from_addr(None, "worker"));
                let (from_chat_id, from_pane_id) = resolve_cli_from_chat_and_pane(&from_addr);
                let to_addr = to.unwrap_or_else(|| default_mail_ask_target(&paths, did.as_deref()));
                let msg_id = if let Some(rid) = resume {
                    rid
                } else {
                    let opt_vec: Vec<String> = options
                        .map(|o| {
                            o.split(',')
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    let eff_nudge = !no_wake && urgency.as_deref().is_none_or(|u| !u.trim().eq_ignore_ascii_case("passive"));
                    let eff_wake_mode = if !eff_nudge {
                        "passive".to_string()
                    } else {
                        wake_mode
                    };
                    let send_params = json!({
                        "from": from_addr,
                        "from_chat_id": from_chat_id,
                        "from_pane_id": from_pane_id,
                        "to": to_addr,
                        "dispatch_id": did,
                        "msg_type": "question",
                        "subject": "Question",
                        "body": question,
                        "options": opt_vec,
                        "thread_key": thread,
                        "no_wake": no_wake,
                        "urgent": urgent,
                        "interrupt": interrupt,
                        "urgency": urgency,
                        "nudge": eff_nudge,
                        "wake_mode": eff_wake_mode,
                    });
                    let sent = if read_daemon_endpoint(&paths).is_some() {
                        call_daemon_rpc(&paths, "hub.mail_send", send_params)?
                    } else {
                        call_host_or_local(&paths, "local", "mail.send", send_params)?
                    };
                    sent["mail"]["id"]
                        .as_str()
                        .ok_or_else(|| "missing question message id".to_string())?
                        .to_string()
                };

                if read_daemon_endpoint(&paths).is_some() {
                    let wait_timeout =
                        std::time::Duration::from_millis(timeout_ms.saturating_add(2_000));
                    match tern_bot::daemon::call_daemon_rpc_with_timeout(
                        &paths,
                        "hub.mail_ask_wait",
                        json!({ "id": msg_id, "timeout_ms": timeout_ms }),
                        wait_timeout,
                    ) {
                        Ok(found) => {
                            if !found["reply"].is_null() {
                                let reply_body =
                                    found["reply"]["body"].as_str().unwrap_or("").to_string();
                                let out = json!({
                                    "ok": true,
                                    "message_id": msg_id,
                                    "reply": reply_body,
                                });
                                print_val(&out, cli.json, || reply_body.clone());
                                return Ok(());
                            }
                            return Err(format!(
                                "ask_timeout: timed out waiting for reply to '{msg_id}'"
                            ));
                        }
                        Err(e) if !e.contains("unknown_method") => return Err(e),
                        Err(_) => {}
                    }
                }

                let deadline =
                    std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                loop {
                    let found = call_host_or_local(
                        &paths,
                        "local",
                        "mail.find_reply",
                        json!({ "id": msg_id }),
                    )?;
                    if !found["reply"].is_null() {
                        let reply_body = found["reply"]["body"].as_str().unwrap_or("").to_string();
                        let out = json!({
                            "ok": true,
                            "message_id": msg_id,
                            "reply": reply_body,
                        });
                        print_val(&out, cli.json, || reply_body.clone());
                        return Ok(());
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(format!(
                            "ask_timeout: timed out waiting for reply to '{msg_id}'"
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
            }
            MailCommands::Check {
                to,
                types,
                ack,
                wait,
                timeout_ms,
            } => {
                let type_vec: Vec<String> = types
                    .map(|t| {
                        t.split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                let target_host = to
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/'))
                    .map(|(h, _)| h)
                    .unwrap_or("local");
                if !wait && read_daemon_endpoint(&paths).is_some() {
                    match call_daemon_rpc(
                        &paths,
                        "hub.mail_check",
                        json!({ "to": to, "types": type_vec, "ack": ack }),
                    ) {
                        Ok(res) => {
                            let out = json!({ "ok": true, "messages": res["messages"] });
                            print_val(&out, cli.json, || {
                                serde_json::to_string_pretty(&out["messages"]).unwrap_or_default()
                            });
                            return Ok(());
                        }
                        Err(e) if !e.contains("unknown_method") => return Err(e),
                        Err(_) => {}
                    }
                }
                if wait && read_daemon_endpoint(&paths).is_some() {
                    let wait_timeout =
                        std::time::Duration::from_millis(timeout_ms.saturating_add(2_000));
                    match tern_bot::daemon::call_daemon_rpc_with_timeout(
                        &paths,
                        "hub.mail_wait",
                        json!({
                            "to": to,
                            "types": type_vec,
                            "ack": ack,
                            "timeout_ms": timeout_ms,
                        }),
                        wait_timeout,
                    ) {
                        Ok(res) => {
                            let out = json!({ "ok": true, "messages": res["messages"] });
                            print_val(&out, cli.json, || {
                                serde_json::to_string_pretty(&out["messages"]).unwrap_or_default()
                            });
                            return Ok(());
                        }
                        Err(e) if !e.contains("unknown_method") => return Err(e),
                        Err(_) => {}
                    }
                }
                let deadline =
                    std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                loop {
                    let res = call_host_or_local(
                        &paths,
                        target_host,
                        "mail.check",
                        json!({ "to": to, "types": type_vec, "ack": ack }),
                    )?;
                    let empty = res["messages"]
                        .as_array()
                        .map(|a| a.is_empty())
                        .unwrap_or(true);
                    if !wait || !empty || std::time::Instant::now() >= deadline {
                        let out = json!({ "ok": true, "messages": res["messages"] });
                        print_val(&out, cli.json, || {
                            serde_json::to_string_pretty(&out["messages"]).unwrap_or_default()
                        });
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
            }
            MailCommands::Reply {
                id,
                body,
                body_file,
                from,
                no_wake,
                urgent,
                interrupt,
                urgency,
                nudge: _,
                wake_mode,
            } => {
                let body_text = resolve_text_input(body, body_file, "--body", "--body-file")?;
                let from_was_default = from.is_none();
                let resolved_from = resolve_cli_from_addr(from, "coordinator");
                let (from_chat_id, from_pane_id) = if resolved_from.starts_with("bot:") {
                    resolve_cli_from_chat_and_pane(&resolved_from)
                } else if from_was_default {
                    (None, env_chat_and_pane().1)
                } else {
                    (None, None)
                };
                let eff_nudge = !no_wake && urgency.as_deref().is_none_or(|u| !u.trim().eq_ignore_ascii_case("passive"));
                let eff_wake_mode = if !eff_nudge {
                    "passive".to_string()
                } else {
                    wake_mode
                };
                let params = json!({
                    "id": id,
                    "body": body_text,
                    "from": resolved_from,
                    "from_chat_id": from_chat_id,
                    "from_pane_id": from_pane_id,
                    "from_was_default": from_was_default,
                    "no_wake": no_wake,
                    "urgent": urgent,
                    "interrupt": interrupt,
                    "urgency": urgency,
                    "nudge": eff_nudge,
                    "wake_mode": eff_wake_mode,
                });
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hub.mail_reply", params)?
                } else {
                    call_host_or_local(&paths, "local", "mail.reply", params)?
                };
                let mut out = json!({ "ok": true, "mail": res["mail"] });
                if let Some(dlv) = res.get("delivery")
                    && !dlv.is_null()
                {
                    out["delivery"] = dlv.clone();
                }
                print_val(&out, cli.json, || {
                    let urg = out["mail"]["urgency"].as_str().unwrap_or("normal");
                    let urg_tag = if urg != "normal" && !urg.is_empty() {
                        format!(" [{urg}]")
                    } else {
                        String::new()
                    };
                    let st = out
                        .get("delivery")
                        .and_then(|d| d.get("status"))
                        .and_then(Value::as_str);
                    if let Some(s) = st {
                        format!("Replied{urg_tag} to {id} ({s})")
                    } else {
                        format!("Replied{urg_tag} to {id}")
                    }
                });
                Ok(())
            }
            MailCommands::Done {
                dispatch_id,
                outcome,
                subject,
                body,
                files,
            } => {
                let did = resolve_dispatch_id_from_env(&paths, dispatch_id)
                    .ok_or_else(|| "invalid_params: missing --dispatch-id".to_string())?;
                let files_vec: Option<Vec<String>> = files.map(|f| {
                    f.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                });
                let params = json!({
                    "dispatch_id": did,
                    "outcome": outcome,
                    "subject": subject,
                    "body": body,
                    "files": files_vec,
                });
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hub.worker_settle", params)?
                } else {
                    call_host_or_local(&paths, "local", "workers.settle", params)?
                };
                let out = json!({
                    "ok": true,
                    "dispatch": res["dispatch"],
                    "task": res["task"],
                    "newly_ready_tasks": res["newly_ready_tasks"],
                    "mail": res["mail"],
                });
                print_val(&out, cli.json, || format!("Settled dispatch {did} ({outcome})"));
                Ok(())
            }
        },
        Commands::Auto { sub } => match sub {
            AutoCommands::Add {
                bot,
                name,
                description,
                cron,
                every,
                in_dur,
                event,
                look_around,
                memory_upkeep,
                prompt,
                chat,
                expires_in,
                item,
                exec,
            } => {
                let br = BotRef::parse(&bot)?;
                let (trigger_kind, trigger_spec) = if memory_upkeep {
                    ("memory_upkeep", json!({ "expr": cron.unwrap_or_else(|| "15 3 * * *".into()) }))
                } else if look_around {
                    ("look_around", json!({ "every": every.unwrap_or_else(|| "15m".into()) }))
                } else if let Some(expr) = cron {
                    ("cron", json!({ "expr": expr }))
                } else if let Some(ev_dur) = every {
                    ("interval", json!({ "every": ev_dur }))
                } else if let Some(ind) = in_dur {
                    ("once", json!({ "in": ind }))
                } else if let Some(ev) = event {
                    ("tern_event", json!({ "event": ev }))
                } else {
                    return Err("invalid_params: specify --cron, --every, --in, --event, --look-around, or --memory-upkeep".into());
                };
                let mut payload = json!({
                    "slug": br.slug,
                    "name": name,
                    "description": description.unwrap_or_default(),
                    "trigger_kind": trigger_kind,
                    "trigger_spec": trigger_spec,
                    "prompt": prompt,
                    "target_chat_mode": chat,
                    "expires_in": expires_in,
                    "linked_item_id": item,
                });
                if exec.has_any() {
                    payload["exec_config"] = json!(merge_auto_exec_config(Default::default(), &exec));
                }
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "auto.create",
                    payload,
                )?;
                let out = json!({ "ok": true, "automation": res["automation"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Created automation {} [{}]",
                        out["automation"]["id"].as_str().unwrap_or(""),
                        trigger_kind
                    )
                });
                Ok(())
            }
            AutoCommands::Edit {
                id,
                bot,
                name,
                description,
                cron,
                every,
                in_dur,
                event,
                look_around,
                memory_upkeep,
                prompt,
                chat,
                expires_in,
                clear_expires,
                item,
                exec,
                clear_exec_override,
            } => {
                let host = if let Some(b) = bot {
                    BotRef::parse(&b)?.host
                } else {
                    "local".into()
                };
                let mut params = json!({ "id": id });
                if let Some(n) = name {
                    params["name"] = json!(n);
                }
                if let Some(d) = description {
                    params["description"] = json!(d);
                }
                let trigger_pair: Option<(&str, Value)> = if memory_upkeep {
                    Some((
                        "memory_upkeep",
                        json!({ "expr": cron.unwrap_or_else(|| "15 3 * * *".into()) }),
                    ))
                } else if look_around {
                    Some((
                        "look_around",
                        json!({ "every": every.unwrap_or_else(|| "15m".into()) }),
                    ))
                } else if let Some(expr) = cron {
                    Some(("cron", json!({ "expr": expr })))
                } else if let Some(ev_dur) = every {
                    Some(("interval", json!({ "every": ev_dur })))
                } else if let Some(ind) = in_dur {
                    Some(("once", json!({ "in": ind })))
                } else if let Some(ev) = event {
                    Some(("tern_event", json!({ "event": ev })))
                } else {
                    None
                };
                if let Some((tk, ts)) = trigger_pair {
                    params["trigger_kind"] = json!(tk);
                    params["trigger_spec"] = ts;
                }
                if let Some(p) = prompt {
                    params["prompt"] = json!(p);
                }
                if let Some(c) = chat {
                    params["target_chat_mode"] = json!(c);
                }
                if clear_expires {
                    params["clear_expires"] = json!(true);
                } else if let Some(exp) = expires_in {
                    params["expires_in"] = json!(exp);
                }
                if let Some(it) = item {
                    params["linked_item_id"] = json!(it);
                }
                if clear_exec_override {
                    params["exec_config"] = Value::Null;
                } else if exec.has_any() {
                    let cur = call_host_or_local(&paths, &host, "auto.list", json!({}))?;
                    let base = cur["automations"]
                        .as_array()
                        .and_then(|arr| arr.iter().find(|a| a["id"].as_str() == Some(id.as_str())))
                        .and_then(|a| serde_json::from_value::<tern_bot_proto::AutomationExecConfig>(a["exec_config"].clone()).ok())
                        .unwrap_or_default();
                    params["exec_config"] = json!(merge_auto_exec_config(base, &exec));
                }
                let res = call_host_or_local(&paths, &host, "auto.update", params)?;
                let out = json!({ "ok": true, "automation": res["automation"] });
                print_val(&out, cli.json, || format!("Updated automation {id}"));
                Ok(())
            }
            AutoCommands::Defaults { sub } => match sub {
                AutoDefaultsCommands::Show => {
                    let res = call_host_or_local(&paths, "local", "auto.defaults_get", json!({}))?;
                    let out = json!({ "ok": true, "defaults": res["defaults"] });
                    print_val(&out, cli.json, || {
                        serde_json::to_string_pretty(&out["defaults"]).unwrap_or_default()
                    });
                    Ok(())
                }
                AutoDefaultsCommands::Set { exec, reset } => {
                    let next_cfg = if reset {
                        tern_bot_proto::AutomationExecConfig::default()
                    } else {
                        let cur = call_host_or_local(&paths, "local", "auto.defaults_get", json!({}))?;
                        let base = serde_json::from_value::<tern_bot_proto::AutomationExecConfig>(
                            cur["defaults"].clone(),
                        )
                        .unwrap_or_default();
                        merge_auto_exec_config(base, &exec)
                    };
                    let res = call_host_or_local(
                        &paths,
                        "local",
                        "auto.defaults_set",
                        json!({ "config": next_cfg }),
                    )?;
                    let out = json!({ "ok": true, "defaults": res["defaults"] });
                    print_val(&out, cli.json, || {
                        serde_json::to_string_pretty(&out["defaults"]).unwrap_or_default()
                    });
                    Ok(())
                }
            },
            AutoCommands::Report { run, status, summary } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "auto.report",
                    json!({ "run_id": run, "status": status, "summary": summary }),
                )?;
                let out = json!({ "ok": true, "run": res["run"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Reported automation run {} as {}",
                        out["run"]["id"].as_str().unwrap_or(""),
                        out["run"]["status"].as_str().unwrap_or("")
                    )
                });
                Ok(())
            }
            AutoCommands::List { bot } => {
                let (host, slug) = if let Some(b) = bot {
                    let br = BotRef::parse(&b)?;
                    (br.host, Some(br.slug))
                } else {
                    ("local".into(), None)
                };
                let res = call_host_or_local(&paths, &host, "auto.list", json!({ "slug": slug }))?;
                let out = json!({ "ok": true, "automations": res["automations"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["automations"]).unwrap_or_default()
                });
                Ok(())
            }
            AutoCommands::Enable { id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "auto.toggle",
                    json!({ "id": id, "enabled": true }),
                )?;
                let out = json!({ "ok": true, "automation": res["automation"] });
                print_val(&out, cli.json, || format!("Enabled automation {id}"));
                Ok(())
            }
            AutoCommands::Disable { id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "auto.toggle",
                    json!({ "id": id, "enabled": false }),
                )?;
                let out = json!({ "ok": true, "automation": res["automation"] });
                print_val(&out, cli.json, || format!("Disabled automation {id}"));
                Ok(())
            }
            AutoCommands::Delete { id } => {
                let res = call_host_or_local(&paths, "local", "auto.delete", json!({ "id": id }))?;
                let out = json!({ "ok": true, "deleted": res["deleted"] });
                print_val(&out, cli.json, || format!("Deleted automation {id}"));
                Ok(())
            }
            AutoCommands::RunNow { id, bot } => {
                let host = if let Some(b) = bot {
                    BotRef::parse(&b)?.host
                } else {
                    "local".into()
                };
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(
                        &paths,
                        "hub.auto_run_now",
                        json!({ "id": id, "host": host }),
                    )?
                } else if !host.eq_ignore_ascii_case("local") {
                    call_host_or_local(&paths, &host, "auto.run_now", json!({ "id": id }))?
                } else {
                    let eng = std::sync::Arc::new(LocalEngine::open(paths.clone())?);
                    let hub = std::sync::Arc::new(tern_bot::hub::Hub::new(eng));
                    let auto = hub
                        .engine
                        .db
                        .get_automation(&id)?
                        .ok_or_else(|| format!("automation_not_found: '{id}'"))?;
                    let sum = tern_bot::scheduler::execute_automation_now(
                        &hub,
                        &hub.scheduler_state,
                        &auto,
                    )?;
                    json!({ "ok": true, "summary": sum })
                };
                let out = json!({ "ok": true, "summary": res["summary"] });
                print_val(&out, cli.json, || {
                    format!("Ran automation {id}: {}", out["summary"].as_str().unwrap_or(""))
                });
                Ok(())
            }
            AutoCommands::History { id, limit } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "auto.history",
                    json!({ "id": id, "limit": limit }),
                )?;
                let out = json!({ "ok": true, "runs": res["runs"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["runs"]).unwrap_or_default()
                });
                Ok(())
            }
        },
        Commands::Group { sub } => match sub {
            GroupCommands::Create { name, members } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "groups.create",
                    json!({ "name": name, "members": members }),
                )?;
                let out = json!({ "ok": true, "group": res["group"] });
                print_val(&out, cli.json, || {
                    format!("Created group {}", out["group"]["id"].as_str().unwrap_or(""))
                });
                Ok(())
            }
            GroupCommands::List => {
                let res = call_host_or_local(&paths, "local", "groups.list", json!({}))?;
                let out = json!({ "ok": true, "groups": res["groups"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["groups"]).unwrap_or_default()
                });
                Ok(())
            }
            GroupCommands::Show { group } => {
                let res = call_host_or_local(&paths, "local", "groups.show", json!({ "id": group }))?;
                let out = json!({ "ok": true, "group": res["group"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["group"]).unwrap_or_default()
                });
                Ok(())
            }
            GroupCommands::AddMember { group, bot } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "groups.add_member",
                    json!({ "group_id": group, "bot": bot }),
                )?;
                let out = json!({ "ok": true, "group": res["group"] });
                print_val(&out, cli.json, || format!("Added {bot} to group {group}"));
                Ok(())
            }
            GroupCommands::RemoveMember { group, bot } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "groups.remove_member",
                    json!({ "group_id": group, "bot": bot }),
                )?;
                let out = json!({ "ok": true, "removed": res["removed"] });
                print_val(&out, cli.json, || format!("Removed {bot} from group {group}"));
                Ok(())
            }
            GroupCommands::Delete { group } => {
                let res =
                    call_host_or_local(&paths, "local", "groups.delete", json!({ "id": group }))?;
                let out = json!({ "ok": true, "deleted": res["deleted"] });
                print_val(&out, cli.json, || format!("Deleted group {group}"));
                Ok(())
            }
            GroupCommands::Messages { group, limit } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "groups.messages",
                    json!({ "group_id": group, "limit": limit }),
                )?;
                let out = json!({ "ok": true, "messages": res["messages"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["messages"]).unwrap_or_default()
                });
                Ok(())
            }
            GroupCommands::Post {
                group,
                from,
                text,
                text_file,
                handoff_depth,
                wake_mode,
            } => {
                let body_text = resolve_text_input(text, text_file, "--text", "--text-file")?;
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(
                        &paths,
                        "hub.group_post",
                        json!({
                            "group_id": group,
                            "from": from,
                            "text": body_text,
                            "handoff_depth": handoff_depth,
                            "wake_mode": wake_mode,
                        }),
                    )?
                } else {
                    let eng = std::sync::Arc::new(LocalEngine::open(paths.clone())?);
                    let hub = std::sync::Arc::new(tern_bot::hub::Hub::new(eng));
                    let ak = if from == "owner" { "owner" } else { "bot" };
                    let wm = tern_bot::hub::WakeMode::from_str_lossy(&wake_mode);
                    let post_res = tern_bot::groups::post_group_message_with_mode(
                        &hub,
                        &group,
                        ak,
                        &from,
                        &body_text,
                        handoff_depth,
                        wm,
                    )?;
                    serde_json::to_value(post_res).unwrap_or_default()
                };
                let out = json!({
                    "ok": true,
                    "message": res["message"],
                    "delivered_to": res["delivered_to"],
                    "deliveries": res["deliveries"],
                    "handoff_capped": res["handoff_capped"],
                });
                print_val(&out, cli.json, || {
                    format!(
                        "Posted #{} to group {}",
                        out["message"]["seq"].as_i64().unwrap_or(0),
                        group
                    )
                });
                Ok(())
            }
        },
        Commands::Connector { sub } => match sub {
            ConnectorCommands::Add {
                bot,
                kind,
                config_json,
                bot_token,
                app_token,
                token,
                secret,
                repo,
                listen,
            } => {
                let br = BotRef::parse(&bot)?;
                let mut cfg = if let Some(raw) = config_json {
                    serde_json::from_str::<Value>(&raw)
                        .map_err(|e| format!("invalid --config-json: {e}"))?
                } else {
                    json!({})
                };
                if let Some(obj) = cfg.as_object_mut() {
                    if let Some(v) = bot_token {
                        obj.insert("bot_token".into(), json!(v));
                    }
                    if let Some(v) = app_token {
                        obj.insert("app_token".into(), json!(v));
                    }
                    if let Some(v) = token {
                        obj.insert("token".into(), json!(v));
                    }
                    if let Some(v) = secret {
                        obj.insert("secret".into(), json!(v));
                    }
                    if let Some(v) = repo {
                        obj.insert("repo".into(), json!(v));
                    }
                    if let Some(v) = listen {
                        obj.insert("listen".into(), json!(v));
                    }
                }
                let res = call_host_or_local(
                    &paths,
                    &br.host,
                    "connectors.create",
                    json!({ "slug": br.slug, "kind": kind, "config": cfg }),
                )?;
                let out = json!({ "ok": true, "connector": res["connector"] });
                print_val(&out, cli.json, || {
                    format!(
                        "Added {} connector {}",
                        kind,
                        out["connector"]["id"].as_str().unwrap_or("")
                    )
                });
                Ok(())
            }
            ConnectorCommands::List { bot } => {
                let (host, slug) = if let Some(b) = bot {
                    let br = BotRef::parse(&b)?;
                    (br.host, Some(br.slug))
                } else {
                    ("local".into(), None)
                };
                let res =
                    call_host_or_local(&paths, &host, "connectors.list", json!({ "slug": slug }))?;
                let out = json!({ "ok": true, "connectors": res["connectors"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["connectors"]).unwrap_or_default()
                });
                Ok(())
            }
            ConnectorCommands::Enable { id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "connectors.toggle",
                    json!({ "id": id, "enabled": true }),
                )?;
                let out = json!({ "ok": true, "connector": res["connector"] });
                print_val(&out, cli.json, || format!("Enabled connector {id}"));
                Ok(())
            }
            ConnectorCommands::Disable { id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "connectors.toggle",
                    json!({ "id": id, "enabled": false }),
                )?;
                let out = json!({ "ok": true, "connector": res["connector"] });
                print_val(&out, cli.json, || format!("Disabled connector {id}"));
                Ok(())
            }
            ConnectorCommands::Delete { id } => {
                let res =
                    call_host_or_local(&paths, "local", "connectors.delete", json!({ "id": id }))?;
                let out = json!({ "ok": true, "deleted": res["deleted"] });
                print_val(&out, cli.json, || format!("Deleted connector {id}"));
                Ok(())
            }
            ConnectorCommands::Test { id } => {
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hub.connector_test", json!({ "id": id }))?
                } else {
                    let eng = std::sync::Arc::new(LocalEngine::open(paths.clone())?);
                    let hub = std::sync::Arc::new(tern_bot::hub::Hub::new(eng));
                    let rec = hub
                        .engine
                        .db
                        .get_connector(&id)?
                        .ok_or_else(|| format!("connector_not_found: '{id}'"))?;
                    tern_bot::connectors::test_connector_record(&hub, &rec)?
                };
                let out = json!({ "ok": true, "result": res });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["result"]).unwrap_or_default()
                });
                Ok(())
            }
        },
        Commands::Member { sub } => match sub {
            MemberCommands::List { bot } => {
                let (host, slug) = if let Some(b) = bot {
                    let br = BotRef::parse(&b)?;
                    (br.host, Some(br.slug))
                } else {
                    ("local".into(), None)
                };
                let res =
                    call_host_or_local(&paths, &host, "members.list", json!({ "slug": slug }))?;
                let out = json!({ "ok": true, "members": res["members"] });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["members"]).unwrap_or_default()
                });
                Ok(())
            }
            MemberCommands::Allow { id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "members.set_allowed",
                    json!({ "id": id, "allowed": true }),
                )?;
                let out = json!({ "ok": true, "member": res["member"] });
                print_val(&out, cli.json, || format!("Allowed member {id}"));
                Ok(())
            }
            MemberCommands::Deny { id } => {
                let res = call_host_or_local(
                    &paths,
                    "local",
                    "members.set_allowed",
                    json!({ "id": id, "allowed": false }),
                )?;
                let out = json!({ "ok": true, "member": res["member"] });
                print_val(&out, cli.json, || format!("Denied member {id}"));
                Ok(())
            }
        },
        Commands::Models { refresh } => {
            let catalog = if read_daemon_endpoint(&paths).is_some() {
                let res = call_daemon_rpc(&paths, "hub.models", json!({ "refresh": refresh }))?;
                res["catalog"].clone()
            } else {
                json!(tern_bot::catalog::discover_agent_catalog())
            };
            let out = json!({ "ok": true, "catalog": catalog });
            print_val(&out, cli.json, || {
                serde_json::to_string_pretty(&out["catalog"]).unwrap_or_default()
            });
            Ok(())
        }
        Commands::BuildId => {
            let out = json!({
                "ok": true,
                "version": tern_bot::version::PKG_VERSION,
                "build_id": tern_bot::version::BUILD_ID,
                "os": tern_bot::version::TARGET_OS,
                "arch": tern_bot::version::TARGET_ARCH,
            });
            print_val(&out, cli.json, || tern_bot::version::BUILD_ID.to_string());
            Ok(())
        }
        Commands::PluginStamp => {
            tern_bot::remote_install::invalidate_plugin_stamp_cache();
            let stamp = tern_bot::remote_install::local_plugin_stamp_cached()
                .ok_or_else(|| "sidebar-app plugin directory not found".to_string())?;
            let out = json!({
                "ok": true,
                "plugin_id": tern_bot::remote_install::PLUGIN_ID,
                "version": tern_bot::remote_install::plugin_semver(&stamp),
                "stamp": stamp,
            });
            print_val(&out, cli.json, || stamp.clone());
            Ok(())
        }
        // [omp-persistent:start]
        Commands::OmpPersistentEvent { payload_b64 } => {
            let bytes = base64_decode(&payload_b64)?;
            let payload: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid_params: decode omp-persistent payload: {e}"))?;
            let res = if read_daemon_endpoint(&paths).is_some() {
                call_daemon_rpc(&paths, "hub.omp_persistent_event", payload)?
            } else {
                let eng = LocalEngine::open(paths.clone())?;
                let resp = eng.handle_rpc(RpcRequest {
                    id: "cli_omp_persistent".into(),
                    method: "omp_persistent.event".into(),
                    params: payload,
                });
                if resp.ok {
                    resp.result.unwrap_or(Value::Null)
                } else {
                    let err = resp.error.unwrap();
                    return Err(format!("{}: {}", err.code, err.message));
                }
            };
            print_val(&res, cli.json, || "ok".into());
            Ok(())
        }
        // [omp-persistent:end]
        Commands::Host { sub } => match sub {
            HostCommands::Ls => {
                let res = call_daemon_rpc(&paths, "hosts.list", json!({}))
                    .or_else(|_| -> Result<Value, String> {
                        let eng = LocalEngine::open(paths.clone())?;
                        Ok(json!({
                            "local_build_id": tern_bot::version::BUILD_ID,
                            "local_plugin_version": tern_bot::remote_install::local_plugin_stamp_cached(),
                            "hosts": eng.db.list_remote_hosts()?,
                        }))
                    })?;
                let out = json!({
                    "ok": true,
                    "local_build_id": res["local_build_id"],
                    "local_plugin_version": res["local_plugin_version"],
                    "hosts": res["hosts"],
                });
                print_val(&out, cli.json, || {
                    serde_json::to_string_pretty(&out["hosts"]).unwrap_or_default()
                });
                Ok(())
            }
            HostCommands::Enable { host } => {
                let res = call_daemon_rpc(
                    &paths,
                    "hosts.set_enabled",
                    json!({ "host": host, "enabled": true }),
                )?;
                let out = json!({ "ok": true, "host": res["host"], "enabled": true });
                print_val(&out, cli.json, || format!("Enabled remote host '{host}' (auto-install started)"));
                Ok(())
            }
            HostCommands::Disable { host } => {
                let res = call_daemon_rpc(
                    &paths,
                    "hosts.set_enabled",
                    json!({ "host": host, "enabled": false }),
                )?;
                let out = json!({ "ok": true, "host": res["host"], "enabled": false });
                print_val(&out, cli.json, || format!("Disabled remote host '{host}'"));
                Ok(())
            }
            HostCommands::Update { host, all, force } => {
                if all || host.is_none() {
                    let res = call_daemon_rpc(
                        &paths,
                        "hosts.update_all",
                        json!({ "force": force }),
                    )?;
                    let out = json!({ "ok": true, "started": res["started"] });
                    print_val(&out, cli.json, || {
                        format!("Started update on hosts: {}", res["started"])
                    });
                } else if let Some(h) = host {
                    let res = call_daemon_rpc(
                        &paths,
                        "hosts.update",
                        json!({ "host": h, "force": force }),
                    )?;
                    let out = json!({ "ok": true, "host": res["host"], "started": res["started"] });
                    print_val(&out, cli.json, || format!("Started update on remote host '{h}'"));
                }
                Ok(())
            }
            HostCommands::AddGateway { name, url, token } => {
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(
                        &paths,
                        "hosts.add_gateway",
                        json!({ "name": name, "url": url, "token": token }),
                    )?
                } else {
                    let saved = save_gateway_host(
                        &paths,
                        GatewayHostConfig {
                            name: name.clone(),
                            url: url.clone(),
                            token: token.clone(),
                        },
                    )?;
                    let eng = LocalEngine::open(paths.clone())?;
                    eng.db.upsert_remote_host(
                        &saved.name,
                        Some(&saved.url),
                        None,
                        HostTransportKind::ScopedGateway,
                        "connected",
                    )?;
                    let _ = eng.db.set_remote_host_enabled(&saved.name, true);
                    let tr = ScopedGatewayTransport::from_config(&saved);
                    let ping_res = tr.call("ping", json!({}), std::time::Duration::from_secs(10));
                    json!({
                        "ok": true,
                        "name": saved.name,
                        "url": saved.url,
                        "transport": "scoped_gateway",
                        "synced": ping_res.is_ok(),
                        "sync_error": ping_res.err(),
                    })
                };
                print_val(&res, cli.json, || {
                    format!(
                        "Configured gateway host '{}' ({}) [synced={}]",
                        res["name"].as_str().unwrap_or(&name),
                        res["url"].as_str().unwrap_or(&url),
                        res["synced"].as_bool().unwrap_or(false),
                    )
                });
                Ok(())
            }
            HostCommands::RemoveGateway { name } => {
                let res = if read_daemon_endpoint(&paths).is_some() {
                    call_daemon_rpc(&paths, "hosts.remove_gateway", json!({ "name": name }))?
                } else {
                    let removed = remove_gateway_host(&paths, &name)?;
                    let eng = LocalEngine::open(paths.clone())?;
                    let _ = eng.db.set_remote_host_enabled(&name, false);
                    json!({ "ok": true, "name": name, "removed": removed })
                };
                print_val(&res, cli.json, || {
                    format!("Removed gateway host '{}'", res["name"].as_str().unwrap_or(&name))
                });
                Ok(())
            }
        },
        Commands::Gateway {
            listen,
            secret,
            env_file,
            node_id,
        } => {
            let env_kv = env_file
                .as_deref()
                .map(read_env_file_map)
                .transpose()?
                .unwrap_or_default();
            let resolved_secret = secret
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    std::env::var("STUDIO_GATEWAY_SECRET")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                })
                .or_else(|| {
                    std::env::var("NODE_SECRET")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                })
                .or_else(|| {
                    env_kv
                        .get("STUDIO_GATEWAY_SECRET")
                        .or_else(|| env_kv.get("NODE_SECRET"))
                        .cloned()
                        .filter(|s| !s.trim().is_empty())
                })
                .ok_or_else(|| {
                    "gateway_secret_missing: supply --secret, NODE_SECRET, STUDIO_GATEWAY_SECRET, or --env-file".to_string()
                })?;
            let eng = std::sync::Arc::new(LocalEngine::open(paths.clone())?);
            let resolved_node = node_id
                .filter(|s| !s.trim().is_empty())
                .or_else(|| env_kv.get("NODE_ID").cloned().filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| eng.local_host_name());
            eprintln!(
                "tern-bot gateway listening on {listen} (node_id={resolved_node}, build={})",
                tern_bot::version::BUILD_ID
            );
            run_gateway_server(
                eng,
                GatewayConfig {
                    listen,
                    secret: resolved_secret,
                    node_id: resolved_node,
                    custom_exec: None,
                },
            )
        }
        Commands::ChatRemote {
            bot,
            prompt,
            thread,
            topic,
            url,
            token,
        } => run_chat_remote_cli(&paths, &bot, prompt, thread, topic, url, token, cli.json),
        Commands::HeadlessTurn {
            slug,
            chat,
            thread,
        } => {
            let eng = LocalEngine::open(paths.clone())?;
            let summary =
                tern_bot::headless::run_headless_turn_loop(&eng, &slug, &chat, &thread, None)?;
            let out = json!({
                "ok": true,
                "turns": summary.turns,
                "delivered": summary.delivered_mail_ids,
                "provider_session_id": summary.provider_session_id,
                "stopped_reason": summary.stopped_reason,
            });
            print_val(&out, cli.json, || {
                format!(
                    "Headless turn loop finished ({}, {} turn(s))",
                    summary.stopped_reason, summary.turns
                )
            });
            Ok(())
        }
        Commands::HeadlessAttach { slug, chat } => {
            let eng = LocalEngine::open(paths.clone())?;
            tern_bot::headless::run_headless_attach(&eng, &slug, &chat)?;
            Ok(())
        }
    }
}

fn resolve_text_input(
    inline: Option<String>,
    file: Option<String>,
    inline_flag: &str,
    file_flag: &str,
) -> Result<String, String> {
    match (inline, file) {
        (Some(_), Some(_)) => Err(format!(
            "invalid_params: specify only one of {inline_flag} or {file_flag}"
        )),
        (None, None) => Err(format!(
            "invalid_params: missing {inline_flag} or {file_flag}"
        )),
        (Some(text), None) => Ok(text),
        (None, Some(path)) => {
            if path.trim() == "-" {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .map_err(|e| format!("read stdin failed: {e}"))?;
                Ok(buf)
            } else {
                std::fs::read_to_string(path.trim())
                    .map_err(|e| format!("read {file_flag} '{path}' failed: {e}"))
            }
        }
    }
}

fn merge_auto_exec_config(
    mut cfg: tern_bot_proto::AutomationExecConfig,
    args: &AutoExecArgs,
) -> tern_bot_proto::AutomationExecConfig {
    let merge_profile = |p: &mut tern_bot_proto::AgentModelProfile,
                             agent: &Option<String>,
                             model: &Option<String>,
                             effort: &Option<String>| {
        if let Some(a) = agent {
            let next_a = if a.is_empty() || a == "inherit" {
                None
            } else {
                Some(a.clone())
            };
            if p.agent != next_a {
                p.model = None;
                p.effort = None;
            }
            p.agent = next_a;
        }
        if let Some(m) = model {
            p.model = if m.is_empty() || m == "inherit" {
                None
            } else {
                Some(m.clone())
            };
        }
        if let Some(e) = effort {
            p.effort = if e.is_empty() || e == "inherit" {
                None
            } else {
                Some(e.clone())
            };
        }
    };
    merge_profile(
        &mut cfg.coordinator,
        &args.coord_agent,
        &args.coord_model,
        &args.coord_effort,
    );
    merge_profile(
        &mut cfg.worker,
        &args.worker_agent,
        &args.worker_model,
        &args.worker_effort,
    );
    if let Some(sw) = args.swarm {
        cfg.swarm_enabled = Some(sw);
    }
    // [omp-persistent:start]
    if args.omp_persistent.is_some()
        || args.omp_max_rounds.is_some()
        || args.omp_max_minutes.is_some()
        || args.omp_max_agents.is_some()
        || args.omp_verify.is_some()
        || args.omp_verify_timeout.is_some()
    {
        let mut p = cfg.omp_persistent.unwrap_or_default();
        if let Some(en) = args.omp_persistent {
            p.enabled = Some(en);
        }
        if let Some(r) = args.omp_max_rounds {
            p.max_rounds = Some(r);
        }
        if let Some(m) = args.omp_max_minutes {
            p.max_minutes = Some(m);
        }
        if let Some(a) = args.omp_max_agents {
            p.max_agents = Some(a);
        }
        if let Some(v) = &args.omp_verify {
            let trimmed = v.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("off")
                || trimmed.eq_ignore_ascii_case("none")
            {
                p.verify_cmd = None;
            } else {
                p.verify_cmd = Some(trimmed.to_string());
            }
        }
        if let Some(t) = args.omp_verify_timeout {
            p.verify_timeout_s = Some(t);
        }
        let norm = p.normalized();
        cfg.omp_persistent = if norm.is_empty() { None } else { Some(norm) };
    }
    // [omp-persistent:end]
    cfg
}

fn print_val<F: FnOnce() -> String>(val: &Value, json_mode: bool, text_fn: F) {
    if json_mode {
        println!("{}", serde_json::to_string(val).unwrap_or_default());
    } else {
        println!("{}", text_fn());
    }
}

fn format_bot_list(bots: &Value) -> String {
    let Some(arr) = bots.as_array() else {
        return "No bots.".into();
    };
    if arr.is_empty() {
        return "No bots created yet.".into();
    }
    let mut lines = Vec::new();
    for b in arr {
        lines.push(format!(
            "{}/{}\t{}\t{}\t{}\t{}",
            b["host_name"].as_str().unwrap_or("local"),
            b["slug"].as_str().unwrap_or(""),
            b["name"].as_str().unwrap_or(""),
            b["agent"].as_str().unwrap_or("omp"),
            b["status"].as_str().unwrap_or("idle"),
            b["purpose"].as_str().unwrap_or(""),
        ));
    }
    lines.join("\n")
}

fn format_item_list(items: &Value) -> String {
    let Some(arr) = items.as_array() else {
        return "No items.".into();
    };
    if arr.is_empty() {
        return "No work items.".into();
    }
    let mut lines = Vec::new();
    for it in arr {
        // A multi-line title would break the one-row-per-item listing.
        let title = it["title"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
        lines.push(format!(
            "#{}\t[{}]\t{}\t{}\t(v{})",
            it["id"].as_i64().unwrap_or(0),
            it["status"].as_str().unwrap_or("planned"),
            it["bot_ref"].as_str().unwrap_or(""),
            title,
            it["version"].as_i64().unwrap_or(1),
        ));
    }
    lines.join("\n")
}

fn read_env_file_map(
    path: &std::path::Path,
) -> Result<std::collections::HashMap<String, String>, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("read env-file '{}' failed: {e}", path.display()))?;
    let mut map = std::collections::HashMap::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let clean_k = k.trim().to_string();
            let clean_v = v
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            if !clean_k.is_empty() {
                map.insert(clean_k, clean_v);
            }
        }
    }
    Ok(map)
}

#[allow(clippy::too_many_arguments)]
fn run_chat_remote_cli(
    paths: &Paths,
    bot_raw: &str,
    prompt_opt: Option<String>,
    thread: Option<String>,
    topic: Option<String>,
    url_opt: Option<String>,
    token_opt: Option<String>,
    json_mode: bool,
) -> Result<(), String> {
    let br = BotRef::parse(bot_raw)?;
    let transport = match (url_opt, token_opt) {
        (Some(u), Some(t)) => ScopedGatewayTransport::new(br.host.clone(), u, t),
        _ => {
            let cfg = find_gateway_host(paths, &br.host).ok_or_else(|| {
                format!(
                    "gateway_host_not_found: '{}' not registered (run `tern-bot host add-gateway --name {} --url ... --token ...`)",
                    br.host, br.host
                )
            })?;
            ScopedGatewayTransport::from_config(&cfg)
        }
    };

    let mut active_chat_id: Option<String> = None;
    let mut send_turn = |prompt_text: String| -> Result<(), String> {
        let req = ChatTurnStreamRequest {
            slug: br.slug.clone(),
            chat_id: active_chat_id.clone(),
            thread_key: thread.clone(),
            topic: topic.clone(),
            prompt: prompt_text,
            title: None,
        };
        let mut turn_err: Option<String> = None;
        transport.chat_turn_stream(&req, std::time::Duration::from_secs(320), |ev| {
            if json_mode {
                if let Ok(line) = serde_json::to_string(&ev) {
                    println!("{line}");
                }
            }
            match ev {
                ChatTurnStreamEvent::Started { chat_id, thread_key, .. } => {
                    active_chat_id = Some(chat_id);
                    if !json_mode {
                        eprintln!("[{thread_key}] started");
                    }
                }
                ChatTurnStreamEvent::Delta { text } => {
                    if !json_mode {
                        println!("{text}");
                    }
                }
                ChatTurnStreamEvent::ToolBlocked { tool_name, reason } => {
                    if !json_mode {
                        eprintln!("[blocked:{tool_name}] {reason}");
                    }
                    turn_err = Some(reason);
                }
                ChatTurnStreamEvent::Done { chat_id, .. } => {
                    active_chat_id = Some(chat_id);
                }
                ChatTurnStreamEvent::Error { code, message } => {
                    turn_err = Some(format!("{code}: {message}"));
                }
            }
        })?;
        if let Some(err) = turn_err {
            return Err(err);
        }
        Ok(())
    };

    if let Some(p) = prompt_opt {
        return send_turn(p);
    }

    use std::io::{BufRead, IsTerminal, Write};
    if !json_mode {
        println!("Zero-SSH Scoped Chat -> {}/{} (gõ /exit để thoát)", br.host, br.slug);
    }
    let stdin = std::io::stdin();
    let is_tty = stdin.is_terminal();
    for line_res in stdin.lock().lines() {
        if is_tty && !json_mode {
            print!("> ");
            let _ = std::io::stdout().flush();
        }
        let Ok(line) = line_res else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if matches!(trimmed, "/exit" | "/quit") {
            break;
        }
        if let Err(e) = send_turn(trimmed.to_string()) {
            eprintln!("error: {e}");
        }
    }
    Ok(())
}
