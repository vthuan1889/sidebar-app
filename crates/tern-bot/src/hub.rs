use std::collections::{HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};

use std::path::Path;

use serde_json::{Value, json};
use tern_bot_proto::{
    AgentCatalogEntry, AutomationExecConfig, AutomationSummary, BotAgent, BotChatSummary,
    BotRunStatus, BotSummary, BotsSnapshot, BridgeToHub, FleetHost, FleetPane, FleetSnapshot,
    HostBotStatus, HostTransportKind, HubToBridge, MailMessageSummary, MailUrgency,
    RemoteInstallState, RpcRequest, RpcResponse, UiCommand, UiCommandAck, UiCommandOp,
    WakeDeliveryReceipt, WorkItemSummary,
};

use crate::adapters::supports_headless;
use crate::connectors::{ConnectorManager, test_connector_record};
use crate::db::orch::NewDispatchInput;
use crate::engine::{BotHomeFilesPayload, LocalEngine, OpenChatPrepared, WorkerStartPrepared};
use crate::groups::{handle_local_group_mention, post_group_message};
use crate::headless::{
    MAX_WAKE_ATTEMPTS, STALE_IN_FLIGHT_MS, append_passive_fyi_digest, derive_thread_key,
    format_immediate_wake_envelope, format_wake_envelope, is_strict_isolated_thread,
    sanitize_thread_key, thread_chat_title,
};
use crate::paths::now_unix_ms;
use crate::remote_install::{RemoteInstallCoordinator, spawn_provision_or_update};
use crate::scheduler::{SchedulerState, execute_automation_now, trigger_event_automations};
use crate::transport::HostTransport;
use crate::transport::detect::classify_host_transport;
use crate::transport::gateway::{
    GatewayHostConfig, ScopedGatewayTransport, find_gateway_host, load_gateway_hosts,
    remove_gateway_host, save_gateway_host,
};
use crate::transport::relay::{RelayExecFn, TernRelayTransport};
use crate::transport::ssh::SshStdioTransport;

#[derive(Clone, Debug, Default)]
pub struct RemoteHostCache {
    pub host_name: String,
    pub address: Option<String>,
    pub transport: HostTransportKind,
    pub online: bool,
    pub rtt_ms: Option<f64>,
    pub daemon_version: Option<String>,
    pub installed_plugin_version: Option<String>,
    pub has_tern: Option<bool>,
    pub plugin_linked: bool,
    pub bots: Vec<BotSummary>,
    pub items: Vec<WorkItemSummary>,
    pub automations: Vec<AutomationSummary>,
    pub pending_wakes: Vec<MailMessageSummary>,
    pub last_error: Option<String>,
    pub synced_at: i64,
    pub rev: Option<String>,
}

pub const MAX_WAKE_HOPS: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakePolicy {
    AutoOpen,
    NudgeIfOpen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WakeMode {
    #[default]
    Auto,
    Gui,
    Headless,
    NudgeIfOpen,
}

impl WakeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Gui => "gui",
            Self::Headless => "headless",
            Self::NudgeIfOpen => "nudge_if_open",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "gui" => Self::Gui,
            "headless" => Self::Headless,
            "nudge_if_open" | "if_open" | "pane" => Self::NudgeIfOpen,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WakeRequest {
    pub host: String,
    pub bot_slug: String,
    pub target_chat_id: Option<String>,
    pub thread_key: Option<String>,
    pub title: Option<String>,
    pub mail_id: Option<String>,
    pub mail_summary: Option<MailMessageSummary>,
    pub msg_type: String,
    pub body: String,
    pub policy: WakePolicy,
    pub wake_mode: WakeMode,
    pub urgency: MailUrgency,
    pub ack_on_push: bool,
    pub hop_count: u32,
    pub timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LivePaneState {
    Idle,
    Working,
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteHostPersistKey {
    address: Option<String>,
    tern_host_id: Option<u64>,
    transport: HostTransportKind,
    state: String,
}

struct FlushGuard<'a> {
    set: &'a Mutex<HashSet<(String, String, String)>>,
    key: (String, String, String),
}

impl<'a> Drop for FlushGuard<'a> {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.key);
    }
}

struct OmpMailListenerGuard<'a> {
    map: &'a Mutex<HashMap<(String, String), (usize, Instant)>>,
    key: (String, String),
}

impl<'a> Drop for OmpMailListenerGuard<'a> {
    fn drop(&mut self) {
        let mut guard = self.map.lock().unwrap();
        if let Some((count, _)) = guard.get_mut(&self.key) {
            if *count <= 1 {
                guard.remove(&self.key);
            } else {
                *count -= 1;
            }
        }
    }
}

struct HostSyncGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    key: String,
}

impl<'a> Drop for HostSyncGuard<'a> {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.key);
    }
}

fn cache_key(host_name: &str) -> String {
    host_name.trim().to_ascii_lowercase()
}

struct BridgeSubscriber {
    id: u64,
    tx: mpsc::Sender<HubToBridge>,
    can_execute_ui: bool,
}

pub struct Hub {
    pub engine: Arc<LocalEngine>,
    fleet: RwLock<FleetSnapshot>,
    transports: Mutex<HashMap<String, Arc<dyn HostTransport>>>,
    remote_cache: RwLock<HashMap<String, RemoteHostCache>>,
    syncing_hosts: Mutex<HashSet<String>>,
    pending_ui: Mutex<HashMap<String, mpsc::Sender<UiCommandAck>>>,
    subscribers: Mutex<Vec<BridgeSubscriber>>,
    next_subscriber_id: AtomicU64,
    sync_seq: AtomicU64,
    catalog_cache: RwLock<Vec<AgentCatalogEntry>>,
    mail_notify: Arc<(Mutex<u64>, Condvar)>,
    dirty_wake_targets: Mutex<HashSet<(String, String)>>,
    flushing_threads: Mutex<HashSet<(String, String, String)>>,
    active_omp_mail_listeners: Mutex<HashMap<(String, String), (usize, Instant)>>,
    last_persisted_chat_sessions: Mutex<HashMap<u64, String>>,
    last_persisted_remotes: Mutex<HashMap<String, RemoteHostPersistKey>>,
    last_broadcast_fp: Mutex<Option<u64>>,
    pub scheduler_state: Arc<Mutex<SchedulerState>>,
    pub connector_mgr: Arc<ConnectorManager>,
    pub install_coord: Arc<RemoteInstallCoordinator>,
}

impl Hub {
    pub fn new(engine: Arc<LocalEngine>) -> Self {
        let mut cache = HashMap::new();
        let mut initial_transports: HashMap<String, Arc<dyn HostTransport>> = HashMap::new();
        if let Ok(saved) = engine.db.list_remote_hosts() {
            for h in saved {
                cache.insert(
                    cache_key(&h.host_name),
                    RemoteHostCache {
                        host_name: h.host_name,
                        address: h.address,
                        transport: h.transport,
                        online: false,
                        rtt_ms: h.rtt_ms,
                        daemon_version: None,
                        installed_plugin_version: h.installed_plugin_version,
                        has_tern: None,
                        plugin_linked: false,
                        bots: Vec::new(),
                        items: Vec::new(),
                        automations: Vec::new(),
                        pending_wakes: Vec::new(),
                        last_error: None,
                        synced_at: 0,
                        rev: None,
                    },
                );
            }
        }
        for gw in load_gateway_hosts(&engine.paths) {
            let key = cache_key(&gw.name);
            let tr: Arc<dyn HostTransport> = Arc::new(ScopedGatewayTransport::from_config(&gw));
            initial_transports.insert(key.clone(), tr);
            cache.entry(key).or_insert_with(|| RemoteHostCache {
                host_name: gw.name.clone(),
                address: Some(gw.url.clone()),
                transport: HostTransportKind::ScopedGateway,
                online: false,
                ..Default::default()
            });
        }
        Self {
            engine,
            fleet: RwLock::new(FleetSnapshot::default()),
            transports: Mutex::new(initial_transports),
            remote_cache: RwLock::new(cache),
            syncing_hosts: Mutex::new(HashSet::new()),
            pending_ui: Mutex::new(HashMap::new()),
            subscribers: Mutex::new(Vec::new()),
            next_subscriber_id: AtomicU64::new(1),
            sync_seq: AtomicU64::new(0),
            catalog_cache: RwLock::new(crate::catalog::fallback_agent_catalog()),
            mail_notify: Arc::new((Mutex::new(0), Condvar::new())),
            dirty_wake_targets: Mutex::new(HashSet::new()),
            flushing_threads: Mutex::new(HashSet::new()),
            active_omp_mail_listeners: Mutex::new(HashMap::new()),
            last_persisted_chat_sessions: Mutex::new(HashMap::new()),
            last_persisted_remotes: Mutex::new(HashMap::new()),
            last_broadcast_fp: Mutex::new(None),
            scheduler_state: Arc::new(Mutex::new(SchedulerState::default())),
            connector_mgr: Arc::new(ConnectorManager::new()),
            install_coord: Arc::new(RemoteInstallCoordinator::default()),
        }
    }

    pub fn register_subscriber(&self, can_execute_ui: bool) -> (u64, mpsc::Receiver<HubToBridge>) {
        let id = self.next_subscriber_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.subscribers.lock().unwrap().push(BridgeSubscriber {
            id,
            tx,
            can_execute_ui,
        });
        (id, rx)
    }

    pub fn remove_subscriber(&self, id: u64) {
        self.subscribers.lock().unwrap().retain(|sub| sub.id != id);
    }

    pub fn promote_subscriber_ui(&self, id: u64) {
        let mut guard = self.subscribers.lock().unwrap();
        if let Some(sub) = guard.iter_mut().find(|sub| sub.id == id) {
            sub.can_execute_ui = true;
        }
    }

    pub fn add_subscriber(&self) -> mpsc::Receiver<HubToBridge> {
        self.register_subscriber(true).1
    }

    pub fn add_observer_subscriber(&self) -> mpsc::Receiver<HubToBridge> {
        self.register_subscriber(false).1
    }

    pub fn broadcast(&self, msg: HubToBridge) {
        let ui_only = matches!(msg, HubToBridge::UiCommand(_));
        let mut guard = self.subscribers.lock().unwrap();
        guard.retain(|sub| {
            if ui_only && !sub.can_execute_ui {
                return true;
            }
            sub.tx.send(msg.clone()).is_ok()
        });
    }

    pub fn broadcast_snapshot(&self) {
        if !self.has_any_subscriber() {
            return;
        }
        let snap = self.build_bots_snapshot_for_bridge();
        let fp = snapshot_fingerprint(&snap);
        {
            let mut last = self.last_broadcast_fp.lock().unwrap();
            if *last == Some(fp) {
                return;
            }
            *last = Some(fp);
        }
        self.broadcast(HubToBridge::BotsSnapshot { snapshot: snap });
    }

    pub fn force_broadcast_snapshot(&self) {
        *self.last_broadcast_fp.lock().unwrap() = None;
        self.broadcast_snapshot();
    }

    pub fn agent_catalog(&self) -> Vec<AgentCatalogEntry> {
        self.catalog_cache.read().unwrap().clone()
    }

    pub fn notify_mail_change(&self) {
        let mut seq = self.mail_notify.0.lock().unwrap();
        *seq = seq.wrapping_add(1);
        self.mail_notify.1.notify_all();
    }

    pub fn wait_for_mail_reply(&self, msg_id: &str, timeout: Duration) -> Result<Option<Value>, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let seq = *self.mail_notify.0.lock().unwrap();
            if let Some(reply) = self.engine.db.find_reply_for(msg_id)? {
                return Ok(Some(serde_json::to_value(reply).unwrap_or(Value::Null)));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let rem = (deadline - now).min(Duration::from_secs(5));
            let guard = self.mail_notify.0.lock().unwrap();
            if *guard == seq {
                let _ = self.mail_notify.1.wait_timeout(guard, rem);
            }
        }
    }

    pub fn wait_for_mail_check(
        &self,
        to_addr: &str,
        types: &[String],
        ack: Option<&str>,
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<tern_bot_proto::MailMessageSummary>, String> {
        let deadline = Instant::now() + timeout;
        let mut pending_ack = ack;
        loop {
            let seq = *self.mail_notify.0.lock().unwrap();
            let msgs = self
                .engine
                .db
                .check_inbox(to_addr, types, pending_ack.take(), limit)?;
            if !msgs.is_empty() {
                return Ok(msgs);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(msgs);
            }
            let rem = (deadline - now).min(Duration::from_secs(5));
            let guard = self.mail_notify.0.lock().unwrap();
            if *guard == seq {
                let _ = self.mail_notify.1.wait_timeout(guard, rem);
            }
        }
    }

    pub fn has_any_subscriber(&self) -> bool {
        !self.subscribers.lock().unwrap().is_empty()
    }

    /// Returns true only when a UI-capable Tern window bridge is attached.
    /// Read-only snapshot observers (such as Virtual Office) do not count.
    pub fn has_bridge_subscriber(&self) -> bool {
        self.subscribers
            .lock()
            .unwrap()
            .iter()
            .any(|sub| sub.can_execute_ui)
    }

    pub fn refresh_catalog_async(self: &Arc<Self>) {
        let h = Arc::clone(self);
        std::thread::Builder::new()
            .name("tern-bot-catalog".into())
            .spawn(move || {
                let entries = crate::catalog::discover_agent_catalog();
                *h.catalog_cache.write().unwrap() = entries.clone();
                h.broadcast(HubToBridge::AgentCatalog { catalog: entries });
            })
            .ok();
    }

    pub fn refresh_catalog_sync(&self) -> Vec<AgentCatalogEntry> {
        let entries = crate::catalog::discover_agent_catalog();
        *self.catalog_cache.write().unwrap() = entries.clone();
        self.broadcast(HubToBridge::AgentCatalog {
            catalog: entries.clone(),
        });
        entries
    }

    pub fn dispatch_prepared_chat(
        self: &Arc<Self>,
        host: &str,
        mut prep: OpenChatPrepared,
    ) -> Result<Option<u64>, String> {
        let canonical_host = self.canonical_host_name(host);
        match &mut prep.op {
            UiCommandOp::OpenBotChat {
                host: op_host,
                env,
                ..
            } => {
                *op_host = canonical_host.clone();
                env.insert("TERN_BOT_HOST".into(), canonical_host.clone());
            }
            UiCommandOp::PromoteHeadlessPane { host: op_host, .. } => {
                *op_host = canonical_host.clone();
            }
            _ => {}
        }
        let chat_id_opened = prep.chat.id.clone();
        let session_name = match &prep.op {
            UiCommandOp::OpenBotChat { session_name, .. } => session_name.clone(),
            UiCommandOp::PromoteHeadlessPane {
                target_session_name,
                ..
            } => target_session_name.clone(),
            _ => format!("bot:{}", prep.chat.bot_id),
        };
        let ack = self.execute_ui_command(prep.op, Duration::from_secs(12))?;
        let _ = self.route_rpc(
            &canonical_host,
            "bots.bind_chat_pane",
            json!({
                "chat_id": chat_id_opened,
                "pane_id": ack.pane_id,
                "session_name": session_name,
            }),
        );
        if !self.is_local_target(&canonical_host) {
            let _ = self.sync_remote_host(&canonical_host);
        }
        self.broadcast_snapshot();
        Ok(ack.pane_id)
    }

    /// Types a turn into a bot chat's open pane, first naming SOUL.md/MEMORY.md/memory/ changes
    /// the local chat has not read yet.
    pub fn has_fresh_omp_mail_listener(&self, bot_slug: &str, chat_id: &str) -> bool {
        let key = (
            bot_slug.trim().to_ascii_lowercase(),
            chat_id.trim().to_ascii_lowercase(),
        );
        let guard = self.active_omp_mail_listeners.lock().unwrap();
        guard
            .get(&key)
            .is_some_and(|(count, ts)| *count > 0 && ts.elapsed() < Duration::from_secs(35))
    }

    pub fn push_bot_turn(
        &self,
        bot_slug: &str,
        chat_id: &str,
        pane_id: u64,
        body: &str,
        is_local: bool,
        timeout: Duration,
    ) -> Result<(), String> {
        self.push_bot_turn_with_opts(bot_slug, chat_id, pane_id, body, is_local, timeout, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_bot_turn_with_opts(
        &self,
        bot_slug: &str,
        chat_id: &str,
        pane_id: u64,
        body: &str,
        is_local: bool,
        timeout: Duration,
        allow_when_working: bool,
    ) -> Result<(), String> {
        let text = if is_local {
            let home = self.engine.paths.bot_home(bot_slug);
            match crate::home::home_change_note(&home, chat_id) {
                Some(note) => format!("{note}\n\n{body}"),
                None => body.to_string(),
            }
        } else {
            body.to_string()
        };
        self.execute_ui_command(
            UiCommandOp::SendToPane {
                pane_id,
                text,
                use_agent_ask: true,
                allow_when_working,
            },
            timeout,
        )
        .map(|_| ())
    }

    fn find_live_pane_state_by_id(&self, pane_id: u64) -> Option<LivePaneState> {
        let fleet = self.fleet.read().unwrap();
        for s in &fleet.sessions {
            for t in &s.tabs {
                for p in &t.panes {
                    if p.id == pane_id {
                        return Some(if is_pane_working(p) {
                            LivePaneState::Working
                        } else if is_pane_waiting(p) {
                            LivePaneState::Waiting
                        } else {
                            LivePaneState::Idle
                        });
                    }
                }
            }
        }
        None
    }

    fn collect_non_home_bound_panes(&self, host: &str, bot_slug: &str) -> HashSet<u64> {
        let mut out = HashSet::new();
        if self.is_local_target(host) {
            if let Ok(Some(bot)) = self.engine.db.get_bot_by_slug(bot_slug)
                && let Ok(chats) = self.engine.db.list_chats(&bot.id, false)
            {
                for c in chats {
                    if c.kind != "home"
                        && c.thread_key.as_deref() != Some("home")
                        && let Some(pid) = c.tern_pane_id
                    {
                        out.insert(pid);
                    }
                }
            }
            return out;
        }
        let cache = self.remote_cache.read().unwrap();
        if let Some(entry) = cache
            .values()
            .find(|c| c.host_name.eq_ignore_ascii_case(host))
            && let Some(bot) = entry
                .bots
                .iter()
                .find(|b| b.slug.eq_ignore_ascii_case(bot_slug))
        {
            for c in &bot.chats {
                if c.kind != "home"
                    && c.thread_key.as_deref() != Some("home")
                    && let Some(pid) = c.tern_pane_id
                {
                    out.insert(pid);
                }
            }
        }
        out
    }

    /// Finds the live pane strictly bound to `chat`. Only for `home` chat (when `tern_pane_id` is
    /// missing) may it fall back to an unbound live agent pane inside the `bot:<slug>` session —
    /// NEVER hijacking another thread's `task` or `thread` pane!
    fn find_live_pane_for_chat(
        &self,
        host: &str,
        bot_slug: &str,
        chat: Option<&BotChatSummary>,
        is_home_chat: bool,
    ) -> Option<(u64, LivePaneState)> {
        if let Some(pid) = chat.and_then(|c| c.tern_pane_id)
            && let Some(st) = self.find_live_pane_state_by_id(pid)
        {
            return Some((pid, st));
        }
        if !is_home_chat {
            return None;
        }
        let exclude = self.collect_non_home_bound_panes(host, bot_slug);
        let local_host = self.engine.local_host_name();
        let fleet = self.fleet.read().unwrap();
        let mut best: Option<(u8, u64, LivePaneState)> = None;
        for s in &fleet.sessions {
            if !session_matches_bot(s, host, bot_slug, &local_host) {
                continue;
            }
            for t in &s.tabs {
                for p in &t.panes {
                    if !p.is_agent || exclude.contains(&p.id) {
                        continue;
                    }
                    let st = if is_pane_working(p) {
                        LivePaneState::Working
                    } else if is_pane_waiting(p) {
                        LivePaneState::Waiting
                    } else {
                        LivePaneState::Idle
                    };
                    let score = if p.focused && st == LivePaneState::Idle {
                        3
                    } else if st == LivePaneState::Idle {
                        2
                    } else if st == LivePaneState::Waiting {
                        1
                    } else {
                        0
                    };
                    if best.is_none_or(|(best_score, _, _)| score > best_score) {
                        best = Some((score, p.id, st));
                    }
                }
            }
        }
        best.map(|(_, pid, st)| (pid, st))
    }

    fn get_bot_agent(&self, host: &str, bot_slug: &str) -> String {
        if self.is_local_target(host) {
            return self
                .engine
                .db
                .get_bot_by_slug(bot_slug)
                .ok()
                .flatten()
                .map(|b| b.agent)
                .unwrap_or_else(|| "omp".into());
        }
        let cache = self.remote_cache.read().unwrap();
        cache
            .values()
            .find(|c| c.host_name.eq_ignore_ascii_case(host))
            .and_then(|c| c.bots.iter().find(|b| b.slug.eq_ignore_ascii_case(bot_slug)))
            .map(|b| b.agent.clone())
            .unwrap_or_else(|| "omp".into())
    }

    fn get_chat_by_id_any_host(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        chat_id: &str,
    ) -> Option<BotChatSummary> {
        if self.is_local_target(host) {
            return self.engine.db.get_chat(chat_id).ok().flatten();
        }
        {
            let cache = self.remote_cache.read().unwrap();
            if let Some(chat) = cache
                .values()
                .find(|c| c.host_name.eq_ignore_ascii_case(host))
                .and_then(|c| c.bots.iter().find(|b| b.slug.eq_ignore_ascii_case(bot_slug)))
                .and_then(|b| b.chats.iter().find(|ch| ch.id == chat_id))
            {
                return Some(chat.clone());
            }
        }
        self.route_rpc(
            host,
            "bots.list_chats",
            json!({ "slug": bot_slug, "all": false }),
        )
        .ok()
        .and_then(|v| v.get("chats").cloned())
        .and_then(|arr| serde_json::from_value::<Vec<BotChatSummary>>(arr).ok())
        .and_then(|list| list.into_iter().find(|c| c.id == chat_id))
    }

    fn resolve_home_chat(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
    ) -> Option<BotChatSummary> {
        if self.is_local_target(host) {
            let bot = self.engine.db.get_bot_by_slug(bot_slug).ok().flatten()?;
            return self.engine.db.ensure_home_chat(&bot).ok();
        }
        {
            let cache = self.remote_cache.read().unwrap();
            if let Some(bot) = cache
                .values()
                .find(|c| c.host_name.eq_ignore_ascii_case(host))
                .and_then(|c| c.bots.iter().find(|b| b.slug.eq_ignore_ascii_case(bot_slug)))
            {
                if let Some(hid) = &bot.home_chat_id
                    && let Some(c) = bot.chats.iter().find(|ch| ch.id == *hid)
                {
                    return Some(c.clone());
                }
                if let Some(c) = bot.chats.iter().find(|ch| ch.kind == "home") {
                    return Some(c.clone());
                }
            }
        }
        self.route_rpc(
            host,
            "bots.resolve_thread_chat",
            json!({ "slug": bot_slug, "thread_key": "home", "create_if_missing": true }),
        )
        .ok()
        .and_then(|v| v.get("chat").cloned())
        .and_then(|c| serde_json::from_value::<BotChatSummary>(c).ok())
    }

    fn resolve_thread_chat_rpc(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        thread_key: &str,
        title: Option<&str>,
        create_if_missing: bool,
    ) -> Option<BotChatSummary> {
        self.route_rpc(
            host,
            "bots.resolve_thread_chat",
            json!({
                "slug": bot_slug,
                "thread_key": thread_key,
                "title": title,
                "create_if_missing": create_if_missing,
            }),
        )
        .ok()
        .and_then(|v| {
            let cv = v.get("chat")?;
            if cv.is_null() {
                None
            } else {
                serde_json::from_value::<BotChatSummary>(cv.clone()).ok()
            }
        })
    }

    /// Resolves the target chat for a wake request following Decision B (`strict-thread`):
    /// - Explicit `target_chat_id` always wins.
    /// - `home` resolves the home chat.
    /// - `item:*`, `group:*`, `thread:*` ALWAYS resolve/create their own dedicated chat.
    /// - `dm:<peer>` reuses an existing `dm:<peer>` chat if present; otherwise reuses `home` ONLY
    ///   when `home` is open and `Idle`, else creates a dedicated `dm:<peer>` thread chat.
    fn resolve_target_chat_for_wake(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        target_chat_id: Option<&str>,
        thread_key: &str,
        title: Option<&str>,
        create_if_missing: bool,
    ) -> (Option<BotChatSummary>, bool) {
        if let Some(cid) = target_chat_id.map(str::trim).filter(|s| !s.is_empty())
            && let Some(c) = self.get_chat_by_id_any_host(host, bot_slug, cid)
            && c.status != "closed"
        {
            let is_home = c.kind == "home" || c.thread_key.as_deref() == Some("home");
            return (Some(c), is_home);
        }
        if thread_key == "home" {
            return (self.resolve_home_chat(host, bot_slug), true);
        }
        if is_strict_isolated_thread(thread_key) {
            let existing_or_new =
                self.resolve_thread_chat_rpc(host, bot_slug, thread_key, title, create_if_missing);
            return (existing_or_new, false);
        }
        if let Some(existing) =
            self.resolve_thread_chat_rpc(host, bot_slug, thread_key, title, false)
        {
            return (Some(existing), false);
        }
        if let Some(home) = self.resolve_home_chat(host, bot_slug)
            && matches!(
                self.find_live_pane_for_chat(host, bot_slug, Some(&home), true),
                Some((_, LivePaneState::Idle))
            )
        {
            return (Some(home), true);
        }
        (
            self.resolve_thread_chat_rpc(host, bot_slug, thread_key, title, create_if_missing),
            false,
        )
    }

    fn resolve_sender_chat_any_host(
        &self,
        from_addr: &str,
        explicit_chat_id: Option<&str>,
        pane_id: Option<u64>,
    ) -> Option<String> {
        let clean_explicit = explicit_chat_id.map(str::trim).filter(|s| !s.is_empty());
        let rest = from_addr.strip_prefix("bot:")?;
        let (f_host, f_slug) = rest.split_once('/').unwrap_or(("local", rest));
        if self.is_local_target(f_host) {
            return self
                .engine
                .resolve_sender_chat_id(from_addr, clean_explicit, pane_id);
        }
        let cache = self.remote_cache.read().unwrap();
        if let Some(bot) = cache
            .values()
            .find(|c| c.host_name.eq_ignore_ascii_case(f_host))
            .and_then(|c| c.bots.iter().find(|b| b.slug.eq_ignore_ascii_case(f_slug)))
        {
            if let Some(cid) = clean_explicit
                && let Some(chat) = bot.chats.iter().find(|ch| ch.id == cid && ch.status != "closed")
            {
                return Some(chat.id.clone());
            }
            if let Some(pid) = pane_id {
                if let Some(chat) = bot.chats.iter().find(|ch| ch.tern_pane_id == Some(pid)) {
                    return Some(chat.id.clone());
                }
                if pid > 0
                    && pid < 1_048_576
                    && let Some(chat) = bot
                        .chats
                        .iter()
                        .find(|ch| ch.tern_pane_id.is_some_and(|gp| (gp & 1_048_575) == pid))
                {
                    return Some(chat.id.clone());
                }
            }
        }
        clean_explicit.map(ToString::to_string)
    }

    fn resolve_bot_chat_for_reply_addr_any_host(
        &self,
        expected_to_addr: &str,
        pane_id: u64,
    ) -> Option<(String, String)> {
        let rest = expected_to_addr.strip_prefix("bot:")?;
        let (t_host, t_slug) = rest.split_once('/').unwrap_or(("local", rest));
        if self.is_local_target(t_host) {
            return self
                .engine
                .resolve_local_bot_chat_for_reply_addr(expected_to_addr, pane_id);
        }
        let canonical = self.canonical_host_name(t_host);
        let cache = self.remote_cache.read().unwrap();
        let bot = cache
            .values()
            .find(|c| c.host_name.eq_ignore_ascii_case(&canonical))
            .and_then(|c| c.bots.iter().find(|b| b.slug.eq_ignore_ascii_case(t_slug)))?;
        let chat = bot
            .chats
            .iter()
            .find(|ch| ch.tern_pane_id == Some(pane_id))
            .or_else(|| {
                if pane_id > 0 && pane_id < 1_048_576 {
                    bot.chats
                        .iter()
                        .find(|ch| ch.tern_pane_id.is_some_and(|gp| (gp & 1_048_575) == pane_id))
                } else {
                    None
                }
            })?;
        Some((format!("bot:{canonical}/{}", bot.slug), chat.id.clone()))
    }

    fn backfill_mail_to_chat_id(
        self: &Arc<Self>,
        host: &str,
        mail_ids: &[String],
        chat_id: &str,
    ) {
        if mail_ids.is_empty() || chat_id.trim().is_empty() {
            return;
        }
        if self.is_local_target(host) {
            let _ = self.engine.db.set_mails_to_chat_id_if_null(mail_ids, chat_id);
        } else {
            let _ = self.route_rpc(
                host,
                "mail.set_to_chat_id",
                json!({ "mail_ids": mail_ids, "chat_id": chat_id }),
            );
        }
    }

    fn is_bot_paused(self: &Arc<Self>, host: &str, bot_slug: &str) -> bool {
        if self.is_local_target(host) {
            return self
                .engine
                .db
                .get_bot_by_slug(bot_slug)
                .ok()
                .flatten()
                .map(|b| b.paused)
                .unwrap_or(true);
        }
        let cache = self.remote_cache.read().unwrap();
        cache
            .values()
            .find(|c| c.host_name.eq_ignore_ascii_case(host))
            .and_then(|c| c.bots.iter().find(|b| b.slug.eq_ignore_ascii_case(bot_slug)))
            .map(|b| b.paused || b.status == BotRunStatus::Paused)
            .unwrap_or(false)
    }

    fn is_wake_mail_acked(self: &Arc<Self>, host: &str, mail_id: &str) -> bool {
        if self.is_local_target(host) {
            self.engine.db.is_mail_acked(mail_id).unwrap_or(false)
        } else {
            false
        }
    }

    fn ensure_mail_pending_in_db(
        self: &Arc<Self>,
        host: &str,
        mail_id: Option<&str>,
        mode: WakeMode,
    ) {
        self.ensure_mail_pending_in_db_with_note(host, mail_id, mode, None);
    }

    fn ensure_mail_pending_in_db_with_note(
        self: &Arc<Self>,
        host: &str,
        mail_id: Option<&str>,
        mode: WakeMode,
        note: Option<&str>,
    ) {
        let Some(mid) = mail_id else { return };
        if self.is_local_target(host) {
            let _ = self
                .engine
                .db
                .ensure_mail_pending_if_unclaimed_with_note(mid, Some(mode.as_str()), note);
        } else {
            let mut params = json!({
                "mail_id": mid,
                "state": "pending",
                "mode": mode.as_str(),
                "only_if_unclaimed": true,
            });
            if let Some(n) = note {
                params["error"] = json!(n);
            }
            let _ = self.route_rpc(host, "mail.set_wake_state", params);
            self.dirty_wake_targets
                .lock()
                .unwrap()
                .insert((self.canonical_host_name(host), String::new()));
        }
    }

    fn mark_bot_dirty_if_remote(&self, host: &str, bot_slug: &str) {
        if !self.is_local_target(host) {
            self.dirty_wake_targets.lock().unwrap().insert((
                self.canonical_host_name(host),
                bot_slug.to_ascii_lowercase(),
            ));
        }
    }

    fn mark_wake_state_in_db(
        self: &Arc<Self>,
        host: &str,
        mail_id: Option<&str>,
        state: &str,
        mode: Option<&str>,
        error: Option<&str>,
    ) {
        let Some(mid) = mail_id else { return };
        if self.is_local_target(host) {
            let _ = self.engine.db.set_mail_wake_state(mid, state, mode, error);
        } else {
            let _ = self.route_rpc(
                host,
                "mail.set_wake_state",
                json!({
                    "mail_id": mid,
                    "state": state,
                    "mode": mode,
                    "error": error,
                }),
            );
        }
    }

    fn mark_wake_delivered_tag(
        self: &Arc<Self>,
        host: &str,
        mail_id: Option<&str>,
        tag: &str,
        ack: bool,
        chat_id: Option<&str>,
    ) {
        let Some(mid) = mail_id else { return };
        if self.is_local_target(host) {
            let _ = self.engine.db.mark_mail_delivered(mid, tag, ack);
            if let Some(cid) = chat_id.map(str::trim).filter(|s| !s.is_empty()) {
                let _ = self
                    .engine
                    .db
                    .set_mails_to_chat_id_if_null(&[mid.to_string()], cid);
            }
        } else {
            let _ = self.route_rpc(
                host,
                "mail.mark_delivered",
                json!({
                    "mail_id": mid,
                    "delivery_tag": tag,
                    "ack": ack,
                    "chat_id": chat_id,
                }),
            );
        }
    }

    fn mark_wake_delivered(
        self: &Arc<Self>,
        host: &str,
        mail_id: Option<&str>,
        pane_id: u64,
        ack: bool,
        chat_id: Option<&str>,
    ) {
        self.mark_wake_delivered_tag(host, mail_id, &format!("pane:{pane_id}"), ack, chat_id);
    }

    fn fetch_passive_notes_excluding(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        exclude_mail_ids: &[String],
    ) -> Vec<MailMessageSummary> {
        let canonical = self.canonical_host_name(host);
        let to_addr = format!("bot:{canonical}/{bot_slug}");
        let alias_addr = format!("bot:local/{bot_slug}");
        let list: Vec<MailMessageSummary> = if self.is_local_target(&canonical) {
            let notes = self
                .engine
                .db
                .list_unacked_passive_notes(&to_addr, &alias_addr, 5)
                .unwrap_or_default();
            if self.engine.db.get_bot_by_slug(bot_slug).ok().flatten().is_some() {
                let home = self.engine.paths.bot_home(bot_slug);
                for m in &notes {
                    let _ = crate::headless::write_mail_file(&home, m);
                }
            }
            notes
        } else {
            self.route_rpc(
                &canonical,
                "mail.passive_notes",
                json!({ "to_addr": to_addr, "limit": 5 }),
            )
            .ok()
            .and_then(|v| v.get("messages").cloned())
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
        };
        list.into_iter()
            .filter(|m| !exclude_mail_ids.iter().any(|id| id == &m.id))
            .collect()
    }

    fn build_wake_prompt_with_passive(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        base_prompt: &str,
        exclude_mail_ids: &[String],
    ) -> (String, Vec<String>) {
        let passive = self.fetch_passive_notes_excluding(host, bot_slug, exclude_mail_ids);
        let passive_ids: Vec<String> = passive.iter().map(|m| m.id.clone()).collect();
        let prompt = append_passive_fyi_digest(base_prompt, &passive);
        (prompt, passive_ids)
    }

    fn build_claimed_wake_prompt_with_passive(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        claimed: &[MailMessageSummary],
        bot_ref: &str,
    ) -> (String, Vec<String>) {
        let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();
        let base_prompt = format_wake_envelope(claimed, bot_ref);
        self.build_wake_prompt_with_passive(host, bot_slug, &base_prompt, &claimed_ids)
    }

    fn ack_passive_notes(self: &Arc<Self>, host: &str, mail_ids: &[String], tag: &str) {
        if mail_ids.is_empty() {
            return;
        }
        let canonical = self.canonical_host_name(host);
        if self.is_local_target(&canonical) {
            let _ = self.engine.db.mark_passive_mails_acked(mail_ids, tag);
        } else {
            let _ = self.route_rpc(
                &canonical,
                "mail.mark_passive_acked",
                json!({ "mail_ids": mail_ids, "delivery_tag": tag }),
            );
        }
    }

    fn is_pending_wake_mail(
        self: &Arc<Self>,
        host: &str,
        mail_id: &str,
        mail_summary: Option<&MailMessageSummary>,
    ) -> bool {
        if let Some(m) = mail_summary {
            return m.wake_state.as_deref() == Some("pending");
        }
        if self.is_local_target(host) {
            return self
                .engine
                .db
                .get_mail(mail_id)
                .ok()
                .flatten()
                .is_some_and(|m| m.wake_state.as_deref() == Some("pending"));
        }
        false
    }

    fn claim_pending_wake_mail(
        self: &Arc<Self>,
        host: &str,
        mail_id: &str,
    ) -> Result<bool, String> {
        if self.is_local_target(host) {
            self.engine
                .db
                .claim_pending_wakes(&[mail_id.to_string()])
                .map(|v| !v.is_empty())
        } else {
            let val = self.route_rpc(
                host,
                "mail.claim_wakes",
                json!({ "mail_ids": [mail_id] }),
            )?;
            Ok(val
                .get("messages")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty()))
        }
    }

    fn requeue_wake_mail(self: &Arc<Self>, host: &str, mail_id: &str, error: &str) {
        if self.is_local_target(host) {
            let _ = self.engine.db.requeue_or_fail_wakes(
                &[mail_id.to_string()],
                error,
                MAX_WAKE_ATTEMPTS,
            );
        } else {
            let _ = self.route_rpc(
                host,
                "mail.requeue_wakes",
                json!({
                    "mail_ids": [mail_id],
                    "error": error,
                    "max_attempts": MAX_WAKE_ATTEMPTS,
                }),
            );
        }
    }

    pub fn pending_wake_count(&self, host: &str, bot_slug: &str) -> usize {
        if self.is_local_target(host) {
            let to_addr = format!("bot:{}/{bot_slug}", self.engine.local_host_name());
            return self
                .engine
                .db
                .count_pending_wakes_for_bot(&to_addr)
                .unwrap_or(0);
        }
        0
    }

    fn try_start_headless_turn(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        chat: &BotChatSummary,
        thread_key: &str,
    ) -> Result<(), String> {
        if chat.tern_pane_id.is_some() {
            return Err("gui_attached: chat is bound to a GUI pane".into());
        }
        let eff_agent = BotAgent::from_str_lossy(&chat.agent);
        if !supports_headless(&eff_agent) {
            return Err(format!(
                "headless_unsupported: agent '{}' does not support headless turns",
                eff_agent.as_str()
            ));
        }
        let res = self.route_rpc(
            host,
            "bots.run_headless_turn",
            json!({
                "slug": bot_slug,
                "chat_id": chat.id,
                "thread_key": thread_key,
            }),
        );
        if res.is_ok() {
            if self.is_local_target(host) {
                self.broadcast_snapshot();
            } else {
                let h = Arc::clone(self);
                let canonical_host = self.canonical_host_name(host);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(350));
                    let _ = h.sync_remote_host(&canonical_host);
                    h.broadcast_snapshot();
                });
            }
        }
        res.map(|_| ())
    }

    pub fn deliver_bot_wake(self: &Arc<Self>, req: WakeRequest) -> WakeDeliveryReceipt {
        let effective_mode = if req.policy == WakePolicy::NudgeIfOpen {
            WakeMode::NudgeIfOpen
        } else {
            req.wake_mode
        };
        let thread_key = req
            .thread_key
            .as_deref()
            .and_then(sanitize_thread_key)
            .or_else(|| {
                req.mail_summary
                    .as_ref()
                    .and_then(|m| m.thread_key.as_deref())
                    .and_then(sanitize_thread_key)
            })
            .unwrap_or_else(|| {
                derive_thread_key(
                    None,
                    req.mail_summary.as_ref().and_then(|m| m.item_id),
                    &req.msg_type,
                    req.mail_summary
                        .as_ref()
                        .map(|m| m.from_addr.as_str())
                        .unwrap_or(""),
                    None,
                    req.mail_summary
                        .as_ref()
                        .and_then(|m| m.reply_to_id.as_deref()),
                )
            });

        let base_receipt = |status: &str| WakeDeliveryReceipt {
            status: status.to_string(),
            mode: None,
            thread_key: Some(thread_key.clone()),
            chat_id: None,
            pane_id: None,
            provider_session_id: None,
            error: None,
        };

        if req.hop_count > MAX_WAKE_HOPS {
            self.mark_wake_state_in_db(&req.host, req.mail_id.as_deref(), "hop_capped", None, None);
            return base_receipt("hop_capped");
        }
        if self.is_bot_paused(&req.host, &req.bot_slug) {
            self.mark_wake_state_in_db(
                &req.host,
                req.mail_id.as_deref(),
                "skipped_paused",
                None,
                None,
            );
            return base_receipt("skipped_paused");
        }
        if let Some(mid) = req.mail_id.as_deref()
            && self.is_wake_mail_acked(&req.host, mid)
        {
            return base_receipt("skipped_acked");
        }

        let canonical_host = self.canonical_host_name(&req.host);
        let lock_target = req
            .target_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|cid| format!("chat:{cid}"))
            .unwrap_or_else(|| thread_key.clone());
        let lock_key = (
            canonical_host.to_ascii_lowercase(),
            req.bot_slug.to_ascii_lowercase(),
            lock_target.to_ascii_lowercase(),
        );
        let _flush_guard = {
            let mut flushing = self.flushing_threads.lock().unwrap();
            flushing.insert(lock_key.clone()).then_some(FlushGuard {
                set: &self.flushing_threads,
                key: lock_key,
            })
        };
        let needs_claim = req.mail_id.as_deref().is_some_and(|mid| {
            self.is_pending_wake_mail(&canonical_host, mid, req.mail_summary.as_ref())
        });
        let title_hint = req
            .title
            .clone()
            .unwrap_or_else(|| {
                thread_chat_title(
                    &thread_key,
                    req.mail_summary.as_ref().map(|m| m.subject.as_str()),
                )
            });
        let create_if_missing = effective_mode != WakeMode::NudgeIfOpen;
        let (mut chat_opt, is_home_chat) = self.resolve_target_chat_for_wake(
            &canonical_host,
            &req.bot_slug,
            req.target_chat_id.as_deref(),
            &thread_key,
            Some(&title_hint),
            create_if_missing,
        );
        let chat_id = chat_opt.as_ref().map(|c| c.id.clone());
        let provider_sid = chat_opt
            .as_ref()
            .and_then(|c| c.provider_session_id.clone());
        let bot_ref = format!("{canonical_host}/{}", req.bot_slug);
        let wake_text = if let Some(m) = &req.mail_summary {
            let mut m_copy = m.clone();
            if m_copy.thread_key.is_none() {
                m_copy.thread_key = Some(thread_key.clone());
            }
            format_wake_envelope(&[m_copy], &bot_ref)
        } else {
            req.body.clone()
        };

        if let Some((pid, state)) = self.find_live_pane_for_chat(
            &canonical_host,
            &req.bot_slug,
            chat_opt.as_ref(),
            is_home_chat,
        ) {
            match state {
                LivePaneState::Working => {
                    if !req.urgency.wakes_when_working() {
                        let note = format!("queued_busy:pane:{pid}");
                        self.ensure_mail_pending_in_db_with_note(
                            &canonical_host,
                            req.mail_id.as_deref(),
                            effective_mode,
                            Some(&note),
                        );
                        self.mark_bot_dirty_if_remote(&canonical_host, &req.bot_slug);
                        return WakeDeliveryReceipt {
                            status: "queued_busy".into(),
                            mode: Some("queued".into()),
                            thread_key: Some(thread_key),
                            chat_id,
                            pane_id: Some(pid),
                            provider_session_id: provider_sid,
                            error: None,
                        };
                    }
                    self.ensure_mail_pending_in_db(
                        &canonical_host,
                        req.mail_id.as_deref(),
                        effective_mode,
                    );
                    self.notify_mail_change();
                    let is_local = self.is_local_target(&canonical_host);
                    if is_local
                        && let Some(mid) = req.mail_id.as_deref()
                        && let Some(cid) = chat_id.as_deref()
                        && self.has_fresh_omp_mail_listener(&req.bot_slug, cid)
                    {
                        let deadline = Instant::now() + Duration::from_millis(400);
                        while Instant::now() < deadline {
                            if !self.is_pending_wake_mail(&canonical_host, mid, None)
                                || self.is_wake_mail_acked(&canonical_host, mid)
                            {
                                return WakeDeliveryReceipt {
                                    status: "pushed_direct_omp".into(),
                                    mode: Some("omp_extension".into()),
                                    thread_key: Some(thread_key),
                                    chat_id,
                                    pane_id: Some(pid),
                                    provider_session_id: provider_sid,
                                    error: None,
                                };
                            }
                            std::thread::sleep(Duration::from_millis(25));
                        }
                    }
                    if !self.has_bridge_subscriber() {
                        self.mark_bot_dirty_if_remote(&canonical_host, &req.bot_slug);
                        return WakeDeliveryReceipt {
                            status: "queued_no_bridge".into(),
                            mode: Some("queued".into()),
                            thread_key: Some(thread_key),
                            chat_id,
                            pane_id: Some(pid),
                            provider_session_id: provider_sid,
                            error: None,
                        };
                    }
                    let claimed_for_push = if needs_claim
                        && let Some(mid) = req.mail_id.as_deref()
                    {
                        match self.claim_pending_wake_mail(&canonical_host, mid) {
                            Ok(true) => true,
                            Ok(false) => {
                                return WakeDeliveryReceipt {
                                    status: "already_in_flight".into(),
                                    mode: Some("deduped".into()),
                                    thread_key: Some(thread_key),
                                    chat_id,
                                    pane_id: Some(pid),
                                    provider_session_id: provider_sid,
                                    error: None,
                                };
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    };
                    if req.urgency.interrupts_turn() {
                        let _ = self.execute_ui_command(
                            UiCommandOp::InterruptPane { pane_id: pid },
                            Duration::from_secs(3),
                        );
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    let chat_ref = chat_id.as_deref().unwrap_or("");
                    match self.push_bot_turn_with_opts(
                        &req.bot_slug,
                        chat_ref,
                        pid,
                        &wake_text,
                        is_local,
                        req.timeout,
                        true,
                    ) {
                        Ok(()) => {
                            self.mark_wake_delivered(
                                &canonical_host,
                                req.mail_id.as_deref(),
                                pid,
                                req.ack_on_push,
                                chat_id.as_deref(),
                            );
                            return WakeDeliveryReceipt {
                                status: "pushed_while_working".into(),
                                mode: Some("pane_immediate".into()),
                                thread_key: Some(thread_key),
                                chat_id,
                                pane_id: Some(pid),
                                provider_session_id: provider_sid,
                                error: None,
                            };
                        }
                        Err(err) => {
                            if claimed_for_push
                                && let Some(mid) = req.mail_id.as_deref()
                            {
                                self.requeue_wake_mail(&canonical_host, mid, &err);
                            }
                            self.mark_bot_dirty_if_remote(&canonical_host, &req.bot_slug);
                            return WakeDeliveryReceipt {
                                status: "queued_busy_retry".into(),
                                mode: Some("queued".into()),
                                thread_key: Some(thread_key),
                                chat_id,
                                pane_id: Some(pid),
                                provider_session_id: provider_sid,
                                error: Some(err),
                            };
                        }
                    }
                }
                LivePaneState::Waiting => {
                    let note = format!("queued_waiting:pane:{pid}");
                    self.ensure_mail_pending_in_db_with_note(
                        &canonical_host,
                        req.mail_id.as_deref(),
                        effective_mode,
                        Some(&note),
                    );
                    self.mark_bot_dirty_if_remote(&canonical_host, &req.bot_slug);
                    return WakeDeliveryReceipt {
                        status: "queued_waiting".into(),
                        mode: Some("queued".into()),
                        thread_key: Some(thread_key),
                        chat_id,
                        pane_id: Some(pid),
                        provider_session_id: provider_sid,
                        error: None,
                    };
                }
                LivePaneState::Idle => {
                    if !self.has_bridge_subscriber() {
                        self.ensure_mail_pending_in_db(
                            &canonical_host,
                            req.mail_id.as_deref(),
                            effective_mode,
                        );
                        return WakeDeliveryReceipt {
                            status: "queued_no_bridge".into(),
                            mode: Some("queued".into()),
                            thread_key: Some(thread_key),
                            chat_id,
                            pane_id: Some(pid),
                            provider_session_id: provider_sid,
                            error: None,
                        };
                    }
                    let claimed_for_push = if needs_claim
                        && let Some(mid) = req.mail_id.as_deref()
                    {
                        match self.claim_pending_wake_mail(&canonical_host, mid) {
                            Ok(true) => true,
                            Ok(false) => {
                                return WakeDeliveryReceipt {
                                    status: "already_in_flight".into(),
                                    mode: Some("deduped".into()),
                                    thread_key: Some(thread_key),
                                    chat_id,
                                    pane_id: Some(pid),
                                    provider_session_id: provider_sid,
                                    error: None,
                                };
                            }
                            Err(_) => false,
                        }
                    } else {
                        false
                    };
                    let chat_ref = chat_id.as_deref().unwrap_or("");
                    let excl: Vec<String> = req.mail_id.iter().cloned().collect();
                    let (push_text, passive_ids) = if req.ack_on_push {
                        self.build_wake_prompt_with_passive(
                            &canonical_host,
                            &req.bot_slug,
                            &wake_text,
                            &excl,
                        )
                    } else {
                        (wake_text.clone(), Vec::new())
                    };
                    if self
                        .push_bot_turn(
                            &req.bot_slug,
                            chat_ref,
                            pid,
                            &push_text,
                            self.is_local_target(&canonical_host),
                            req.timeout,
                        )
                        .is_ok()
                    {
                        self.mark_wake_delivered(
                            &canonical_host,
                            req.mail_id.as_deref(),
                            pid,
                            req.ack_on_push,
                            chat_id.as_deref(),
                        );
                        self.ack_passive_notes(
                            &canonical_host,
                            &passive_ids,
                            &format!("pane:{pid}"),
                        );
                        return WakeDeliveryReceipt {
                            status: "pushed".into(),
                            mode: Some("pane".into()),
                            thread_key: Some(thread_key),
                            chat_id,
                            pane_id: Some(pid),
                            provider_session_id: provider_sid,
                            error: None,
                        };
                    }
                    if effective_mode == WakeMode::NudgeIfOpen {
                        if claimed_for_push
                            && let Some(mid) = req.mail_id.as_deref()
                        {
                            self.requeue_wake_mail(&canonical_host, mid, "push_to_pane_failed");
                        }
                        return WakeDeliveryReceipt {
                            status: "push_failed".into(),
                            mode: Some("pane".into()),
                            thread_key: Some(thread_key),
                            chat_id,
                            pane_id: Some(pid),
                            provider_session_id: provider_sid,
                            error: Some("push_to_pane_failed".into()),
                        };
                    }
                    if claimed_for_push {
                        // This branch owns the `in_flight` claim from the failed Idle pane push
                        // and intentionally releases it back to `pending` before headless fallback.
                        self.mark_wake_state_in_db(
                            &canonical_host,
                            req.mail_id.as_deref(),
                            "pending",
                            Some(effective_mode.as_str()),
                            None,
                        );
                    }
                }
            }
        } else if effective_mode == WakeMode::NudgeIfOpen {
            return WakeDeliveryReceipt {
                status: "no_open_pane".into(),
                mode: None,
                thread_key: Some(thread_key),
                chat_id,
                pane_id: None,
                provider_session_id: provider_sid,
                error: None,
            };
        }

        // Direct OMP listener protection (even when GUI bridge is detached / pane_id unbound):
        // never spawn a duplicate headless `omp -p` over an actively listening interactive OMP chat,
        // and never steal an immediate mail already claimed by `hub.mail_wait_immediate`.
        if self.is_local_target(&canonical_host) && req.urgency.wakes_when_working() {
            if let Some(mid) = req.mail_id.as_deref()
                && (!self.is_pending_wake_mail(&canonical_host, mid, None)
                    || self.is_wake_mail_acked(&canonical_host, mid))
            {
                return WakeDeliveryReceipt {
                    status: "already_in_flight".into(),
                    mode: Some("omp_extension".into()),
                    thread_key: Some(thread_key),
                    chat_id,
                    pane_id: None,
                    provider_session_id: provider_sid,
                    error: None,
                };
            }
            if let Some(cid) = chat_id.as_deref()
                && self.has_fresh_omp_mail_listener(&req.bot_slug, cid)
            {
                self.notify_mail_change();
                if let Some(mid) = req.mail_id.as_deref() {
                    let deadline = Instant::now() + Duration::from_millis(400);
                    while Instant::now() < deadline {
                        if !self.is_pending_wake_mail(&canonical_host, mid, None)
                            || self.is_wake_mail_acked(&canonical_host, mid)
                        {
                            return WakeDeliveryReceipt {
                                status: "pushed_direct_omp".into(),
                                mode: Some("omp_extension".into()),
                                thread_key: Some(thread_key),
                                chat_id,
                                pane_id: None,
                                provider_session_id: provider_sid,
                                error: None,
                            };
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                return WakeDeliveryReceipt {
                    status: "queued_busy_retry".into(),
                    mode: Some("omp_extension".into()),
                    thread_key: Some(thread_key),
                    chat_id,
                    pane_id: None,
                    provider_session_id: provider_sid,
                    error: None,
                };
            }
        }
        if self.is_local_target(&canonical_host)
            && let Some(cid) = chat_id.as_deref()
            && self.has_fresh_omp_mail_listener(&req.bot_slug, cid)
        {
            self.ensure_mail_pending_in_db_with_note(
                &canonical_host,
                req.mail_id.as_deref(),
                effective_mode,
                Some("queued_busy:omp_listener"),
            );
            return WakeDeliveryReceipt {
                status: "queued_busy".into(),
                mode: Some("omp_extension".into()),
                thread_key: Some(thread_key),
                chat_id,
                pane_id: None,
                provider_session_id: provider_sid,
                error: None,
            };
        }

        if let Some(ref mut chat) = chat_opt
            && let Some(stale_pid) = chat.tern_pane_id
            && self.has_bridge_subscriber()
            && !self.fleet.read().unwrap().hosts.is_empty()
        {
            if self.is_local_target(&canonical_host) {
                let _ = self.engine.db.clear_closed_pane_id(stale_pid);
            } else {
                let _ = self.route_rpc(
                    &canonical_host,
                    "bots.clear_closed_pane",
                    json!({ "pane_id": stale_pid }),
                );
            }
            chat.tern_pane_id = None;
        }

        // Decision A (`headless-first`): try detached headless turn before unfocused GUI open.
        let bot_agent_str = chat_opt
            .as_ref()
            .map(|c| c.agent.clone())
            .unwrap_or_else(|| self.get_bot_agent(&canonical_host, &req.bot_slug));
        let want_headless = effective_mode == WakeMode::Headless
            || (effective_mode == WakeMode::Auto
                && supports_headless(&BotAgent::from_str_lossy(&bot_agent_str)));
        let mut headless_err: Option<String> = None;
        if want_headless
            && let Some(ref chat) = chat_opt
        {
            self.ensure_mail_pending_in_db(
                &canonical_host,
                req.mail_id.as_deref(),
                effective_mode,
            );
            if let Some(mid) = req.mail_id.as_deref() {
                self.backfill_mail_to_chat_id(&canonical_host, &[mid.to_string()], &chat.id);
            }
            match self.try_start_headless_turn(&canonical_host, &req.bot_slug, chat, &thread_key) {
                Ok(()) => {
                    return WakeDeliveryReceipt {
                        status: "headless_started".into(),
                        mode: Some("headless".into()),
                        thread_key: Some(thread_key),
                        chat_id: Some(chat.id.clone()),
                        pane_id: None,
                        provider_session_id: chat.provider_session_id.clone(),
                        error: None,
                    };
                }
                Err(err) => {
                    headless_err = Some(err);
                    if effective_mode == WakeMode::Headless || !self.has_bridge_subscriber() {
                        let has_bridge = self.has_bridge_subscriber();
                        return WakeDeliveryReceipt {
                            status: if has_bridge {
                                "headless_failed"
                            } else {
                                "queued_no_bridge"
                            }
                            .into(),
                            mode: Some(if has_bridge { "headless" } else { "queued" }.into()),
                            thread_key: Some(thread_key),
                            chat_id: Some(chat.id.clone()),
                            pane_id: None,
                            provider_session_id: chat.provider_session_id.clone(),
                            error: headless_err,
                        };
                    }
                }
            }
        }

        if !self.has_bridge_subscriber() {
            self.ensure_mail_pending_in_db(
                &canonical_host,
                req.mail_id.as_deref(),
                effective_mode,
            );
            return WakeDeliveryReceipt {
                status: "queued_no_bridge".into(),
                mode: Some("queued".into()),
                thread_key: Some(thread_key),
                chat_id,
                pane_id: None,
                provider_session_id: provider_sid,
                error: headless_err,
            };
        }

        // GUI AutoOpen fallback (explicit `--wake-mode gui`, unsupported agent, or headless unavailable).
        let claimed_for_gui = if needs_claim
            && let Some(mid) = req.mail_id.as_deref()
        {
            match self.claim_pending_wake_mail(&canonical_host, mid) {
                Ok(true) => true,
                Ok(false) => {
                    return WakeDeliveryReceipt {
                        status: "already_in_flight".into(),
                        mode: Some("deduped".into()),
                        thread_key: Some(thread_key),
                        chat_id,
                        pane_id: None,
                        provider_session_id: provider_sid,
                        error: None,
                    };
                }
                Err(_) => false,
            }
        } else {
            false
        };
        let excl_open: Vec<String> = req.mail_id.iter().cloned().collect();
        let (open_text, passive_open_ids) = if req.ack_on_push {
            self.build_wake_prompt_with_passive(
                &canonical_host,
                &req.bot_slug,
                &wake_text,
                &excl_open,
            )
        } else {
            (wake_text.clone(), Vec::new())
        };
        let prep_val = match self.route_rpc(
            &canonical_host,
            "bots.prepare_open_chat",
            json!({
                "slug": req.bot_slug,
                "chat_id": chat_id,
                "new_chat": false,
                "title": title_hint,
                "initial_prompt": open_text,
                "focus": false,
            }),
        ) {
            Ok(v) => v,
            Err(err) => {
                if claimed_for_gui
                    && let Some(mid) = req.mail_id.as_deref()
                {
                    self.requeue_wake_mail(&canonical_host, mid, &err);
                }
                return WakeDeliveryReceipt {
                    status: "open_failed".into(),
                    mode: Some("gui_open".into()),
                    thread_key: Some(thread_key),
                    chat_id,
                    pane_id: None,
                    provider_session_id: provider_sid,
                    error: Some(err),
                };
            }
        };
        let Ok(mut prep) = serde_json::from_value::<OpenChatPrepared>(prep_val) else {
            let err = "decode_open_chat_failed".to_string();
            if claimed_for_gui
                && let Some(mid) = req.mail_id.as_deref()
            {
                self.requeue_wake_mail(&canonical_host, mid, &err);
            }
            return WakeDeliveryReceipt {
                status: "open_failed".into(),
                mode: Some("gui_open".into()),
                thread_key: Some(thread_key),
                chat_id,
                pane_id: None,
                provider_session_id: provider_sid,
                error: Some(err),
            };
        };
        let opened_chat_id = prep.chat.id.clone();
        let opened_sid = prep.chat.provider_session_id.clone();
        if let UiCommandOp::OpenBotChat {
            existing_pane_id,
            focus,
            ..
        } = &mut prep.op
        {
            *existing_pane_id = None;
            *focus = false;
        }
        match self.dispatch_prepared_chat(&canonical_host, prep) {
            Ok(pid_opt) => {
                let tag = pid_opt
                    .map(|p| format!("pane:{p}"))
                    .unwrap_or_else(|| "gui_open".into());
                self.mark_wake_delivered_tag(
                    &canonical_host,
                    req.mail_id.as_deref(),
                    &tag,
                    req.ack_on_push,
                    Some(&opened_chat_id),
                );
                self.ack_passive_notes(&canonical_host, &passive_open_ids, &tag);
                WakeDeliveryReceipt {
                    status: "opened".into(),
                    mode: Some("gui_open".into()),
                    thread_key: Some(thread_key),
                    chat_id: Some(opened_chat_id),
                    pane_id: pid_opt,
                    provider_session_id: opened_sid,
                    error: None,
                }
            }
            Err(err) => {
                if claimed_for_gui
                    && let Some(mid) = req.mail_id.as_deref()
                {
                    self.requeue_wake_mail(&canonical_host, mid, &err);
                }
                WakeDeliveryReceipt {
                    status: "open_failed".into(),
                    mode: Some("gui_open".into()),
                    thread_key: Some(thread_key),
                    chat_id: Some(opened_chat_id),
                    pane_id: None,
                    provider_session_id: opened_sid,
                    error: Some(err),
                }
            }
        }
    }

    pub fn recover_stale_wakes(&self) -> usize {
        let cutoff = now_unix_ms() - STALE_IN_FLIGHT_MS;
        let slugs: Vec<String> = self
            .engine
            .db
            .list_bot_records()
            .unwrap_or_default()
            .into_iter()
            .map(|b| b.slug)
            .collect();
        let active_chat_ids =
            crate::headless::list_active_headless_chat_ids(&self.engine.paths, &slugs);
        self.engine
            .db
            .recover_stale_in_flight_wakes(cutoff, MAX_WAKE_ATTEMPTS, &active_chat_ids)
            .unwrap_or(0)
    }

    pub fn recover_and_flush_pending_wakes(self: &Arc<Self>) {
        let _ = self.recover_stale_wakes();
        self.flush_pending_wakes();
    }

    fn has_remote_route(&self, host: &str) -> bool {
        if self
            .transports
            .lock()
            .unwrap()
            .contains_key(&cache_key(host))
        {
            return true;
        }
        self.engine
            .db
            .get_remote_host(host)
            .ok()
            .flatten()
            .is_some_and(|r| r.enabled)
    }

    fn is_remote_host_explicitly_disabled(&self, host: &str) -> bool {
        self.engine
            .db
            .get_remote_host(host)
            .ok()
            .flatten()
            .is_some_and(|r| !r.enabled)
    }

    pub fn flush_pending_wakes(self: &Arc<Self>) {
        let wake_group_key = |m: &MailMessageSummary| -> String {
            if let Some(cid) = m
                .to_chat_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("chat:{cid}")
            } else {
                m.thread_key.clone().unwrap_or_else(|| "home".to_string())
            }
        };
        // Group DB-backed pending wakes by (host, bot_slug, group_key).
        let local_host = self.engine.local_host_name();
        let mut grouped: HashMap<(String, String, String), Vec<MailMessageSummary>> =
            HashMap::new();

        if let Ok(local_rows) =
            self.engine
                .db
                .list_pending_wakes(None, None, MAX_WAKE_ATTEMPTS, 100)
        {
            for m in local_rows {
                if let Some(rest) = m.to_addr.strip_prefix("bot:") {
                    let (raw_h, slug) = rest.split_once('/').unwrap_or((local_host.as_str(), rest));
                    let dest_host = self.canonical_host_name(raw_h);
                    if !self.is_local_target(&dest_host) {
                        if !self.has_remote_route(&dest_host) {
                            // Leave untouched in local SQLite outbox so upstream Hub relays via serve-stdio.
                            continue;
                        }
                        let Ok(claimed) = self.engine.db.claim_pending_wakes(&[m.id.clone()])
                        else {
                            continue;
                        };
                        if claimed.is_empty() {
                            continue;
                        }
                        let relay_only = m.wake_mode.as_deref() == Some("relay_only");
                        let fwd = json!({
                            "from": m.from_addr,
                            "from_chat_id": m.from_chat_id,
                            "to": m.to_addr,
                            "to_chat_id": m.to_chat_id,
                            "msg_type": m.msg_type,
                            "subject": m.subject,
                            "body": m.body,
                            "reply_to_id": m.reply_to_id,
                            "thread_key": m.thread_key,
                            "item_id": m.item_id,
                            "urgency": m.parsed_urgency().as_str(),
                            "wake_state": if relay_only { Value::Null } else { json!("pending") },
                            "wake_mode": if relay_only {
                                Value::Null
                            } else {
                                json!(m.wake_mode.as_deref().unwrap_or("auto"))
                            },
                        });
                        match self.route_rpc(&dest_host, "mail.send", fwd) {
                            Ok(fv) => {
                                let _ = self.engine.db.mark_wakes_delivered(
                                    &[m.id.clone()],
                                    &format!("relay:{dest_host}"),
                                    true,
                                );
                                if !relay_only
                                    && let Some(fm) = fv.get("mail").and_then(|mv| {
                                        serde_json::from_value::<MailMessageSummary>(mv.clone()).ok()
                                    })
                                {
                                    let gk = wake_group_key(&fm);
                                    grouped
                                        .entry((dest_host, slug.to_string(), gk))
                                        .or_default()
                                        .push(fm);
                                }
                            }
                            Err(err) => {
                                let _ = self.engine.db.requeue_or_fail_wakes(
                                    &[m.id.clone()],
                                    &err,
                                    MAX_WAKE_ATTEMPTS,
                                );
                            }
                        }
                        continue;
                    }
                    let gk = wake_group_key(&m);
                    grouped
                        .entry((dest_host, slug.to_string(), gk))
                        .or_default()
                        .push(m);
                }
            }
        }

        let remote_targets: Vec<(String, String)> = {
            let map = self.dirty_wake_targets.lock().unwrap();
            map.iter().cloned().collect()
        };
        let mut remote_seen_hosts: HashSet<String> = HashSet::new();
        for (r_host, r_slug) in &remote_targets {
            if self.is_local_target(r_host) {
                continue;
            }
            if r_slug.is_empty() && !remote_seen_hosts.insert(r_host.to_ascii_lowercase()) {
                continue;
            }
            let params = if r_slug.is_empty() {
                json!({ "max_attempts": MAX_WAKE_ATTEMPTS, "limit": 50 })
            } else {
                json!({ "bot_slug": r_slug, "max_attempts": MAX_WAKE_ATTEMPTS, "limit": 50 })
            };
            if let Ok(val) = self.route_rpc(r_host, "mail.pending_wakes", params)
                && let Some(rows) = val
                    .get("messages")
                    .and_then(|v| serde_json::from_value::<Vec<MailMessageSummary>>(v.clone()).ok())
            {
                if rows.is_empty() {
                    self.dirty_wake_targets
                        .lock()
                        .unwrap()
                        .remove(&(r_host.clone(), r_slug.clone()));
                } else {
                    for m in rows {
                        if let Some(rest) = m.to_addr.strip_prefix("bot:") {
                            let (raw_dest_host, slug) =
                                rest.split_once('/').unwrap_or((r_host.as_str(), rest));
                            let dest_host = self.canonical_host_name(raw_dest_host);
                            if !dest_host.eq_ignore_ascii_case(r_host) {
                                let claimed = self
                                    .route_rpc(
                                        r_host,
                                        "mail.claim_wakes",
                                        json!({ "mail_ids": [m.id] }),
                                    )
                                    .ok()
                                    .and_then(|v| {
                                        v.get("messages")
                                            .and_then(Value::as_array)
                                            .map(|a| !a.is_empty())
                                    })
                                    .unwrap_or(false);
                                if !claimed {
                                    continue;
                                }
                                let relay_only = m.wake_mode.as_deref() == Some("relay_only");
                                let fwd = json!({
                                    "from": m.from_addr,
                                    "from_chat_id": m.from_chat_id,
                                    "to": m.to_addr,
                                    "to_chat_id": m.to_chat_id,
                                    "msg_type": m.msg_type,
                                    "subject": m.subject,
                                    "body": m.body,
                                    "reply_to_id": m.reply_to_id,
                                    "thread_key": m.thread_key,
                                    "item_id": m.item_id,
                                    "urgency": m.parsed_urgency().as_str(),
                                    "wake_state": if relay_only { Value::Null } else { json!("pending") },
                                    "wake_mode": if relay_only {
                                        Value::Null
                                    } else {
                                        json!(m.wake_mode.as_deref().unwrap_or("auto"))
                                    },
                                });
                                match self.route_rpc(&dest_host, "mail.send", fwd) {
                                    Ok(fv) => {
                                        let _ = self.route_rpc(
                                            r_host,
                                            "mail.mark_wakes_delivered",
                                            json!({
                                                "mail_ids": [m.id],
                                                "delivery_tag": format!("relay:{dest_host}"),
                                                "ack": true,
                                            }),
                                        );
                                        if self.is_local_target(&dest_host) {
                                            self.notify_mail_change();
                                        }
                                        if !relay_only
                                            && let Some(fm) = fv.get("mail").and_then(|mv| {
                                                serde_json::from_value::<MailMessageSummary>(
                                                    mv.clone(),
                                                )
                                                .ok()
                                            })
                                        {
                                            let gk = wake_group_key(&fm);
                                            grouped
                                                .entry((dest_host, slug.to_string(), gk))
                                                .or_default()
                                                .push(fm);
                                        }
                                    }
                                    Err(err) => {
                                        let _ = self.route_rpc(
                                            r_host,
                                            "mail.requeue_wakes",
                                            json!({
                                                "mail_ids": [m.id],
                                                "error": err,
                                                "max_attempts": MAX_WAKE_ATTEMPTS,
                                            }),
                                        );
                                    }
                                }
                                continue;
                            }
                            let gk = wake_group_key(&m);
                            grouped
                                .entry((r_host.clone(), slug.to_string(), gk))
                                .or_default()
                                .push(m);
                        }
                    }
                }
            }
        }

        for ((host, bot_slug, group_key), mails) in grouped {
            if mails.is_empty() {
                continue;
            }
            let lock_key = (
                host.to_ascii_lowercase(),
                bot_slug.to_ascii_lowercase(),
                group_key.to_ascii_lowercase(),
            );
            {
                let mut flushing = self.flushing_threads.lock().unwrap();
                if !flushing.insert(lock_key.clone()) {
                    continue;
                }
            }
            let _guard = FlushGuard {
                set: &self.flushing_threads,
                key: lock_key,
            };

            if self.is_bot_paused(&host, &bot_slug) {
                for m in &mails {
                    self.mark_wake_state_in_db(&host, Some(&m.id), "skipped_paused", None, None);
                }
                continue;
            }

            let target_chat_id = group_key
                .strip_prefix("chat:")
                .or_else(|| mails.iter().find_map(|m| m.to_chat_id.as_deref()));
            let thread_key = if group_key.starts_with("chat:") {
                mails[0]
                    .thread_key
                    .clone()
                    .unwrap_or_else(|| "home".to_string())
            } else {
                group_key.clone()
            };
            let title_hint = thread_chat_title(&thread_key, Some(&mails[0].subject));
            let (mut chat_opt, is_home_chat) = self.resolve_target_chat_for_wake(
                &host,
                &bot_slug,
                target_chat_id,
                &thread_key,
                Some(&title_hint),
                true,
            );
            let live_pane = self.find_live_pane_for_chat(
                &host,
                &bot_slug,
                chat_opt.as_ref(),
                is_home_chat,
            );
            let wake_mode = mails
                .iter()
                .find_map(|m| m.wake_mode.as_deref())
                .map(WakeMode::from_str_lossy)
                .unwrap_or(WakeMode::Auto);
            let bot_ref = format!("{host}/{bot_slug}");
            let ids: Vec<String> = mails.iter().map(|m| m.id.clone()).collect();
            let is_local = self.is_local_target(&host);

            match live_pane {
                Some((pid, LivePaneState::Waiting)) => {
                    // NEVER hijack waiting_input dialogs regardless of urgency.
                    let note = format!("queued_waiting:pane:{pid}");
                    for m in &mails {
                        if m.wake_error.as_deref() != Some(note.as_str()) {
                            self.ensure_mail_pending_in_db_with_note(
                                &host,
                                Some(&m.id),
                                wake_mode,
                                Some(&note),
                            );
                        }
                    }
                    continue;
                }
                Some((pid, LivePaneState::Working)) => {
                    let urgent: Vec<MailMessageSummary> = mails
                        .iter()
                        .filter(|m| m.parsed_urgency().wakes_when_working())
                        .cloned()
                        .collect();
                    if urgent.is_empty() {
                        let note = format!("queued_busy:pane:{pid}");
                        for m in &mails {
                            if m.wake_error.as_deref() != Some(note.as_str()) {
                                self.ensure_mail_pending_in_db_with_note(
                                    &host,
                                    Some(&m.id),
                                    wake_mode,
                                    Some(&note),
                                );
                            }
                        }
                        continue;
                    }
                    let chat_ref = chat_opt.as_ref().map(|c| c.id.as_str()).unwrap_or("");
                    if is_local
                        && !chat_ref.is_empty()
                        && self.has_fresh_omp_mail_listener(&bot_slug, chat_ref)
                    {
                        self.notify_mail_change();
                        continue;
                    }
                    if !self.has_bridge_subscriber() {
                        continue;
                    }
                    let urgent_ids: Vec<String> = urgent.iter().map(|m| m.id.clone()).collect();
                    let claimed = if is_local {
                        self.engine
                            .db
                            .claim_pending_wakes(&urgent_ids)
                            .unwrap_or_default()
                    } else {
                        self.route_rpc(&host, "mail.claim_wakes", json!({ "mail_ids": urgent_ids }))
                            .ok()
                            .and_then(|v| {
                                serde_json::from_value::<Vec<MailMessageSummary>>(
                                    v.get("messages")?.clone(),
                                )
                                .ok()
                            })
                            .unwrap_or_default()
                    };
                    if claimed.is_empty() {
                        continue;
                    }
                    if claimed.iter().any(|m| m.parsed_urgency().interrupts_turn()) {
                        let _ = self.execute_ui_command(
                            UiCommandOp::InterruptPane { pane_id: pid },
                            Duration::from_secs(3),
                        );
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();
                    let body = format_immediate_wake_envelope(&claimed, &bot_ref);
                    let ack = claimed.iter().all(|m| m.msg_type != "worker_done");
                    if self
                        .push_bot_turn_with_opts(
                            &bot_slug,
                            chat_ref,
                            pid,
                            &body,
                            is_local,
                            Duration::from_secs(6),
                            true,
                        )
                        .is_ok()
                    {
                        let tag = format!("pane:{pid}");
                        if is_local {
                            let _ = self
                                .engine
                                .db
                                .mark_wakes_delivered(&claimed_ids, &tag, ack);
                            if !chat_ref.is_empty() {
                                let _ = self
                                    .engine
                                    .db
                                    .set_mails_to_chat_id_if_null(&claimed_ids, chat_ref);
                            }
                        } else {
                            let _ = self.route_rpc(
                                &host,
                                "mail.mark_wakes_delivered",
                                json!({
                                    "mail_ids": claimed_ids,
                                    "delivery_tag": tag,
                                    "ack": ack,
                                    "chat_id": (!chat_ref.is_empty()).then_some(chat_ref),
                                }),
                            );
                        }
                    } else if is_local {
                        let _ = self.engine.db.requeue_or_fail_wakes(
                            &claimed_ids,
                            "push_while_working_failed",
                            MAX_WAKE_ATTEMPTS,
                        );
                    } else {
                        let _ = self.route_rpc(
                            &host,
                            "mail.requeue_wakes",
                            json!({
                                "mail_ids": claimed_ids,
                                "error": "push_while_working_failed",
                                "max_attempts": MAX_WAKE_ATTEMPTS,
                            }),
                        );
                    }
                }
                Some((pid, LivePaneState::Idle)) => {
                    if !self.has_bridge_subscriber() {
                        continue;
                    }
                    let claimed = if is_local {
                        self.engine.db.claim_pending_wakes(&ids).unwrap_or_default()
                    } else {
                        self.route_rpc(&host, "mail.claim_wakes", json!({ "mail_ids": ids }))
                            .ok()
                            .and_then(|v| {
                                serde_json::from_value::<Vec<MailMessageSummary>>(
                                    v.get("messages")?.clone(),
                                )
                                .ok()
                            })
                            .unwrap_or_default()
                    };
                    if claimed.is_empty() {
                        continue;
                    }
                    let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();
                    let (body, passive_ids) = self.build_claimed_wake_prompt_with_passive(
                        &host,
                        &bot_slug,
                        &claimed,
                        &bot_ref,
                    );
                    let chat_ref = chat_opt
                        .as_ref()
                        .map(|c| c.id.as_str())
                        .unwrap_or("");
                    let ack = claimed.iter().all(|m| m.msg_type != "worker_done");
                    if self
                        .push_bot_turn(
                            &bot_slug,
                            chat_ref,
                            pid,
                            &body,
                            is_local,
                            Duration::from_secs(6),
                        )
                        .is_ok()
                    {
                        let tag = format!("pane:{pid}");
                        if is_local {
                            let _ = self
                                .engine
                                .db
                                .mark_wakes_delivered(&claimed_ids, &tag, ack);
                            if !chat_ref.is_empty() {
                                let _ = self
                                    .engine
                                    .db
                                    .set_mails_to_chat_id_if_null(&claimed_ids, chat_ref);
                            }
                        } else {
                            let _ = self.route_rpc(
                                &host,
                                "mail.mark_wakes_delivered",
                                json!({
                                    "mail_ids": claimed_ids,
                                    "delivery_tag": tag,
                                    "ack": ack,
                                    "chat_id": (!chat_ref.is_empty()).then_some(chat_ref),
                                }),
                            );
                        }
                        self.ack_passive_notes(&host, &passive_ids, &tag);
                    } else if is_local {
                        let _ = self.engine.db.requeue_or_fail_wakes(
                            &claimed_ids,
                            "push_to_pane_failed",
                            MAX_WAKE_ATTEMPTS,
                        );
                    } else {
                        let _ = self.route_rpc(
                            &host,
                            "mail.requeue_wakes",
                            json!({
                                "mail_ids": claimed_ids,
                                "error": "push_to_pane_failed",
                                "max_attempts": MAX_WAKE_ATTEMPTS,
                            }),
                        );
                    }
                }
                None => {
                    // Never spawn headless over an actively connected interactive OMP mail listener.
                    let chat_ref = chat_opt.as_ref().map(|c| c.id.as_str()).unwrap_or("");
                    if is_local
                        && !chat_ref.is_empty()
                        && self.has_fresh_omp_mail_listener(&bot_slug, chat_ref)
                    {
                        if mails.iter().any(|m| m.parsed_urgency().wakes_when_working()) {
                            self.notify_mail_change();
                        } else {
                            let note = "queued_busy:omp_listener";
                            for m in &mails {
                                if m.wake_error.as_deref() != Some(note) {
                                    self.ensure_mail_pending_in_db_with_note(
                                        &host,
                                        Some(&m.id),
                                        wake_mode,
                                        Some(note),
                                    );
                                }
                            }
                        }
                        continue;
                    }
                    // Pane closed while wakes were queued! Recover instead of stranding forever.
                    if wake_mode == WakeMode::NudgeIfOpen {
                        continue;
                    }
                    if let Some(ref mut chat) = chat_opt
                        && let Some(stale_pid) = chat.tern_pane_id
                    {
                        if !self.has_bridge_subscriber() {
                            // Remote daemon has no live fleet view; leave GUI-bound chats for the GUI Hub.
                            continue;
                        }
                        let fleet_populated = !self.fleet.read().unwrap().hosts.is_empty();
                        if !fleet_populated {
                            continue;
                        }
                        if is_local {
                            let _ = self.engine.db.clear_closed_pane_id(stale_pid);
                        } else {
                            let _ = self.route_rpc(
                                &host,
                                "bots.clear_closed_pane",
                                json!({ "pane_id": stale_pid }),
                            );
                        }
                        chat.tern_pane_id = None;
                    }
                    let bot_agent_str = chat_opt
                        .as_ref()
                        .map(|c| c.agent.clone())
                        .unwrap_or_else(|| self.get_bot_agent(&host, &bot_slug));
                    let want_headless = wake_mode == WakeMode::Headless
                        || (wake_mode == WakeMode::Auto
                            && supports_headless(&BotAgent::from_str_lossy(&bot_agent_str)));
                    if want_headless
                        && let Some(ref chat) = chat_opt
                    {
                        self.backfill_mail_to_chat_id(&host, &ids, &chat.id);
                        if self
                            .try_start_headless_turn(&host, &bot_slug, chat, &thread_key)
                            .is_ok()
                        {
                            continue;
                        }
                    }
                    if !self.has_bridge_subscriber() {
                        continue;
                    }
                    let claimed = if is_local {
                        self.engine.db.claim_pending_wakes(&ids).unwrap_or_default()
                    } else {
                        self.route_rpc(&host, "mail.claim_wakes", json!({ "mail_ids": ids }))
                            .ok()
                            .and_then(|v| {
                                serde_json::from_value::<Vec<MailMessageSummary>>(
                                    v.get("messages")?.clone(),
                                )
                                .ok()
                            })
                            .unwrap_or_default()
                    };
                    if claimed.is_empty() {
                        continue;
                    }
                    let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();
                    let (body, passive_open_ids) = self.build_claimed_wake_prompt_with_passive(
                        &host,
                        &bot_slug,
                        &claimed,
                        &bot_ref,
                    );
                    let ack = claimed.iter().all(|m| m.msg_type != "worker_done");
                    let prep_res = self
                        .route_rpc(
                            &host,
                            "bots.prepare_open_chat",
                            json!({
                                "slug": bot_slug,
                                "chat_id": chat_opt.as_ref().map(|c| c.id.as_str()),
                                "new_chat": false,
                                "title": title_hint,
                                "initial_prompt": body,
                                "focus": false,
                            }),
                        )
                        .and_then(|v| {
                            serde_json::from_value::<OpenChatPrepared>(v)
                                .map_err(|e| format!("decode open chat: {e}"))
                        });
                    match prep_res {
                        Ok(mut prep) => {
                            if let UiCommandOp::OpenBotChat {
                                existing_pane_id,
                                focus,
                                ..
                            } = &mut prep.op
                            {
                                *existing_pane_id = None;
                                *focus = false;
                            }
                            match self.dispatch_prepared_chat(&host, prep) {
                                Ok(pid_opt) => {
                                    let tag = pid_opt
                                        .map(|p| format!("pane:{p}"))
                                        .unwrap_or_else(|| "gui_open".into());
                                    let opened_cid = chat_opt.as_ref().map(|c| c.id.as_str());
                                    if is_local {
                                        let _ = self
                                            .engine
                                            .db
                                            .mark_wakes_delivered(&claimed_ids, &tag, ack);
                                        if let Some(cid) = opened_cid {
                                            let _ = self
                                                .engine
                                                .db
                                                .set_mails_to_chat_id_if_null(&claimed_ids, cid);
                                        }
                                    } else {
                                        let _ = self.route_rpc(
                                            &host,
                                            "mail.mark_wakes_delivered",
                                            json!({
                                                "mail_ids": claimed_ids,
                                                "delivery_tag": tag,
                                                "ack": ack,
                                                "chat_id": opened_cid,
                                            }),
                                        );
                                    }
                                    self.ack_passive_notes(&host, &passive_open_ids, &tag);
                                }
                                Err(err) => {
                                    if is_local {
                                        let _ = self.engine.db.requeue_or_fail_wakes(
                                            &claimed_ids,
                                            &err,
                                            MAX_WAKE_ATTEMPTS,
                                        );
                                    } else {
                                        let _ = self.route_rpc(
                                            &host,
                                            "mail.requeue_wakes",
                                            json!({
                                                "mail_ids": claimed_ids,
                                                "error": err,
                                                "max_attempts": MAX_WAKE_ATTEMPTS,
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            if is_local {
                                let _ = self.engine.db.requeue_or_fail_wakes(
                                    &claimed_ids,
                                    &err,
                                    MAX_WAKE_ATTEMPTS,
                                );
                            } else {
                                let _ = self.route_rpc(
                                    &host,
                                    "mail.requeue_wakes",
                                    json!({
                                        "mail_ids": claimed_ids,
                                        "error": err,
                                        "max_attempts": MAX_WAKE_ATTEMPTS,
                                    }),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn canonical_host_name(&self, host: &str) -> String {
        let trimmed = host.trim();
        if self.is_local_target(trimmed) {
            let fleet = self.fleet.read().unwrap();
            if let Some(lh) = fleet
                .hosts
                .iter()
                .find(|h| h.kind == "local" && !h.name.trim().is_empty())
            {
                return lh.name.clone();
            }
            return self.engine.local_host_name();
        }
        {
            let fleet = self.fleet.read().unwrap();
            if let Some(fh) = fleet
                .hosts
                .iter()
                .find(|h| h.name.eq_ignore_ascii_case(trimmed))
            {
                return fh.name.clone();
            }
        }
        if let Ok(Some(rec)) = self.engine.db.get_remote_host(trimmed) {
            return rec.name;
        }
        trimmed.to_string()
    }

    pub fn register_transport(&self, host_name: impl Into<String>, transport: Arc<dyn HostTransport>) {
        let name = host_name.into();
        self.transports
            .lock()
            .unwrap()
            .insert(cache_key(&name), transport);
    }

    pub fn invalidate_remote_transport(&self, host_name: &str) {
        let key = cache_key(host_name);
        self.transports.lock().unwrap().remove(&key);
    }

    pub fn mark_remote_cache_ready(
        &self,
        host_name: &str,
        build_id: &str,
        plugin_version: Option<&str>,
    ) {
        let canonical = self.canonical_host_name(host_name);
        let key = cache_key(&canonical);
        let mut cache = self.remote_cache.write().unwrap();
        let entry = cache
            .entry(key)
            .or_insert_with(|| RemoteHostCache {
                host_name: canonical.clone(),
                ..Default::default()
            });
        entry.host_name = canonical;
        entry.online = true;
        entry.daemon_version = Some(build_id.to_string());
        if let Some(pv) = plugin_version {
            entry.installed_plugin_version = Some(pv.to_string());
        }
        entry.last_error = None;
        entry.synced_at = now_unix_ms();
    }

    pub fn clear_remote_cache_online(&self, host_name: &str, err: Option<String>) {
        let key = cache_key(host_name);
        let mut cache = self.remote_cache.write().unwrap();
        if let Some(entry) = cache.get_mut(&key) {
            entry.online = false;
            entry.last_error = err;
        }
    }

    pub fn clear_remote_cache_disabled(&self, host_name: &str) {
        let key = cache_key(host_name);
        let mut cache = self.remote_cache.write().unwrap();
        if let Some(entry) = cache.get_mut(&key) {
            entry.online = false;
            entry.last_error = None;
            entry.synced_at = 0;
            entry.bots.clear();
            entry.items.clear();
            entry.automations.clear();
            entry.pending_wakes.clear();
            entry.rev = None;
        }
    }

    pub fn fleet_snapshot(&self) -> FleetSnapshot {
        self.fleet.read().unwrap().clone()
    }

    pub fn is_local_target(&self, host: &str) -> bool {
        let trimmed = host.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("local") {
            return true;
        }
        if trimmed.eq_ignore_ascii_case(&self.engine.local_host_name()) {
            return true;
        }
        let fleet = self.fleet.read().unwrap();
        fleet
            .hosts
            .iter()
            .any(|h| h.kind == "local" && h.name.eq_ignore_ascii_case(trimmed))
    }

    pub fn apply_fleet_snapshot(self: &Arc<Self>, snap: FleetSnapshot) {
        for h in &snap.hosts {
            if h.kind == "local" && !h.name.trim().is_empty() {
                self.engine.set_local_host_name(&h.name);
            } else if h.kind == "remote" {
                let kind = classify_host_transport(h);
                let persist_key = RemoteHostPersistKey {
                    address: h.address.clone(),
                    tern_host_id: Some(h.id),
                    transport: kind,
                    state: h.state.clone(),
                };
                let hkey = cache_key(&h.name);
                let changed = {
                    let mut last = self.last_persisted_remotes.lock().unwrap();
                    if last.get(&hkey) == Some(&persist_key) {
                        false
                    } else {
                        last.insert(hkey.clone(), persist_key);
                        true
                    }
                };
                if changed {
                    let _ = self.engine.db.upsert_remote_host(
                        &h.name,
                        h.address.as_deref(),
                        Some(h.id),
                        kind,
                        &h.state,
                    );
                }
                let mut cache = self.remote_cache.write().unwrap();
                let entry = cache.entry(hkey).or_insert_with(|| RemoteHostCache {
                    host_name: h.name.clone(),
                    ..Default::default()
                });
                entry.host_name = h.name.clone();
                entry.address = h.address.clone();
                entry.transport = kind;
                entry.rtt_ms = h.rtt_ms;
                if h.state != "connected" {
                    entry.online = false;
                }
            }
        }
        let mut live_ids: HashSet<u64> = HashSet::new();
        let mut session_updates: Vec<(String, u64, String)> = Vec::new();
        for s in &snap.sessions {
            let sess_host = s.host_name.clone();
            for t in &s.tabs {
                for p in &t.panes {
                    live_ids.insert(p.id);
                    if let Some(sid) = p
                        .provider_session_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| v.len() >= 8)
                    {
                        let changed = {
                            let last = self.last_persisted_chat_sessions.lock().unwrap();
                            last.get(&p.id).map(String::as_str) != Some(sid)
                        };
                        if changed {
                            session_updates.push((sess_host.clone(), p.id, sid.to_string()));
                        }
                    }
                }
            }
        }
        *self.fleet.write().unwrap() = snap;
        {
            let mut cs = self.last_persisted_chat_sessions.lock().unwrap();
            cs.retain(|pid, _| live_ids.contains(pid));
        }
        for (sess_host, pid, sid) in session_updates {
            if self.is_local_target(&sess_host) {
                if let Ok(Some(chat)) = self.engine.db.get_chat_by_pane(pid) {
                    if chat.provider_session_id.as_deref() != Some(sid.as_str()) {
                        let _ = self
                            .engine
                            .db
                            .set_chat_provider_session_id(&chat.id, Some(&sid));
                    }
                    self.last_persisted_chat_sessions
                        .lock()
                        .unwrap()
                        .insert(pid, sid);
                }
            } else {
                let target_chat = {
                    let cache = self.remote_cache.read().unwrap();
                    cache
                        .values()
                        .find(|c| c.host_name.eq_ignore_ascii_case(&sess_host))
                        .and_then(|c| {
                            c.bots
                                .iter()
                                .flat_map(|b| b.chats.iter())
                                .find(|ch| ch.tern_pane_id == Some(pid))
                                .cloned()
                        })
                };
                if let Some(chat) = target_chat {
                    if chat.provider_session_id.as_deref() != Some(sid.as_str()) {
                        let _ = self.route_rpc(
                            &sess_host,
                            "bots.set_chat_session",
                            json!({ "chat_id": chat.id, "provider_session_id": sid }),
                        );
                    }
                    self.last_persisted_chat_sessions
                        .lock()
                        .unwrap()
                        .insert(pid, sid);
                }
            }
        }
        let need_flush = !self.dirty_wake_targets.lock().unwrap().is_empty()
            || self.engine.db.has_any_pending_wakes().unwrap_or(false);
        if need_flush {
            self.flush_pending_wakes();
        }
        self.sync_seq.fetch_add(1, Ordering::Relaxed);
        self.broadcast_snapshot();
    }

    pub fn build_bots_snapshot(&self) -> BotsSnapshot {
        self.build_bots_snapshot_inner(true)
    }

    pub fn build_bots_snapshot_for_bridge(&self) -> BotsSnapshot {
        self.build_bots_snapshot_inner(false)
    }

    fn build_bots_snapshot_inner(&self, include_catalog: bool) -> BotsSnapshot {
        let fleet = self.fleet.read().unwrap().clone();
        let local_name = self.engine.local_host_name();

        let mut hosts = Vec::new();
        let active_by_host: HashMap<String, u32> = self
            .engine
            .db
            .count_active_dispatches_by_host()
            .unwrap_or_default()
            .into_iter()
            .fold(HashMap::new(), |mut acc, (k, v)| {
                *acc.entry(cache_key(&k)).or_insert(0) += v;
                acc
            });
        let local_fleet = fleet.hosts.iter().find(|h| h.kind == "local");
        let resolved_local = local_fleet
            .map(|h| h.name.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| local_name.clone());
        let local_key = cache_key(&resolved_local);
        let local_active = active_by_host.get(&local_key).copied().unwrap_or(0)
            + if local_key != "local" {
                active_by_host.get("local").copied().unwrap_or(0)
            } else {
                0
            };
        let local_plugin_version = crate::remote_install::local_plugin_stamp_cached();
        hosts.push(HostBotStatus {
            host_name: resolved_local.clone(),
            host_kind: "local".into(),
            address: None,
            transport: HostTransportKind::Local,
            online: true,
            rtt_ms: None,
            daemon_version: Some(crate::version::BUILD_ID.into()),
            max_concurrent_workers: 4,
            active_workers: local_active,
            last_error: None,
            enabled: true,
            auto_update: true,
            install_state: RemoteInstallState::Ready,
            install_step: None,
            remote_os: Some(crate::version::TARGET_OS.into()),
            remote_arch: Some(crate::version::TARGET_ARCH.into()),
            remote_bin_path: std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().to_string()),
            installed_build_id: Some(crate::version::BUILD_ID.into()),
            update_available: false,
            installed_plugin_version: local_plugin_version.clone(),
            plugin_update_available: false,
        });

        let mut bots = self.engine.list_bots().unwrap_or_default();
        let mut items = self.engine.db.list_items(None, false).unwrap_or_default();
        for it in &mut items {
            if it.host_name == "local" && local_name != "local" {
                it.host_name = local_name.clone();
                if let Some((_, slug)) = it.bot_ref.split_once('/') {
                    it.bot_ref = format!("{local_name}/{slug}");
                }
            }
        }
        let mut automations = self.engine.db.list_automations(None).unwrap_or_default();
        for a in &mut automations {
            if local_name != "local"
                && let Some((host, slug)) = a.bot_ref.split_once('/')
                && host == "local"
            {
                a.bot_ref = format!("{local_name}/{slug}");
            }
        }
        automations.retain(|a| !a.is_finished_once());

        let db_remotes: HashMap<String, crate::db::bots::RemoteHostRecord> = self
            .engine
            .db
            .list_remote_host_records()
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.name.to_ascii_lowercase(), r))
            .collect();

        {
            let cache = self.remote_cache.read().unwrap();
            let mut seen_remote = std::collections::HashSet::new();
            for fh in fleet.hosts.iter().filter(|h| h.kind == "remote") {
                let fh_key = cache_key(&fh.name);
                seen_remote.insert(fh_key.clone());
                let transport = classify_host_transport(fh);
                let tern_connected = fh.state == "connected";
                let cached = cache.get(&fh_key);
                let db_rec = db_remotes.get(&fh_key);
                let enabled = db_rec.map(|r| r.enabled).unwrap_or(false);
                let auto_update = db_rec.map(|r| r.auto_update).unwrap_or(true);
                let remote_os = db_rec.and_then(|r| r.remote_os.clone());
                let remote_arch = db_rec.and_then(|r| r.remote_arch.clone());
                let remote_bin_path = db_rec.and_then(|r| r.remote_bin_path.clone());
                let installed_build_id = cached
                    .and_then(|c| c.daemon_version.clone())
                    .or_else(|| db_rec.and_then(|r| r.installed_build_id.clone()));
                let installed_plugin_version = cached
                    .and_then(|c| c.installed_plugin_version.clone())
                    .or_else(|| db_rec.and_then(|r| r.installed_plugin_version.clone()));
                let has_tern = cached
                    .and_then(|c| c.has_tern)
                    .or_else(|| db_rec.and_then(|r| r.has_tern));
                let plugin_linked = cached.map(|c| c.plugin_linked).unwrap_or(false)
                    || db_rec.map(|r| r.plugin_linked).unwrap_or(false);
                let in_flight = self.install_coord.is_in_flight(&fh.name);
                let install_step = if in_flight {
                    db_rec.and_then(|r| r.install_step.clone())
                } else {
                    None
                };
                let bot_update_available = enabled
                    && installed_build_id.as_deref() != Some(crate::version::BUILD_ID);
                let plugin_update_available = enabled
                    && local_plugin_version.is_some()
                    && has_tern.unwrap_or(true)
                    && !plugin_linked
                    && installed_plugin_version.as_deref() != local_plugin_version.as_deref();
                let update_available = bot_update_available || plugin_update_available;
                let install_state = if !enabled {
                    RemoteInstallState::Disabled
                } else if let Some(r) = db_rec {
                    match r.install_state {
                        RemoteInstallState::Installing | RemoteInstallState::Updating => {
                            if in_flight {
                                r.install_state
                            } else if update_available {
                                RemoteInstallState::Outdated
                            } else {
                                RemoteInstallState::Ready
                            }
                        }
                        RemoteInstallState::Error => RemoteInstallState::Error,
                        _ if update_available => RemoteInstallState::Outdated,
                        RemoteInstallState::Disabled => RemoteInstallState::Installing,
                        other => other,
                    }
                } else {
                    RemoteInstallState::Installing
                };
                let host_online =
                    enabled && tern_connected && cached.map(|c| c.online).unwrap_or(false);
                let daemon_version = installed_build_id.clone();
                let last_error = if !enabled {
                    None
                } else if !tern_connected {
                    Some(format!("Tern host state: {}", fh.state))
                } else if install_state == RemoteInstallState::Error {
                    db_rec
                        .and_then(|r| r.last_error.clone())
                        .or_else(|| cached.and_then(|c| c.last_error.clone()))
                } else {
                    cached
                        .and_then(|c| c.last_error.clone())
                        .or_else(|| db_rec.and_then(|r| r.last_error.clone()))
                };
                hosts.push(HostBotStatus {
                    host_name: fh.name.clone(),
                    host_kind: "remote".into(),
                    address: fh.address.clone(),
                    transport,
                    online: host_online,
                    rtt_ms: fh.rtt_ms,
                    daemon_version,
                    max_concurrent_workers: db_rec.map(|r| r.max_concurrent_workers).unwrap_or(4),
                    active_workers: active_by_host.get(&fh_key).copied().unwrap_or(0),
                    last_error,
                    enabled,
                    auto_update,
                    install_state,
                    install_step,
                    remote_os,
                    remote_arch,
                    remote_bin_path,
                    installed_build_id,
                    update_available,
                    installed_plugin_version,
                    plugin_update_available,
                });
                if enabled && let Some(c) = cached {
                    for mut rb in c.bots.clone() {
                        rb.host_name = fh.name.clone();
                        if !host_online {
                            rb.status = BotRunStatus::Offline;
                            rb.chats.clear();
                            rb.workers.clear();
                        }
                        bots.push(rb);
                    }
                    if host_online {
                        items.extend(c.items.clone());
                        automations.extend(c.automations.clone());
                    }
                }
            }

            // Include previously synced remote hosts that aren't currently in Tern's fleet list.
            // ScopedGateway hosts do not live in Tern's SSH fleet and stay online/synced directly!
            for (key, c) in cache.iter() {
                if seen_remote.contains(key) {
                    continue;
                }
                let db_rec = db_remotes.get(key);
                let is_gateway = c.transport == HostTransportKind::ScopedGateway
                    || db_rec.is_some_and(|r| r.transport == HostTransportKind::ScopedGateway);
                let enabled = db_rec.map(|r| r.enabled).unwrap_or(is_gateway);
                let auto_update = if is_gateway {
                    false
                } else {
                    db_rec.map(|r| r.auto_update).unwrap_or(true)
                };
                let installed_build_id = db_rec
                    .and_then(|r| r.installed_build_id.clone())
                    .or_else(|| c.daemon_version.clone());
                let installed_plugin_version = db_rec
                    .and_then(|r| r.installed_plugin_version.clone())
                    .or_else(|| c.installed_plugin_version.clone());
                let has_tern = db_rec.and_then(|r| r.has_tern).or(c.has_tern);
                let plugin_linked = db_rec.map(|r| r.plugin_linked).unwrap_or(false)
                    || c.plugin_linked;
                let bot_update_available = !is_gateway
                    && enabled
                    && installed_build_id.as_deref() != Some(crate::version::BUILD_ID);
                let plugin_update_available = !is_gateway
                    && enabled
                    && local_plugin_version.is_some()
                    && has_tern.unwrap_or(true)
                    && !plugin_linked
                    && installed_plugin_version.as_deref() != local_plugin_version.as_deref();
                let in_flight = self.install_coord.is_in_flight(&c.host_name);
                let install_step = if in_flight {
                    db_rec.and_then(|r| r.install_step.clone())
                } else {
                    None
                };
                let gw_online = is_gateway && enabled && c.online;
                let install_state = if !enabled {
                    RemoteInstallState::Disabled
                } else if is_gateway {
                    if gw_online {
                        RemoteInstallState::Ready
                    } else if c.last_error.is_some() {
                        RemoteInstallState::Error
                    } else {
                        RemoteInstallState::Disabled
                    }
                } else if let Some(r) = db_rec {
                    match r.install_state {
                        RemoteInstallState::Installing | RemoteInstallState::Updating => {
                            if in_flight {
                                r.install_state
                            } else if bot_update_available || plugin_update_available {
                                RemoteInstallState::Outdated
                            } else {
                                RemoteInstallState::Ready
                            }
                        }
                        other => other,
                    }
                } else {
                    RemoteInstallState::Disabled
                };
                hosts.push(HostBotStatus {
                    host_name: c.host_name.clone(),
                    host_kind: "remote".into(),
                    address: c.address.clone(),
                    transport: if is_gateway {
                        HostTransportKind::ScopedGateway
                    } else {
                        c.transport
                    },
                    online: gw_online,
                    rtt_ms: c.rtt_ms,
                    daemon_version: installed_build_id.clone(),
                    max_concurrent_workers: db_rec.map(|r| r.max_concurrent_workers).unwrap_or(4),
                    active_workers: if gw_online {
                        active_by_host.get(key).copied().unwrap_or(0)
                    } else {
                        0
                    },
                    last_error: if !enabled {
                        None
                    } else if is_gateway {
                        c.last_error.clone()
                    } else {
                        Some("Host disconnected".into())
                    },
                    enabled,
                    auto_update,
                    install_state,
                    install_step,
                    remote_os: db_rec.and_then(|r| r.remote_os.clone()),
                    remote_arch: db_rec.and_then(|r| r.remote_arch.clone()),
                    remote_bin_path: db_rec.and_then(|r| r.remote_bin_path.clone()),
                    update_available: bot_update_available || plugin_update_available,
                    installed_build_id,
                    installed_plugin_version,
                    plugin_update_available,
                });
                if enabled {
                    for mut rb in c.bots.clone() {
                        rb.host_name = c.host_name.clone();
                        if !gw_online {
                            rb.status = BotRunStatus::Offline;
                            rb.chats.clear();
                            rb.workers.clear();
                        }
                        bots.push(rb);
                    }
                    if gw_online {
                        items.extend(c.items.clone());
                        automations.extend(c.automations.clone());
                    }
                }
            }
        }

        // Overlay live Tern fleet state onto both local and remote bot chats & active workers.
        let mut pane_live_map: HashMap<u64, (String, String, &FleetPane)> = HashMap::new();
        for s in &fleet.sessions {
            let host = if s.host_name.trim().is_empty() {
                resolved_local.clone()
            } else {
                s.host_name.clone()
            };
            for t in &s.tabs {
                for p in &t.panes {
                    pane_live_map.insert(p.id, (host.clone(), s.name.clone(), p));
                }
            }
        }
        let fleet_populated = !fleet.sessions.is_empty();

        for b in &mut bots {
            if b.status == BotRunStatus::Offline {
                continue;
            }
            let mut any_chat_working = false;
            let mut any_worker_active = false;

            for c in &mut b.chats {
                if let Some(pid) = c.tern_pane_id {
                    if let Some((_p_host, _sess_name, p)) = pane_live_map.get(&pid) {
                        if is_pane_working(p) {
                            c.status = "working".into();
                            any_chat_working = true;
                        } else if is_pane_waiting(p) {
                            c.status = "waiting".into();
                        } else if c.status == "working" || c.status == "waiting" {
                            c.status = "open".into();
                        }
                    } else if fleet_populated {
                        if c.status == "working" || c.status == "waiting" {
                            c.status = "open".into();
                        }
                    } else {
                        any_chat_working |= c.status == "working";
                    }
                } else if matches!(c.headless_state.as_deref(), Some("running" | "handoff")) {
                    c.status = "working".into();
                    any_chat_working = true;
                } else if c.status == "working" || c.status == "waiting" {
                    c.status = "open".into();
                }
            }

            for w in &mut b.workers {
                if let Some(pid) = w.tern_pane_id
                    && let Some((_p_host, _sess_name, p)) = pane_live_map.get(&pid)
                {
                    if is_pane_waiting(p) {
                        w.status = "waiting_input".into();
                    } else if is_pane_working(p) && w.status == "waiting_input" {
                        w.status = "running".into();
                    }
                }
                any_worker_active |= matches!(
                    w.status.as_str(),
                    "spawning" | "running" | "waiting_reply" | "waiting_input"
                );
            }

            // Also sync unbound live agent panes running inside this bot's `bot:<slug>` session(s).
            for s in &fleet.sessions {
                if !session_matches_bot(s, &b.host_name, &b.slug, &resolved_local) {
                    continue;
                }
                for t in &s.tabs {
                    for p in &t.panes {
                        if p.is_agent && is_pane_working(p) {
                            any_chat_working = true;
                        }
                    }
                }
            }

            if !b.paused {
                if any_chat_working || any_worker_active {
                    b.status = BotRunStatus::Working;
                } else {
                    b.status = BotRunStatus::Idle;
                }
            }
        }

        let runs = self.engine.db.list_runs_compact(None, None).unwrap_or_default();
        let groups = self.engine.db.list_groups().unwrap_or_default();
        let connectors = self
            .engine
            .db
            .list_connectors(None)
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.to_summary())
            .collect();
        let members = self.engine.db.list_bot_members(None).unwrap_or_default();
        let active_dispatches: u32 = active_by_host.values().copied().sum();
        let bot_worker_active: u32 = bots
            .iter()
            .flat_map(|b| b.workers.iter())
            .filter(|w| {
                matches!(
                    w.status.as_str(),
                    "spawning" | "running" | "waiting_reply" | "waiting_input"
                )
            })
            .count() as u32;
        let active_workers_total = active_dispatches.max(bot_worker_active);

        let automation_defaults = self
            .engine
            .db
            .get_automation_defaults()
            .unwrap_or_else(|_| AutomationExecConfig::default_global());
        let agent_catalog = if include_catalog {
            self.agent_catalog()
        } else {
            Vec::new()
        };

        BotsSnapshot {
            hosts,
            bots,
            items,
            runs,
            automations,
            groups,
            connectors,
            members,
            active_workers_total,
            daemon_connected: true,
            automation_defaults,
            agent_catalog,
            local_build_id: Some(crate::version::BUILD_ID.into()),
            local_plugin_version,
            generated_at: now_unix_ms(),
        }
    }

    pub fn execute_ui_command(
        &self,
        op: UiCommandOp,
        timeout: Duration,
    ) -> Result<UiCommandAck, String> {
        if !self.has_bridge_subscriber() {
            return Err("no_window_bridge: Tern window plugin is not attached".into());
        }
        let id = format!("uicmd_{}", uuid::Uuid::new_v4().simple());
        let (tx, rx) = mpsc::channel();
        self.pending_ui.lock().unwrap().insert(id.clone(), tx);
        self.broadcast(HubToBridge::UiCommand(UiCommand { id: id.clone(), op }));
        match rx.recv_timeout(timeout) {
            Ok(ack) => {
                if ack.ok {
                    Ok(ack)
                } else {
                    Err(ack.error.unwrap_or_else(|| "ui_command_failed".into()))
                }
            }
            Err(_) => {
                self.pending_ui.lock().unwrap().remove(&id);
                Err("ui_command_timeout: Tern window did not respond in time".into())
            }
        }
    }

    fn resolve_or_connect_transport(
        self: &Arc<Self>,
        host_name: &str,
        allow_relay_pane_fallback: bool,
    ) -> Result<Arc<dyn HostTransport>, String> {
        let hkey = cache_key(host_name);
        let db_rec = self.engine.db.get_remote_host(host_name).ok().flatten();
        if let Some(rec) = &db_rec
            && !rec.enabled
        {
            return Err(format!("host_disabled: remote host '{host_name}' is toggled off"));
        }

        if let Some(existing) = self.transports.lock().unwrap().get(&hkey).cloned()
            && existing.is_online()
        {
            return Ok(existing);
        }

        if let Some(gw_cfg) = find_gateway_host(&self.engine.paths, host_name) {
            let arc: Arc<dyn HostTransport> =
                Arc::new(ScopedGatewayTransport::from_config(&gw_cfg));
            self.register_transport(gw_cfg.name, Arc::clone(&arc));
            return Ok(arc);
        }
        if let Some(rec) = &db_rec
            && rec.transport == HostTransportKind::ScopedGateway
        {
            return Err(format!(
                "gateway_token_missing: gateway credentials for '{}' not found in gateway_hosts.json",
                rec.name
            ));
        }

        let host_info: Option<FleetHost> = self
            .fleet
            .read()
            .unwrap()
            .hosts
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(host_name))
            .cloned();
        let Some(fh) = host_info else {
            return Err(format!("host_not_found: remote host '{host_name}' not in fleet"));
        };
        if fh.state != "connected" {
            return Err(format!(
                "host_offline: '{host_name}' is currently {}",
                fh.state
            ));
        }

        let remote_bin = db_rec
            .as_ref()
            .and_then(|r| r.remote_bin_path.clone());
        let remote_os = db_rec
            .as_ref()
            .and_then(|r| r.remote_os.clone());
        let kind = classify_host_transport(&fh);
        if kind == HostTransportKind::Ssh {
            let ssh_target =
                crate::transport::ssh::resolve_ssh_target(&fh.name, fh.address.as_deref());
            if !ssh_target.is_empty() {
                let hub_weak = Arc::downgrade(self);
                let host_for_ev = fh.name.clone();
                let on_event: crate::transport::ssh::RemoteEventFn =
                    Arc::new(move |ev: &str| {
                        if ev == "wake_pending"
                            && let Some(h) = hub_weak.upgrade()
                        {
                            h.dirty_wake_targets
                                .lock()
                                .unwrap()
                                .insert((host_for_ev.clone(), String::new()));
                            h.flush_pending_wakes();
                        }
                    });
                match SshStdioTransport::connect_ssh_with_events(
                    &ssh_target,
                    remote_bin.as_deref(),
                    remote_os.as_deref(),
                    Some(on_event),
                ) {
                    Ok(t) => {
                        let arc: Arc<dyn HostTransport> = Arc::new(t);
                        self.register_transport(fh.name.clone(), Arc::clone(&arc));
                        return Ok(arc);
                    }
                    Err(ssh_err) => {
                        if self.has_bridge_subscriber() {
                            let relay = self.make_relay_transport(
                                fh.name.clone(),
                                remote_bin,
                                allow_relay_pane_fallback,
                            );
                            return Ok(relay);
                        }
                        return Err(ssh_err);
                    }
                }
            }
        }

        if self.has_bridge_subscriber() {
            Ok(self.make_relay_transport(fh.name, remote_bin, allow_relay_pane_fallback))
        } else {
            Err(format!(
                "relay_unavailable: host '{host_name}' uses Tern Relay and no Tern window is connected"
            ))
        }
    }

    fn make_relay_transport(
        self: &Arc<Self>,
        host_name: String,
        remote_bin: Option<String>,
        allow_pane_fallback: bool,
    ) -> Arc<dyn HostTransport> {
        let hub = Arc::downgrade(self);
        let exec: RelayExecFn = Arc::new(move |op, timeout| {
            let Some(h) = hub.upgrade() else {
                return Err("hub_stopped".into());
            };
            let ack = h.execute_ui_command(op, timeout)?;
            Ok(ack.output)
        });
        Arc::new(TernRelayTransport::with_remote_bin_and_fallback(
            host_name,
            remote_bin,
            allow_pane_fallback,
            exec,
        ))
    }

    pub fn route_rpc(
        self: &Arc<Self>,
        host_name: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.route_rpc_with_options(host_name, method, params, true)
    }

    pub fn route_rpc_with_options(
        self: &Arc<Self>,
        host_name: &str,
        method: &str,
        params: Value,
        allow_relay_pane_fallback: bool,
    ) -> Result<Value, String> {
        if self.is_local_target(host_name) {
            let resp = self.engine.handle_rpc(RpcRequest {
                id: uuid::Uuid::new_v4().to_string(),
                method: method.to_string(),
                params,
            });
            if resp.ok {
                return Ok(resp.result.unwrap_or(Value::Null));
            }
            let err = resp.error.unwrap();
            return Err(format!("{}: {}", err.code, err.message));
        }

        let hkey = cache_key(host_name);
        let transport = self.resolve_or_connect_transport(host_name, allow_relay_pane_fallback)?;
        match transport.call(method, params.clone(), Duration::from_secs(15)) {
            Ok(v) => Ok(v),
            Err(err) if err.starts_with("transport_closed") || err.starts_with("transport_offline") => {
                self.transports.lock().unwrap().remove(&hkey);
                let retry_tr =
                    self.resolve_or_connect_transport(host_name, allow_relay_pane_fallback)?;
                retry_tr.call(method, params, Duration::from_secs(15))
            }
            Err(err) => Err(err),
        }
    }

    pub fn sync_remote_host(self: &Arc<Self>, host_name: &str) -> Result<(), String> {
        self.sync_remote_host_with_options(host_name, true)
    }

    pub fn sync_remote_host_with_options(
        self: &Arc<Self>,
        host_name: &str,
        allow_relay_pane_fallback: bool,
    ) -> Result<(), String> {
        let canonical = self.canonical_host_name(host_name);
        let hkey = cache_key(&canonical);
        {
            let mut syncing = self.syncing_hosts.lock().unwrap();
            if !syncing.insert(hkey.clone()) {
                return Ok(());
            }
        }
        let _sync_guard = HostSyncGuard {
            set: &self.syncing_hosts,
            key: hkey.clone(),
        };

        let db_rec = self.engine.db.get_remote_host(&canonical).ok().flatten();
        if db_rec.as_ref().map(|r| !r.enabled).unwrap_or(true) {
            self.clear_remote_cache_disabled(&canonical);
            return Ok(());
        }

        let mark_err = |err: &str| {
            let mut cache = self.remote_cache.write().unwrap();
            let entry = cache
                .entry(hkey.clone())
                .or_insert_with(|| RemoteHostCache {
                    host_name: canonical.clone(),
                    ..Default::default()
                });
            entry.host_name = canonical.clone();
            entry.online = false;
            entry.last_error = Some(err.to_string());
        };

        let reconcile_live_panes: Option<Vec<u64>> = if self.has_bridge_subscriber() {
            let fleet = self.fleet.read().unwrap();
            let host_connected = fleet.hosts.iter().any(|h| {
                h.kind == "remote"
                    && h.name.eq_ignore_ascii_case(&canonical)
                    && h.state == "connected"
            });
            if host_connected {
                let mut ids = Vec::new();
                for s in &fleet.sessions {
                    if s.host_name.eq_ignore_ascii_case(&canonical) {
                        for t in &s.tabs {
                            for p in &t.panes {
                                ids.push(p.id);
                            }
                        }
                    }
                }
                Some(ids)
            } else {
                None
            }
        } else {
            None
        };

        let known_rev: Option<String> = {
            let cache = self.remote_cache.read().unwrap();
            cache.get(&hkey).and_then(|c| c.rev.clone())
        };
        let fetch_full_bundle = || {
            self.route_rpc_with_options(
                &canonical,
                "host.sync_bundle",
                json!({
                    "reconcile_live_panes": &reconcile_live_panes,
                    "grace_ms": 10_000,
                    "max_wake_attempts": MAX_WAKE_ATTEMPTS,
                    "wake_limit": 50,
                }),
                allow_relay_pane_fallback,
            )
        };
        let bundle_res = self.route_rpc_with_options(
            &canonical,
            "host.sync_bundle",
            json!({
                "reconcile_live_panes": &reconcile_live_panes,
                "grace_ms": 10_000,
                "max_wake_attempts": MAX_WAKE_ATTEMPTS,
                "wake_limit": 50,
                "known_rev": &known_rev,
            }),
            allow_relay_pane_fallback,
        );
        let mut keep_cached_data = false;
        let mut bundle_rev: Option<String> = None;
        let (ping_val, bundle_data) = match bundle_res {
            Ok(bv) if bv.get("ping").is_some() && bv.get("bots").is_some() => {
                let pv = bv.get("ping").cloned().unwrap_or_else(|| json!({}));
                bundle_rev = bv.get("rev").and_then(Value::as_str).map(ToString::to_string);
                (pv, Some(bv))
            }
            Ok(bv)
                if bv.get("ping").is_some()
                    && bv.get("unchanged").and_then(Value::as_bool) == Some(true) =>
            {
                let pv = bv.get("ping").cloned().unwrap_or_else(|| json!({}));
                let reply_rev = bv.get("rev").and_then(Value::as_str).map(ToString::to_string);
                if reply_rev.is_some() && reply_rev.as_deref() == known_rev.as_deref() {
                    keep_cached_data = true;
                    bundle_rev = reply_rev;
                    (pv, Some(bv))
                } else {
                    let full = match fetch_full_bundle() {
                        Ok(v) => v,
                        Err(err) => {
                            mark_err(&err);
                            return Err(err);
                        }
                    };
                    if full.get("ping").is_some() && full.get("bots").is_some() {
                        let pv = full.get("ping").cloned().unwrap_or_else(|| json!({}));
                        bundle_rev = full.get("rev").and_then(Value::as_str).map(ToString::to_string);
                        (pv, Some(full))
                    } else {
                        (pv, None)
                    }
                }
            }
            Ok(_) => {
                let pv = match self.route_rpc_with_options(
                    &canonical,
                    "ping",
                    json!({}),
                    allow_relay_pane_fallback,
                ) {
                    Ok(v) => v,
                    Err(perr) => {
                        mark_err(&perr);
                        return Err(perr);
                    }
                };
                (pv, None)
            }
            Err(err) if err.contains("unknown_method") => {
                let ping_res = self.route_rpc_with_options(
                    &canonical,
                    "ping",
                    json!({}),
                    allow_relay_pane_fallback,
                );
                let pv = match ping_res {
                    Ok(v) => v,
                    Err(perr) => {
                        mark_err(&perr);
                        let target_key = crate::remote_install::combined_target_key();
                        if let Some(rec) = &db_rec
                            && rec.transport != HostTransportKind::ScopedGateway
                            && rec.enabled
                            && rec.auto_update
                            && rec.last_failed_build_id.as_deref() != Some(target_key.as_str())
                            && rec.installed_build_id.as_deref() != Some(crate::version::BUILD_ID)
                            && !self.install_coord.is_in_flight(&canonical)
                            && !perr.starts_with("host_offline:")
                            && !perr.starts_with("host_not_found:")
                        {
                            spawn_provision_or_update(Arc::clone(self), canonical.clone(), false);
                        }
                        return Err(perr);
                    }
                };
                (pv, None)
            }
            Err(err) => {
                mark_err(&err);
                let target_key = crate::remote_install::combined_target_key();
                if let Some(rec) = &db_rec
                    && rec.transport != HostTransportKind::ScopedGateway
                    && rec.enabled
                    && rec.auto_update
                    && rec.last_failed_build_id.as_deref() != Some(target_key.as_str())
                    && rec.installed_build_id.as_deref() != Some(crate::version::BUILD_ID)
                    && !self.install_coord.is_in_flight(&canonical)
                    && !err.starts_with("host_offline:")
                    && !err.starts_with("host_not_found:")
                {
                    spawn_provision_or_update(Arc::clone(self), canonical.clone(), false);
                }
                return Err(err);
            }
        };

        let remote_build_id = ping_val
            .get("build_id")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                ping_val
                    .get("version")
                    .and_then(Value::as_str)
                    .and_then(crate::version::parse_build_id)
            });
        let remote_disk_build_id = ping_val
            .get("disk_build_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let disk_drift = remote_disk_build_id
            .as_deref()
            .is_some_and(|d| d != crate::version::BUILD_ID);
        let effective_remote_build_id = if disk_drift {
            remote_disk_build_id.clone()
        } else {
            remote_build_id.clone()
        };
        let version = effective_remote_build_id.clone().or_else(|| {
            ping_val
                .get("version")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        });
        let r_os = ping_val.get("os").and_then(Value::as_str);
        let r_arch = ping_val.get("arch").and_then(Value::as_str);
        let remote_plugin_version = ping_val
            .get("plugin_version")
            .and_then(Value::as_str)
            .filter(|s| crate::remote_install::is_valid_plugin_stamp(s))
            .map(ToString::to_string);
        let has_tern = ping_val.get("has_tern").and_then(Value::as_bool);
        let plugin_linked = ping_val
            .get("plugin_linked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ping_pending_wakes = ping_val
            .get("pending_wakes_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let is_gateway = db_rec
            .as_ref()
            .is_some_and(|r| r.transport == HostTransportKind::ScopedGateway)
            || find_gateway_host(&self.engine.paths, &canonical).is_some();
        let local_plugin_version = crate::remote_install::local_plugin_stamp_cached();
        let target_key = crate::remote_install::combined_target_key();
        let bot_outdated = !is_gateway
            && (remote_build_id.as_deref() != Some(crate::version::BUILD_ID) || disk_drift);
        let plugin_outdated = !is_gateway
            && local_plugin_version.is_some()
            && has_tern.unwrap_or(true)
            && !plugin_linked
            && remote_plugin_version.as_deref() != local_plugin_version.as_deref();

        if !is_gateway && (has_tern.is_some() || remote_plugin_version.is_some() || plugin_linked) {
            let plugin_changed = db_rec.as_ref().is_none_or(|rec| {
                rec.installed_plugin_version.as_deref() != remote_plugin_version.as_deref()
                    || (has_tern.is_some() && rec.has_tern != has_tern)
                    || rec.plugin_linked != plugin_linked
            });
            if plugin_changed {
                let _ = self.engine.db.update_remote_host_plugin(
                    &canonical,
                    Some(remote_plugin_version.as_deref()),
                    has_tern,
                    Some(plugin_linked),
                );
            }
        }

        if bot_outdated || plugin_outdated {
            if !self.install_coord.is_in_flight(&canonical) {
                let install_changed = db_rec.as_ref().is_none_or(|rec| {
                    rec.install_state != RemoteInstallState::Outdated
                        || rec.install_step.is_some()
                        || (r_os.is_some() && rec.remote_os.as_deref() != r_os)
                        || (r_arch.is_some() && rec.remote_arch.as_deref() != r_arch)
                        || (effective_remote_build_id.is_some()
                            && rec.installed_build_id.as_deref()
                                != effective_remote_build_id.as_deref())
                        || rec.last_error.is_some()
                });
                if install_changed {
                    let _ = self.engine.db.update_remote_host_install(
                        &canonical,
                        RemoteInstallState::Outdated,
                        None,
                        r_os,
                        r_arch,
                        None,
                        effective_remote_build_id.as_deref(),
                        None,
                        None,
                    );
                }
                if let Some(rec) = &db_rec
                    && rec.auto_update
                    && rec.last_failed_build_id.as_deref() != Some(target_key.as_str())
                {
                    spawn_provision_or_update(Arc::clone(self), canonical.clone(), false);
                }
            }
        } else if !self.install_coord.is_in_flight(&canonical) {
            let install_changed = db_rec.as_ref().is_none_or(|rec| {
                rec.install_state != RemoteInstallState::Ready
                    || rec.install_step.is_some()
                    || (r_os.is_some() && rec.remote_os.as_deref() != r_os)
                    || (r_arch.is_some() && rec.remote_arch.as_deref() != r_arch)
                    || rec.installed_build_id.as_deref() != Some(crate::version::BUILD_ID)
                    || rec.last_error.is_some()
                    || rec.last_failed_build_id.is_some()
            });
            if install_changed {
                let _ = self.engine.db.update_remote_host_install(
                    &canonical,
                    RemoteInstallState::Ready,
                    None,
                    r_os,
                    r_arch,
                    None,
                    Some(crate::version::BUILD_ID),
                    None,
                    Some(None),
                );
            }
        }

        let (mut bots, mut items, mut automations, mut pending_wakes) = if let Some(bv) = bundle_data {
            let (bots, items, automations, pending_wakes) = parse_remote_bundle_lists(&bv);
            if keep_cached_data {
                (Vec::new(), Vec::new(), Vec::new(), pending_wakes)
            } else {
                (bots, items, automations, pending_wakes)
            }
        } else {
            let bots_val = match self.route_rpc_with_options(
                &canonical,
                "bots.list",
                json!({}),
                allow_relay_pane_fallback,
            ) {
                Ok(v) => v,
                Err(err) => {
                    mark_err(&err);
                    return Err(err);
                }
            };
            let bots: Vec<BotSummary> = bots_val
                .get("bots")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();

            let items_val = match self.route_rpc_with_options(
                &canonical,
                "items.list",
                json!({}),
                allow_relay_pane_fallback,
            ) {
                Ok(v) => v,
                Err(err) => {
                    mark_err(&err);
                    return Err(err);
                }
            };
            let items: Vec<WorkItemSummary> = items_val
                .get("items")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();

            let mut automations: Vec<AutomationSummary> = self
                .route_rpc_with_options(
                    &canonical,
                    "auto.list",
                    json!({}),
                    allow_relay_pane_fallback,
                )
                .ok()
                .and_then(|v| v.get("automations").cloned())
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            automations.retain(|a| !a.is_finished_once());
            let pending_wakes: Vec<MailMessageSummary> = if ping_pending_wakes > 0 {
                self.route_rpc_with_options(
                    &canonical,
                    "mail.pending_wakes",
                    json!({ "max_attempts": MAX_WAKE_ATTEMPTS, "limit": 50 }),
                    allow_relay_pane_fallback,
                )
                .ok()
                .and_then(|v| v.get("messages").cloned())
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            (bots, items, automations, pending_wakes)
        };

        normalize_remote_sync_lists(&canonical, &mut bots, &mut items, &mut automations);
        let mut has_remote_wakes = !pending_wakes.is_empty() || ping_pending_wakes > 0;

        loop {
            let mut cache = self.remote_cache.write().unwrap();
            let entry = cache
                .entry(hkey.clone())
                .or_insert_with(|| RemoteHostCache {
                    host_name: canonical.clone(),
                    ..Default::default()
                });
            if keep_cached_data && entry.rev.as_deref() != known_rev.as_deref() {
                drop(cache);
                // Cache changed while the bundle RPC was in flight; refetch full once.
                let full = match fetch_full_bundle() {
                    Ok(v) => v,
                    Err(err) => {
                        mark_err(&err);
                        return Err(err);
                    }
                };
                if full.get("ping").is_some() && full.get("bots").is_some() {
                    let (b, it, a, pw) = parse_remote_bundle_lists(&full);
                    bots = b;
                    items = it;
                    automations = a;
                    pending_wakes = pw;
                    normalize_remote_sync_lists(&canonical, &mut bots, &mut items, &mut automations);
                    has_remote_wakes = !pending_wakes.is_empty() || ping_pending_wakes > 0;
                    bundle_rev = full.get("rev").and_then(Value::as_str).map(ToString::to_string);
                } else {
                    let err = "invalid_sync_bundle_reply: full refetch missing bots".to_string();
                    mark_err(&err);
                    return Err(err);
                }
                keep_cached_data = false;
                continue;
            }
            entry.host_name = canonical.clone();
            entry.online = true;
            entry.daemon_version = version;
            entry.installed_plugin_version = remote_plugin_version;
            if has_tern.is_some() {
                entry.has_tern = has_tern;
            }
            entry.plugin_linked = plugin_linked;
            if !keep_cached_data {
                entry.bots = std::mem::take(&mut bots);
                entry.items = std::mem::take(&mut items);
                entry.automations = std::mem::take(&mut automations);
            }
            entry.pending_wakes = std::mem::take(&mut pending_wakes);
            entry.rev = bundle_rev;
            entry.last_error = None;
            entry.synced_at = now_unix_ms();
            break;
        }
        if has_remote_wakes {
            self.dirty_wake_targets
                .lock()
                .unwrap()
                .insert((canonical, String::new()));
            let h = Arc::clone(self);
            std::thread::spawn(move || {
                h.flush_pending_wakes();
            });
        }
        Ok(())
    }

    /// Background sync & auto-update check touches ONLY enabled remote hosts.
    pub fn recover_orphaned_remote_installs(&self) -> usize {
        let active = self.install_coord.in_flight_hosts();
        self.engine
            .db
            .recover_orphaned_remote_installs(&active, crate::version::BUILD_ID)
            .unwrap_or(0)
    }

    pub fn sync_enabled_remote_hosts(self: &Arc<Self>) {
        let _ = self.recover_orphaned_remote_installs();
        let db_map: HashMap<String, crate::db::bots::RemoteHostRecord> = self
            .engine
            .db
            .list_remote_host_records()
            .unwrap_or_default()
            .into_iter()
            .map(|r| (cache_key(&r.name), r))
            .collect();

        let (sync_targets, relay_update_targets) = {
            let fleet = self.fleet.read().unwrap();
            let registered = self.transports.lock().unwrap();
            let mut targets = Vec::new();
            let mut seen_low = HashSet::new();
            let mut relay_updates = Vec::new();
            let has_bridge = self.has_bridge_subscriber();
            for h in &fleet.hosts {
                if h.kind != "remote" || h.state != "connected" {
                    continue;
                }
                let hlow = cache_key(&h.name);
                let Some(rec) = db_map.get(&hlow) else {
                    continue;
                };
                if !rec.enabled || self.install_coord.is_in_flight(&h.name) {
                    continue;
                }
                let target_key = crate::remote_install::combined_target_key();
                if rec.install_state == RemoteInstallState::Error
                    && rec.last_failed_build_id.as_deref() == Some(target_key.as_str())
                {
                    continue;
                }
                let kind = classify_host_transport(h);
                let local_pver = crate::remote_install::local_plugin_stamp_cached();
                let plugin_outdated = local_pver.is_some()
                    && rec.has_tern.unwrap_or(true)
                    && !rec.plugin_linked
                    && rec.installed_plugin_version.as_deref() != local_pver.as_deref();
                if kind == HostTransportKind::Ssh || registered.contains_key(&hlow) {
                    if seen_low.insert(hlow) {
                        targets.push(h.name.clone());
                    }
                } else if kind == HostTransportKind::TernRelay {
                    if has_bridge && seen_low.insert(hlow) {
                        targets.push(h.name.clone());
                    }
                    if has_bridge
                        && rec.auto_update
                        && (rec.installed_build_id.as_deref() != Some(crate::version::BUILD_ID)
                            || plugin_outdated)
                        && rec.last_failed_build_id.as_deref() != Some(target_key.as_str())
                        && !self.install_coord.is_in_flight(&h.name)
                    {
                        relay_updates.push(h.name.clone());
                    }
                }
            }
            for k in registered.keys() {
                let klow = cache_key(k);
                if let Some(rec) = db_map.get(&klow)
                    && rec.enabled
                    && seen_low.insert(klow)
                {
                    targets.push(rec.name.clone());
                }
            }
            for rec in db_map.values() {
                if rec.enabled && rec.transport == HostTransportKind::ScopedGateway {
                    let klow = cache_key(&rec.name);
                    if seen_low.insert(klow) {
                        targets.push(rec.name.clone());
                    }
                }
            }
            (targets, relay_updates)
        };

        let any = !sync_targets.is_empty();
        if any {
            std::thread::scope(|s| {
                for name in &sync_targets {
                    let h = Arc::clone(self);
                    let target = name.clone();
                    s.spawn(move || {
                        let _ = h.sync_remote_host_with_options(&target, false);
                    });
                }
            });
        }
        if self.has_bridge_subscriber() {
            for rname in relay_update_targets {
                spawn_provision_or_update(Arc::clone(self), rname, false);
            }
        }
        if any {
            self.broadcast_snapshot();
        }
    }

    pub fn set_host_enabled(self: &Arc<Self>, host_name: &str, enabled: bool) -> Result<(), String> {
        self.engine.db.set_remote_host_enabled(host_name, enabled)?;
        if enabled {
            let _ = self.engine.db.update_remote_host_install(
                host_name,
                RemoteInstallState::Installing,
                Some("Đang chuẩn bị cài đặt tern-bot..."),
                None,
                None,
                None,
                None,
                None,
                Some(None),
            );
            self.broadcast_snapshot();
            spawn_provision_or_update(Arc::clone(self), host_name.to_string(), false);
        } else {
            self.invalidate_remote_transport(host_name);
            self.clear_remote_cache_disabled(host_name);
            self.broadcast_snapshot();
        }
        Ok(())
    }

    pub fn update_host(self: &Arc<Self>, host_name: &str, force: bool) -> Result<(), String> {
        crate::remote_install::invalidate_plugin_stamp_cache();
        self.engine.db.clear_remote_host_failed_build(host_name)?;
        if let Some(rec) = self.engine.db.get_remote_host(host_name)?
            && !rec.enabled
        {
            self.engine.db.set_remote_host_enabled(host_name, true)?;
        }
        spawn_provision_or_update(Arc::clone(self), host_name.to_string(), force);
        Ok(())
    }

    pub fn update_all_enabled_hosts(self: &Arc<Self>, force: bool) -> Vec<String> {
        crate::remote_install::invalidate_plugin_stamp_cache();
        let snap = self.build_bots_snapshot();
        let mut started = Vec::new();
        for h in snap.hosts {
            if h.host_kind == "remote"
                && h.enabled
                && (force
                    || h.update_available
                    || matches!(
                        h.install_state,
                        RemoteInstallState::Error | RemoteInstallState::Outdated
                    ))
            {
                let _ = self.engine.db.clear_remote_host_failed_build(&h.host_name);
                spawn_provision_or_update(Arc::clone(self), h.host_name.clone(), force);
                started.push(h.host_name);
            }
        }
        started
    }

    pub fn handle_bridge_msg(self: &Arc<Self>, msg: BridgeToHub) {
        match msg {
            BridgeToHub::FleetSnapshot(snap) => {
                self.apply_fleet_snapshot(snap);
                let need_enabled_sync = {
                    let db_map: HashMap<String, crate::db::bots::RemoteHostRecord> = self
                        .engine
                        .db
                        .list_remote_host_records()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|r| (r.name.to_ascii_lowercase(), r))
                        .collect();
                    let fleet = self.fleet.read().unwrap();
                    let cache = self.remote_cache.read().unwrap();
                    fleet.hosts.iter().any(|h| {
                        if h.kind != "remote" || h.state != "connected" {
                            return false;
                        }
                        let Some(rec) = db_map.get(&h.name.to_ascii_lowercase()) else {
                            return false;
                        };
                        if !rec.enabled || self.install_coord.is_in_flight(&h.name) {
                            return false;
                        }
                        let target_key = crate::remote_install::combined_target_key();
                        if rec.install_state == RemoteInstallState::Error
                            && rec.last_failed_build_id.as_deref() == Some(target_key.as_str())
                        {
                            return false;
                        }
                        let local_pver = crate::remote_install::local_plugin_stamp_cached();
                        let plugin_outdated = local_pver.is_some()
                            && rec.has_tern.unwrap_or(true)
                            && !rec.plugin_linked
                            && rec.installed_plugin_version.as_deref() != local_pver.as_deref();
                        let outdated = rec.installed_build_id.as_deref()
                            != Some(crate::version::BUILD_ID)
                            || plugin_outdated;
                        let unsynced = cache
                            .get(&cache_key(&h.name))
                            .map(|c| c.synced_at == 0 || !c.online)
                            .unwrap_or(true);
                        unsynced || outdated
                    })
                };
                if need_enabled_sync {
                    let hub_bg = Arc::clone(self);
                    std::thread::Builder::new()
                        .name("tern-bot-enabled-sync".into())
                        .spawn(move || {
                            hub_bg.sync_enabled_remote_hosts();
                        })
                        .ok();
                }
            }
            BridgeToHub::TernEvent {
                event,
                pane_id,
                state,
                result,
                ..
            } => {
                if let Some(pid) = pane_id {
                    match event.as_str() {
                        "agent_state" => {
                            if let Some(st) = state {
                                let mapped = match st.as_str() {
                                    "working" => "working",
                                    "waiting_input" => "waiting",
                                    _ => "open",
                                };
                                let _ = self.engine.db.update_chat_status_by_pane(pid, mapped);
                                {
                                    let mut fleet = self.fleet.write().unwrap();
                                    for s in &mut fleet.sessions {
                                        for t in &mut s.tabs {
                                            for p in &mut t.panes {
                                                if p.id == pid {
                                                    p.agent_state = Some(st.clone());
                                                    p.busy = st == "working";
                                                    p.status = if st == "working" {
                                                        Some("working".into())
                                                    } else if st == "waiting_input" {
                                                        Some("waiting".into())
                                                    } else {
                                                        Some("idle".into())
                                                    };
                                                }
                                            }
                                        }
                                    }
                                }
                                if st != "working"
                                    && (!self.dirty_wake_targets.lock().unwrap().is_empty()
                                        || self.engine.db.has_any_pending_wakes().unwrap_or(false))
                                {
                                    self.flush_pending_wakes();
                                }
                            }
                        }
                        "agent_finished" => {
                            let st = if result.as_deref() == Some("failed") {
                                "error"
                            } else {
                                "open"
                            };
                            let _ = self.engine.db.update_chat_status_by_pane(pid, st);
                            {
                                let mut fleet = self.fleet.write().unwrap();
                                for s in &mut fleet.sessions {
                                    for t in &mut s.tabs {
                                        for p in &mut t.panes {
                                            if p.id == pid {
                                                p.agent_state = Some("idle".into());
                                                p.busy = false;
                                                p.status = Some("idle".into());
                                            }
                                        }
                                    }
                                }
                            }
                            if !self.dirty_wake_targets.lock().unwrap().is_empty()
                                || self.engine.db.has_any_pending_wakes().unwrap_or(false)
                            {
                                self.flush_pending_wakes();
                            }
                        }
                        "pane_closed" => {
                            let owner_host = {
                                let fleet = self.fleet.read().unwrap();
                                fleet
                                    .sessions
                                    .iter()
                                    .find(|s| {
                                        s.tabs.iter().any(|t| t.panes.iter().any(|p| p.id == pid))
                                    })
                                    .map(|s| s.host_name.clone())
                            }
                            .or_else(|| {
                                let cache = self.remote_cache.read().unwrap();
                                cache
                                    .values()
                                    .find(|c| {
                                        c.bots.iter().any(|b| {
                                            b.chats.iter().any(|ch| ch.tern_pane_id == Some(pid))
                                        })
                                    })
                                    .map(|c| c.host_name.clone())
                            });
                            if let Some(host) = owner_host
                                && !self.is_local_target(&host)
                            {
                                let _ = self.route_rpc(
                                    &host,
                                    "bots.clear_closed_pane",
                                    json!({ "pane_id": pid }),
                                );
                            }
                            {
                                let mut fleet = self.fleet.write().unwrap();
                                for s in &mut fleet.sessions {
                                    for t in &mut s.tabs {
                                        t.panes.retain(|p| p.id != pid);
                                    }
                                }
                            }
                            let _ = self.engine.db.clear_closed_pane_id(pid);
                            self.last_persisted_chat_sessions.lock().unwrap().remove(&pid);
                            if !self.dirty_wake_targets.lock().unwrap().is_empty()
                                || self.engine.db.has_any_pending_wakes().unwrap_or(false)
                            {
                                self.flush_pending_wakes();
                            }
                        }
                        _ => {}
                    }
                    self.broadcast_snapshot();
                }
                trigger_event_automations(self, &self.scheduler_state, &event);
            }
            BridgeToHub::UiCommandAck(ack) => {
                let tx_opt = self.pending_ui.lock().unwrap().remove(&ack.id);
                if let Some(tx) = tx_opt {
                    let _ = tx.send(ack);
                }
            }
            BridgeToHub::BotCreate(input) => {
                let target_host = input.host.clone();
                let res = self.route_rpc(
                    &target_host,
                    "bots.create",
                    serde_json::to_value(&input).unwrap_or_default(),
                );
                match res {
                    Ok(_) => {
                        if !self.is_local_target(&target_host) {
                            let _ = self.sync_remote_host(&target_host);
                        }
                        self.broadcast_snapshot();
                    }
                    Err(err) => {
                        self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không thể tạo Bot".into(),
                            detail: Some(err),
                        });
                    }
                }
            }
            BridgeToHub::BotUpdateSettings {
                bot_ref,
                agent,
                model,
                effort,
                automation_config,
                working_dirs,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let mut params = json!({ "slug": br.slug });
                    if let Some(a) = agent {
                        params["agent"] = json!(a);
                    }
                    if let Some(m) = model {
                        params["model"] = json!(m);
                    }
                    if let Some(e) = effort {
                        params["effort"] = json!(e);
                    }
                    if let Some(ac) = automation_config {
                        params["automation_config"] = serde_json::to_value(ac).unwrap_or(Value::Null);
                    }
                    if let Some(wds) = working_dirs {
                        let pruned = crate::paths::prune_working_dirs_lexical(&wds, None);
                        params["working_dirs"] = json!(pruned);
                    }
                    match self.route_rpc(&br.host, "bots.update", params) {
                        Ok(_) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không lưu được cấu hình Bot".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotDiscoverWorkingDirs { bot_ref } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    match self.route_rpc(
                        &br.host,
                        "bots.discover_working_dirs",
                        json!({ "slug": br.slug, "apply": true }),
                    ) {
                        Ok(res) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                            let added = res.get("added_count").and_then(Value::as_u64).unwrap_or(0);
                            let discovered: Vec<String> = res
                                .get("discovered")
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(Value::as_str)
                                        .map(ToString::to_string)
                                        .collect()
                                })
                                .unwrap_or_default();
                            if added > 0 {
                                self.broadcast(HubToBridge::Notice {
                                    level: "info".into(),
                                    title: format!("Đã cập nhật {added} thư mục làm việc"),
                                    detail: if discovered.is_empty() {
                                        None
                                    } else {
                                        Some(discovered.join(", "))
                                    },
                                });
                            } else {
                                self.broadcast(HubToBridge::Notice {
                                    level: "info".into(),
                                    title: "Không tìm thấy thư mục mới trong SOUL.md".into(),
                                    detail: None,
                                });
                            }
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không quét được thư mục từ SOUL.md".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotAutoDefaultsUpdate { config } => {
                match self.engine.db.set_automation_defaults(&config) {
                    Ok(_) => self.broadcast_snapshot(),
                    Err(err) => self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không lưu được cấu hình mặc định".into(),
                        detail: Some(err),
                    }),
                }
            }
            BridgeToHub::BotRefreshCatalog => {
                self.refresh_catalog_async();
            }
            BridgeToHub::BotTogglePause { bot_ref, paused } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let res = self.route_rpc(
                        &br.host,
                        "bots.set_paused",
                        json!({ "slug": br.slug, "paused": paused }),
                    );
                    if res.is_ok() && !paused {
                        self.flush_pending_wakes();
                    }
                    if !self.is_local_target(&br.host) {
                        let _ = self.sync_remote_host(&br.host);
                    }
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotOpenChat {
                bot_ref,
                chat_id,
                thread_key,
                title,
                new_chat,
                agent,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref)
                    && let Err(err) = self.open_bot_chat_with_pending_wakes(
                        &br.host,
                        &br.slug,
                        chat_id.as_deref(),
                        thread_key.as_deref(),
                        title.as_deref(),
                        new_chat,
                        agent.as_deref(),
                        false,
                        true,
                    )
                {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không mở được chat Bot".into(),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotPromoteHeadless { bot_ref, chat_id } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref)
                    && let Err(err) = self.open_bot_chat_with_pending_wakes(
                        &br.host,
                        &br.slug,
                        Some(&chat_id),
                        None,
                        None,
                        false,
                        None,
                        true,
                        true,
                    )
                {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không mở được phiên headless lên UI".into(),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotStopHeadless { bot_ref, chat_id } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    match self.route_rpc(
                        &br.host,
                        "bots.stop_headless",
                        json!({
                            "slug": br.slug,
                            "chat_id": chat_id,
                        }),
                    ) {
                        Ok(_) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => {
                            self.broadcast(HubToBridge::Notice {
                                level: "error".into(),
                                title: "Không dừng được phiên headless".into(),
                                detail: Some(err),
                            });
                        }
                    }
                }
            }
            BridgeToHub::BotOpenWorker {
                host,
                session_name,
                pane_id,
            } => {
                let _ = self.execute_ui_command(
                    UiCommandOp::FocusPane {
                        host: Some(host),
                        session_name,
                        pane_id,
                    },
                    Duration::from_secs(10),
                );
            }
            BridgeToHub::BotDelete {
                bot_ref,
                delete_folder,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let _ = self.route_rpc(
                        &br.host,
                        "bots.delete",
                        json!({ "slug": br.slug, "delete_folder": delete_folder }),
                    );
                    if !self.is_local_target(&br.host) {
                        let _ = self.sync_remote_host(&br.host);
                    }
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotRequestHomeFiles { bot_ref } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref)
                    && let Ok(val) =
                        self.route_rpc(&br.host, "bots.read_home", json!({ "slug": br.slug }))
                    && let Ok(files) = serde_json::from_value::<BotHomeFilesPayload>(val)
                {
                    self.broadcast(HubToBridge::BotHomeFiles {
                        bot_ref,
                        soul: files.soul,
                        memory: files.memory,
                    });
                }
            }
            BridgeToHub::BotSaveHomeFile {
                bot_ref,
                file,
                content,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref)
                    && let Ok(val) = self.route_rpc(
                        &br.host,
                        "bots.write_home",
                        json!({ "slug": br.slug, "file": file, "content": content }),
                    )
                    && let Ok(files) = serde_json::from_value::<BotHomeFilesPayload>(val)
                {
                    self.broadcast(HubToBridge::BotHomeFiles {
                        bot_ref,
                        soul: files.soul,
                        memory: files.memory,
                    });
                    if !self.is_local_target(&br.host) {
                        let _ = self.sync_remote_host(&br.host);
                    }
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotRequestMail { bot_ref, limit } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let lim = limit.unwrap_or(50).clamp(1, 100);
                    match self.route_rpc(
                        &br.host,
                        "mail.list_for_bot",
                        json!({ "slug": br.slug, "limit": lim }),
                    ) {
                        Ok(val) => {
                            let messages: Vec<MailMessageSummary> = val
                                .get("messages")
                                .cloned()
                                .and_then(|v| serde_json::from_value(v).ok())
                                .unwrap_or_default();
                            self.broadcast(HubToBridge::BotMail { bot_ref, messages });
                        }
                        Err(err) => {
                            self.broadcast(HubToBridge::BotMail {
                                bot_ref,
                                messages: Vec::new(),
                            });
                            self.broadcast(HubToBridge::Notice {
                                level: "info".into(),
                                title: "Hộp thư Bot".into(),
                                detail: Some(err),
                            });
                        }
                    }
                }
            }
            BridgeToHub::BotWakeMail {
                bot_ref,
                mail_id,
                wake_mode,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let mode_str = wake_mode.as_deref().unwrap_or("auto");
                    let wm = WakeMode::from_str_lossy(mode_str);
                    match self.route_rpc(
                        &br.host,
                        "mail.arm_wake",
                        json!({ "mail_id": mail_id, "wake_mode": wm.as_str() }),
                    ) {
                        Ok(val) => {
                            if let Some(mail) = val
                                .get("mail")
                                .cloned()
                                .and_then(|v| serde_json::from_value::<MailMessageSummary>(v).ok())
                            {
                                let receipt = self.deliver_bot_wake(WakeRequest {
                                    host: br.host.clone(),
                                    bot_slug: br.slug.clone(),
                                    target_chat_id: mail.to_chat_id.clone(),
                                    thread_key: mail.thread_key.clone(),
                                    title: None,
                                    mail_id: Some(mail.id.clone()),
                                    mail_summary: Some(mail.clone()),
                                    msg_type: mail.msg_type.clone(),
                                    body: mail.body.clone(),
                                    policy: WakePolicy::AutoOpen,
                                    wake_mode: wm,
                                    urgency: mail.parsed_urgency(),
                                    ack_on_push: true,
                                    hop_count: 0,
                                    timeout: Duration::from_secs(6),
                                });
                                let level = if matches!(
                                    receipt.status.as_str(),
                                    "headless_failed"
                                        | "open_failed"
                                        | "push_failed"
                                        | "skipped_paused"
                                        | "hop_capped"
                                ) {
                                    "error"
                                } else {
                                    "success"
                                };
                                self.broadcast(HubToBridge::Notice {
                                    level: level.into(),
                                    title: format!("Đánh thức {}", mail.id),
                                    detail: Some(
                                        receipt
                                            .error
                                            .clone()
                                            .unwrap_or_else(|| receipt.status.clone()),
                                    ),
                                });
                            }
                        }
                        Err(err) => {
                            self.broadcast(HubToBridge::Notice {
                                level: "error".into(),
                                title: format!("Đánh thức {mail_id} thất bại"),
                                detail: Some(err),
                            });
                        }
                    }
                    if let Ok(val) = self.route_rpc(
                        &br.host,
                        "mail.list_for_bot",
                        json!({ "slug": br.slug, "limit": 50 }),
                    ) {
                        let messages: Vec<MailMessageSummary> = val
                            .get("messages")
                            .cloned()
                            .and_then(|v| serde_json::from_value(v).ok())
                            .unwrap_or_default();
                        self.broadcast(HubToBridge::BotMail { bot_ref, messages });
                    }
                    if !self.is_local_target(&br.host) {
                        let _ = self.sync_remote_host(&br.host);
                    }
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotAckMail { bot_ref, mail_id } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    if let Err(err) =
                        self.route_rpc(&br.host, "mail.ack", json!({ "mail_id": mail_id }))
                    {
                        self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: format!("Đánh dấu đã đọc {mail_id} thất bại"),
                            detail: Some(err),
                        });
                    }
                    if let Ok(val) = self.route_rpc(
                        &br.host,
                        "mail.list_for_bot",
                        json!({ "slug": br.slug, "limit": 50 }),
                    ) {
                        let messages: Vec<MailMessageSummary> = val
                            .get("messages")
                            .cloned()
                            .and_then(|v| serde_json::from_value(v).ok())
                            .unwrap_or_default();
                        self.broadcast(HubToBridge::BotMail { bot_ref, messages });
                    }
                    if !self.is_local_target(&br.host) {
                        let _ = self.sync_remote_host(&br.host);
                    }
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotRefresh => {
                let db_map: HashMap<String, crate::db::bots::RemoteHostRecord> = self
                    .engine
                    .db
                    .list_remote_host_records()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| (cache_key(&r.name), r))
                    .collect();
                let remote_names: Vec<String> = self
                    .fleet
                    .read()
                    .unwrap()
                    .hosts
                    .iter()
                    .filter(|h| {
                        h.kind == "remote"
                            && h.state == "connected"
                            && db_map.get(&cache_key(&h.name)).is_some_and(|r| r.enabled)
                    })
                    .map(|h| h.name.clone())
                    .collect();
                if !remote_names.is_empty() {
                    std::thread::scope(|s| {
                        for name in &remote_names {
                            let h = Arc::clone(self);
                            let target = name.clone();
                            s.spawn(move || {
                                let _ = h.sync_remote_host_with_options(&target, true);
                            });
                        }
                    });
                }
                self.force_broadcast_snapshot();
            }
            BridgeToHub::BotAddItem {
                bot_ref,
                title,
                description,
                done_means,
                dispatch,
                wake_mode,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let wm = wake_mode
                        .as_deref()
                        .map(WakeMode::from_str_lossy)
                        .unwrap_or(WakeMode::Auto);
                    let res = self.create_item_and_maybe_dispatch(
                        &br.host,
                        &br.slug,
                        &title,
                        description.as_deref(),
                        done_means.as_deref(),
                        None,
                        None,
                        None,
                        dispatch,
                        wm,
                        "owner",
                    );
                    if let Err(err) = res {
                        self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không tạo được Work Item".into(),
                            detail: Some(err),
                        });
                    }
                }
            }
            BridgeToHub::BotUpdateItemStatus {
                bot_ref,
                item_id,
                status,
                reason,
                force,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let res = self.route_rpc(
                        &br.host,
                        "items.set",
                        json!({
                            "id": item_id,
                            "status": status,
                            "reason": reason,
                            "force": force,
                        }),
                    );
                    match res {
                        Ok(_) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không cập nhật được Work Item".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotWorkerStop { host: _, dispatch_id } => {
                if let Err(err) = self.stop_worker(&dispatch_id) {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không dừng được worker".into(),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotWorkerRelease {
                host: _,
                dispatch_id,
                force,
                delete_branch,
            } => {
                if let Err(err) = self.release_worker(&dispatch_id, "released", force, delete_branch) {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không release được worker".into(),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotAutoCreate {
                bot_ref,
                name,
                description,
                trigger_kind,
                trigger_spec,
                prompt,
                target_chat_mode,
                exec_config,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let res = self.route_rpc(
                        &br.host,
                        "auto.create",
                        json!({
                            "slug": br.slug,
                            "name": name,
                            "description": description.unwrap_or_default(),
                            "trigger_kind": trigger_kind,
                            "trigger_spec": trigger_spec,
                            "prompt": prompt,
                            "target_chat_mode": target_chat_mode,
                            "exec_config": exec_config,
                        }),
                    );
                    match res {
                        Ok(_) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không tạo được Automation".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotAutoUpdate {
                bot_ref,
                automation_id,
                name,
                description,
                trigger_kind,
                trigger_spec,
                prompt,
                target_chat_mode,
                enabled,
                exec_config,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let mut params = json!({
                        "id": automation_id,
                        "name": name,
                        "trigger_kind": trigger_kind,
                        "trigger_spec": trigger_spec,
                        "prompt": prompt,
                    });
                    if let Some(d) = description {
                        params["description"] = json!(d);
                    }
                    if let Some(mode) = target_chat_mode {
                        params["target_chat_mode"] = json!(mode);
                    }
                    if let Some(en) = enabled {
                        params["enabled"] = json!(en);
                    }
                    if let Some(ec) = exec_config {
                        params["exec_config"] = serde_json::to_value(ec).unwrap_or(Value::Null);
                    }
                    match self.route_rpc(&br.host, "auto.update", params) {
                        Ok(_) => {
                            self.scheduler_state
                                .lock()
                                .unwrap()
                                .clear_look_around_fp(&automation_id);
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không cập nhật được Automation".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotAutoToggle {
                bot_ref,
                automation_id,
                enabled,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    match self.route_rpc(
                        &br.host,
                        "auto.toggle",
                        json!({ "id": automation_id, "enabled": enabled }),
                    ) {
                        Ok(_) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không bật/tắt được Automation".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotAutoRunNow {
                bot_ref,
                automation_id,
            } => {
                let target_host = tern_bot_proto::BotRef::parse(&bot_ref)
                    .map(|br| br.host)
                    .unwrap_or_else(|_| "local".into());
                let h = Arc::clone(self);
                std::thread::spawn(move || {
                    let res = if h.is_local_target(&target_host) {
                        match h.engine.db.get_automation(&automation_id) {
                            Ok(Some(auto)) => {
                                execute_automation_now(&h, &h.scheduler_state, &auto).map(|_| ())
                            }
                            Ok(None) => Err(format!("automation_not_found: '{automation_id}'")),
                            Err(err) => Err(err),
                        }
                    } else {
                        match h.route_rpc(&target_host, "auto.run_now", json!({ "id": automation_id })) {
                            Ok(_) => {
                                let _ = h.sync_remote_host(&target_host);
                                h.broadcast_snapshot();
                                Ok(())
                            }
                            Err(err) => Err(err),
                        }
                    };
                    if let Err(err) = res {
                        h.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Automation thất bại".into(),
                            detail: Some(err),
                        });
                    }
                });
            }
            BridgeToHub::BotAutoDelete {
                bot_ref,
                automation_id,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    match self.route_rpc(&br.host, "auto.delete", json!({ "id": automation_id })) {
                        Ok(_) => {
                            if !self.is_local_target(&br.host) {
                                let _ = self.sync_remote_host(&br.host);
                            }
                            self.broadcast_snapshot();
                        }
                        Err(err) => self.broadcast(HubToBridge::Notice {
                            level: "error".into(),
                            title: "Không xóa được Automation".into(),
                            detail: Some(err),
                        }),
                    }
                }
            }
            BridgeToHub::BotGroupCreate { name, members } => {
                match self.engine.handle_rpc(RpcRequest {
                    id: "ui".into(),
                    method: "groups.create".into(),
                    params: json!({ "name": name, "members": members }),
                }) {
                    r if r.ok => self.broadcast_snapshot(),
                    r => self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không tạo được Bot Group".into(),
                        detail: r.error.map(|e| e.message),
                    }),
                }
            }
            BridgeToHub::BotGroupPost {
                group_id,
                from,
                text,
            } => {
                let author_kind = if from == "owner" || from.is_empty() {
                    "owner"
                } else {
                    "bot"
                };
                if let Err(err) = post_group_message(self, &group_id, author_kind, &from, &text, 0)
                {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không gửi được tin nhắn nhóm".into(),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotGroupDelete { group_id } => {
                match self.engine.handle_rpc(RpcRequest {
                    id: "ui".into(),
                    method: "groups.delete".into(),
                    params: json!({ "id": group_id }),
                }) {
                    r if r.ok => self.broadcast_snapshot(),
                    r => self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: "Không xóa được Bot Group".into(),
                        detail: r.error.map(|e| e.message),
                    }),
                }
            }
            BridgeToHub::BotConnectorToggle {
                bot_ref,
                connector_id,
                enabled,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let _ = self.route_rpc(
                        &br.host,
                        "connectors.toggle",
                        json!({ "id": connector_id, "enabled": enabled }),
                    );
                    self.connector_mgr.reconcile(self);
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotMemberSetAllowed {
                bot_ref,
                member_id,
                allowed,
            } => {
                if let Ok(br) = tern_bot_proto::BotRef::parse(&bot_ref) {
                    let _ = self.route_rpc(
                        &br.host,
                        "members.set_allowed",
                        json!({ "id": member_id, "allowed": allowed }),
                    );
                    self.broadcast_snapshot();
                }
            }
            BridgeToHub::BotHostSetEnabled { host_name, enabled } => {
                if let Err(err) = self.set_host_enabled(&host_name, enabled) {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: format!("Không đổi được trạng thái host {host_name}"),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotHostUpdate { host_name, force } => {
                if let Err(err) = self.update_host(&host_name, force) {
                    self.broadcast(HubToBridge::Notice {
                        level: "error".into(),
                        title: format!("Không cập nhật được host {host_name}"),
                        detail: Some(err),
                    });
                }
            }
            BridgeToHub::BotHostUpdateAll { force } => {
                let started = self.update_all_enabled_hosts(force);
                if started.is_empty() {
                    self.broadcast(HubToBridge::Notice {
                        level: "info".into(),
                        title: "Tất cả host đã cập nhật".into(),
                        detail: None,
                    });
                }
            }
        }
    }

    fn fail_worker_start(&self, dispatch_id: &str, error: &str) {
        let _ = self.engine.db.fail_dispatch_start(dispatch_id, error);
        self.broadcast_snapshot();
    }

    pub fn start_worker(self: &Arc<Self>, params: &Value) -> Result<Value, String> {
        let req_host = params
            .get("host")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        let is_remote = req_host.map(|h| !self.is_local_target(h)).unwrap_or(false);
        let no_wait_ui = params
            .get("no_wait_ui")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || params.get("mode").and_then(Value::as_str) == Some("headless");

        if !is_remote {
            let prep_val = self.engine.handle_rpc(RpcRequest {
                id: "hub_ws".into(),
                method: "workers.prepare_start".into(),
                params: params.clone(),
            });
            if !prep_val.ok {
                let err = prep_val.error.unwrap();
                return Err(format!("{}: {}", err.code, err.message));
            }
            let prep: WorkerStartPrepared = serde_json::from_value(prep_val.result.unwrap())
                .map_err(|e| format!("decode worker prep failed: {e}"))?;
            let dispatch_id = prep.dispatch.id.clone();

            if !no_wait_ui && self.has_bridge_subscriber() {
                if let Some(reuse_pid) = prep.reuse_pane_id {
                    if let Err(err) = self.execute_ui_command(
                        UiCommandOp::SendToPane {
                            pane_id: reuse_pid,
                            text: prep.initial_prompt.clone(),
                            use_agent_ask: true,
                            allow_when_working: false,
                        },
                        Duration::from_secs(10),
                    ) {
                        self.fail_worker_start(&dispatch_id, &err);
                        return Err(err);
                    }
                } else {
                    let ack = match self.execute_ui_command(prep.op, Duration::from_secs(15)) {
                        Ok(ack) => ack,
                        Err(err) => {
                            self.fail_worker_start(&dispatch_id, &err);
                            return Err(err);
                        }
                    };
                    if let Err(err) = self.engine.db.bind_dispatch_pane(
                        &dispatch_id,
                        Some(&format!("orch:{}", prep.dispatch.run_id)),
                        ack.pane_id,
                        None,
                    ) {
                        self.fail_worker_start(&dispatch_id, &err);
                        return Err(err);
                    }
                }
            }
            let final_disp = self
                .engine
                .db
                .get_dispatch(&dispatch_id)?
                .unwrap_or(prep.dispatch);
            self.broadcast_snapshot();
            return Ok(json!({ "dispatch": final_disp }));
        }

        // Remote host dispatch: track task & dispatch in local orchestrator DB, materialize worktree/prompt on remote host.
        let target_host = req_host.unwrap().to_string();
        let run_id = params
            .get("run_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "invalid_params: missing 'run_id'".to_string())?;
        let run = self
            .engine
            .db
            .get_run_detail(run_id)?
            .ok_or_else(|| format!("run_not_found: '{run_id}'"))?;

        let task = if let Some(tid) = params.get("task_id").and_then(Value::as_str) {
            self.engine
                .db
                .get_task(tid)?
                .ok_or_else(|| format!("task_not_found: '{tid}'"))?
        } else {
            let spec = params
                .get("spec")
                .and_then(Value::as_str)
                .ok_or_else(|| "invalid_params: missing 'task_id' or 'spec'".to_string())?;
            self.engine.db.create_task(crate::db::orch::NewTaskInput {
                run_id: run.id.clone(),
                title: params
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                spec: spec.to_string(),
                target_host: target_host.clone(),
                repo_path: params
                    .get("repo_path")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                agent: params
                    .get("agent")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                worktree_mode: params
                    .get("worktree")
                    .and_then(Value::as_str)
                    .unwrap_or("keep")
                    .to_string(),
                deps: vec![],
                depth: params.get("depth").and_then(Value::as_i64).unwrap_or(0),
                auto_dispatch: false,
                item_id: params.get("item_id").and_then(Value::as_i64),
            })?
        };

        let dispatch_id = format!(
            "dsp_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        let execution_mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("tern_pane")
            .to_string();
        let explicit_agent = params.get("agent").and_then(Value::as_str);
        let explicit_model = params
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let explicit_effort = params
            .get("effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let wt_mode = params
            .get("worktree")
            .and_then(Value::as_str)
            .unwrap_or(&task.worktree_mode);
        let base_cwd = task
            .repo_path
            .clone()
            .unwrap_or_else(|| "~".to_string());

        let reuse_prev = match params
            .get("reuse_dispatch")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            Some(rd) => Some(
                self.engine
                    .db
                    .get_dispatch(rd)?
                    .ok_or_else(|| format!("dispatch_not_found: '{rd}'"))?,
            ),
            None => None,
        };
        // A retry keeps working in the workspace of the dispatch it retries, as local starts do.
        let (work_cwd, wt_path, branch) = if let Some(prev) = &reuse_prev {
            if explicit_model.is_some() || explicit_effort.is_some() {
                return Err("cannot_override_model_on_reused_terminal: omit --model/--effort when reusing dispatch".into());
            }
            (
                prev.worktree_path.clone().unwrap_or(base_cwd),
                prev.worktree_path.clone(),
                prev.git_branch.clone(),
            )
        } else if wt_mode == "new" {
            let wt_res = self.route_rpc(
                &target_host,
                "worktree.create",
                json!({ "repo_path": base_cwd, "dispatch_id": dispatch_id }),
            )?;
            let wtp = wt_res
                .get("worktree_path")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let br = wt_res
                .get("branch")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            (wtp.clone().unwrap_or(base_cwd), wtp, br)
        } else {
            (base_cwd, None, None)
        };

        let (agent, model, effort) = if let Some(prev) = &reuse_prev {
            (prev.agent.clone(), prev.model.clone(), prev.effort.clone())
        } else if let Some(bot) = self
            .engine
            .db
            .list_bot_records()
            .ok()
            .and_then(|v| v.into_iter().find(|b| b.id == run.bot_id))
        {
            self.engine.resolve_worker_exec_profile(
                &run,
                &bot,
                task.agent.as_deref(),
                explicit_agent,
                explicit_model,
                explicit_effort,
            )?
        } else {
            let a = explicit_agent
                .or(task.agent.as_deref())
                .or(run.worker_agent.as_deref())
                .unwrap_or("omp")
                .to_string();
            (
                a,
                explicit_model.map(ToString::to_string),
                explicit_effort.map(ToString::to_string),
            )
        };

        // [omp-persistent:start]
        let omp_p_cfg = crate::omp_persistent::parse_persistent_params(params);
        // [omp-persistent:end]
        let prompt_res = self
            .route_rpc(
                &target_host,
                "workers.write_prompt",
                json!({
                    "bot_slug": "worker",
                    "dispatch_id": dispatch_id,
                    "run_id": run.id,
                    "task_id": task.id,
                    "spec": task.spec,
                    "cwd": work_cwd,
                    "reply_to": format!("bot:{}", run.bot_ref),
                    // [omp-persistent:start]
                    "agent": agent,
                    "linked_item_id": task.item_id,
                    "omp_persistent": omp_p_cfg,
                    // [omp-persistent:end]
                }),
            )
            .ok();
        // [omp-persistent:start]
        let omp_ext_path = prompt_res
            .as_ref()
            .and_then(|v| v.get("omp_extension_file"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from);
        // [omp-persistent:end]
        let prompt_file = prompt_res
            .as_ref()
            .and_then(|v| v.get("prompt_file"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let initial_prompt = prompt_res
            .as_ref()
            .and_then(|v| v.get("initial_prompt"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                format!(
                    "Execute task `{}`: {}",
                    task.id, task.spec
                )
            });

        let sess_name = format!("orch:{}", run.id);
        let dispatch = self.engine.db.create_dispatch(NewDispatchInput {
            id: dispatch_id.clone(),
            run_id: run.id.clone(),
            task_id: task.id.clone(),
            creator_dispatch_id: params
                .get("creator_dispatch_id")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            target_host: target_host.clone(),
            ownership: "remote".into(),
            remote_dispatch_id: None,
            agent: agent.clone(),
            model: model.clone(),
            effort: effort.clone(),
            execution_mode: execution_mode.clone(),
            tern_session_name: Some(sess_name.clone()),
            tern_pane_id: None,
            worktree_path: wt_path,
            git_branch: branch,
            prompt_file: prompt_file.clone(),
        })?;

        if !no_wait_ui && self.has_bridge_subscriber() {
            let launch = crate::adapters::build_worker_launch_spec(
                &agent,
                model.as_deref(),
                effort.as_deref(),
                None,
                // [omp-persistent]
                omp_ext_path.as_deref(),
                Path::new(&work_cwd),
                Path::new(prompt_file.as_deref().unwrap_or("")),
                &self.engine.paths.root,
                &run.id,
                &task.id,
                &dispatch_id,
                &execution_mode,
                Some(initial_prompt.clone()),
            );
            let worker_tab_title = if task.title.trim().is_empty() {
                format!("Worker: {}", dispatch_id)
            } else {
                format!("Worker: {}", task.title.trim())
            };
            let mut remote_env = launch.env;
            remote_env.remove("TERN_BOT_DATA_DIR");
            let ack = match self.execute_ui_command(
                UiCommandOp::SpawnWorkerPane {
                    host: target_host,
                    session_name: sess_name.clone(),
                    cwd: work_cwd,
                    program: launch.program,
                    args: launch.args,
                    env: remote_env,
                    use_tern_native_agent: launch.use_tern_native_agent,
                    initial_prompt: launch.initial_prompt,
                    focus: params.get("focus").and_then(Value::as_bool).unwrap_or(false),
                    tab_title: Some(worker_tab_title),
                },
                Duration::from_secs(18),
            ) {
                Ok(ack) => ack,
                Err(err) => {
                    self.fail_worker_start(&dispatch_id, &err);
                    return Err(err);
                }
            };
            if let Err(err) = self.engine.db.bind_dispatch_pane(
                &dispatch_id,
                Some(&sess_name),
                ack.pane_id,
                None,
            ) {
                self.fail_worker_start(&dispatch_id, &err);
                return Err(err);
            }
        }

        let final_disp = self
            .engine
            .db
            .get_dispatch(&dispatch_id)?
            .unwrap_or(dispatch);
        self.broadcast_snapshot();
        Ok(json!({ "dispatch": final_disp }))
    }

    pub fn settle_worker(self: &Arc<Self>, params: &Value) -> Result<Value, String> {
        let resp = self.engine.handle_rpc(RpcRequest {
            id: "hub_settle".into(),
            method: "workers.settle".into(),
            params: params.clone(),
        });
        if !resp.ok {
            let err = resp.error.unwrap();
            return Err(format!("{}: {}", err.code, err.message));
        }
        let val = resp.result.unwrap_or(Value::Null);
        if let Some(auto_tasks) = val.get("auto_dispatch_tasks").and_then(Value::as_array) {
            for t in auto_tasks {
                if let (Some(rid), Some(tid)) = (
                    t.get("run_id").and_then(Value::as_str),
                    t.get("id").and_then(Value::as_str),
                ) {
                    let h = Arc::clone(self);
                    let run_id = rid.to_string();
                    let task_id = tid.to_string();
                    let host = t
                        .get("target_host")
                        .and_then(Value::as_str)
                        .unwrap_or("local")
                        .to_string();
                    std::thread::spawn(move || {
                        let _ = h.start_worker(&json!({
                            "run_id": run_id,
                            "task_id": task_id,
                            "host": host,
                        }));
                    });
                }
            }
        }
        self.notify_mail_change();
        if let Some(mail) = val.get("mail")
            && let Some(to_addr) = mail.get("to_addr").and_then(Value::as_str)
            && let Some(rest) = to_addr.strip_prefix("bot:")
        {
            let (host, slug) = rest
                .split_once('/')
                .unwrap_or(("local", rest));
            let mail_id = mail.get("id").and_then(Value::as_str).map(ToString::to_string);
            let dispatch_id = val
                .get("dispatch")
                .and_then(|d| d.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("worker");
            let outcome = params
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("done");
            let subject = mail
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or("Worker done");
            let body = mail.get("body").and_then(Value::as_str).unwrap_or("");
            let wake_body = format!(
                "[Worker {dispatch_id} settled ({outcome}): {subject}]\n{body}"
            );
            let _ = self.deliver_bot_wake(WakeRequest {
                host: host.to_string(),
                bot_slug: slug.to_string(),
                target_chat_id: None,
                thread_key: mail.get("item_id").and_then(Value::as_i64).map(|id| format!("item:{id}")),
                title: None,
                mail_id,
                mail_summary: serde_json::from_value::<MailMessageSummary>(mail.clone()).ok(),
                msg_type: "worker_done".into(),
                body: wake_body,
                policy: WakePolicy::NudgeIfOpen,
                wake_mode: WakeMode::NudgeIfOpen,
                urgency: MailUrgency::Immediate,
                ack_on_push: false,
                hop_count: 0,
                timeout: Duration::from_secs(6),
            });
        }
        self.broadcast_snapshot();
        Ok(val)
    }

    pub fn stop_worker(self: &Arc<Self>, dispatch_id: &str) -> Result<Value, String> {
        let d = self
            .engine
            .db
            .get_dispatch(dispatch_id)?
            .ok_or_else(|| format!("dispatch_not_found: '{dispatch_id}'"))?;
        if let Some(pid) = d.tern_pane_id
            && self.has_bridge_subscriber()
        {
            let _ = self.execute_ui_command(
                UiCommandOp::InterruptPane { pane_id: pid },
                Duration::from_secs(8),
            );
        }
        let updated = self
            .engine
            .db
            .update_dispatch_progress(dispatch_id, None, Some("interrupted"))?;
        self.broadcast_snapshot();
        Ok(json!({ "dispatch": updated }))
    }

    pub fn release_worker(
        self: &Arc<Self>,
        dispatch_id: &str,
        target_status: &str,
        force: bool,
        delete_branch: bool,
    ) -> Result<Value, String> {
        let d = self
            .engine
            .db
            .get_dispatch(dispatch_id)?
            .ok_or_else(|| format!("dispatch_not_found: '{dispatch_id}'"))?;
        let task = self.engine.db.get_task(&d.task_id)?;
        let run = self.engine.db.get_run_detail(&d.run_id)?;
        let repo_path = task
            .and_then(|t| t.repo_path)
            .or_else(|| run.map(|r| r.cwd))
            .unwrap_or_else(|| ".".into());

        if target_status == "released" || target_status == "abandoned" {
            if let Some(wt) = &d.worktree_path {
                let wt_out = self.route_rpc(
                    &d.target_host,
                    "worktree.release",
                    json!({
                        "repo_path": repo_path,
                        "worktree_path": wt,
                        "branch": d.git_branch,
                        "force": force,
                        "delete_branch": delete_branch,
                    }),
                )?;
                if wt_out.get("preserved_dirty").and_then(Value::as_bool) == Some(true) {
                    return Ok(json!({
                        "released": false,
                        "worktree_preserved_dirty": true,
                        "dispatch": d,
                    }));
                }
            }
            if let Some(pid) = d.tern_pane_id
                && self.has_bridge_subscriber()
            {
                let _ = self.execute_ui_command(
                    UiCommandOp::ClosePane { pane_id: pid },
                    Duration::from_secs(8),
                );
            }
        }
        let updated = self
            .engine
            .db
            .mark_dispatch_released(dispatch_id, target_status)?;
        self.broadcast_snapshot();
        Ok(json!({
            "released": true,
            "worktree_preserved_dirty": false,
            "dispatch": updated,
        }))
    }

    pub fn is_scoped_gateway_host(&self, host_name: &str) -> bool {
        if find_gateway_host(&self.engine.paths, host_name).is_some() {
            return true;
        }
        self.engine
            .db
            .get_remote_host(host_name)
            .ok()
            .flatten()
            .is_some_and(|r| r.transport == HostTransportKind::ScopedGateway)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_bot_chat_with_pending_wakes(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        chat_id: Option<&str>,
        thread_key: Option<&str>,
        title: Option<&str>,
        new_chat: bool,
        agent: Option<&str>,
        promote_headless: bool,
        focus: bool,
    ) -> Result<Value, String> {
        if !self.has_bridge_subscriber() {
            return Err("no_window_bridge: Tern window plugin is not attached".into());
        }
        let canonical_host = self.canonical_host_name(host);
        if self.is_scoped_gateway_host(&canonical_host) {
            let bot_ref = format!("{canonical_host}/{bot_slug}");
            let mut args = vec!["chat-remote".to_string(), bot_ref.clone()];
            if let Some(tk) = thread_key.and_then(sanitize_thread_key) {
                args.push("--thread".into());
                args.push(tk);
            }
            let ack = self.execute_ui_command(
                UiCommandOp::OpenBotChat {
                    host: "local".into(),
                    bot_slug: bot_slug.to_string(),
                    chat_id: chat_id.unwrap_or("").to_string(),
                    session_name: format!("gw:{canonical_host}/{bot_slug}"),
                    cwd: String::new(),
                    program: "tern-bot".into(),
                    args,
                    env: HashMap::new(),
                    use_tern_native_agent: false,
                    initial_prompt: None,
                    existing_pane_id: None,
                    focus,
                    tab_title: title
                        .map(ToString::to_string)
                        .or_else(|| Some(format!("Gateway · {bot_ref}"))),
                },
                Duration::from_secs(12),
            )?;
            return Ok(json!({
                "opened": true,
                "pane_id": ack.pane_id,
                "mode": "scoped_gateway_remote_cli",
            }));
        }
        let is_local = self.is_local_target(&canonical_host);
        let clean_tk = thread_key.and_then(sanitize_thread_key);
        let title_hint = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| clean_tk.as_deref().map(|tk| thread_chat_title(tk, None)));

        let mut target_chat: Option<BotChatSummary> = if new_chat {
            None
        } else if let Some(cid) = chat_id.filter(|s| !s.trim().is_empty()) {
            self.get_chat_by_id_any_host(&canonical_host, bot_slug, cid)
        } else if let Some(ref tk) = clean_tk {
            self.resolve_thread_chat_rpc(
                &canonical_host,
                bot_slug,
                tk,
                title_hint.as_deref(),
                true,
            )
        } else {
            self.resolve_home_chat(&canonical_host, bot_slug)
        };
        if !new_chat
            && target_chat.is_none()
            && let Some(ref tk) = clean_tk
        {
            target_chat = self.resolve_thread_chat_rpc(
                &canonical_host,
                bot_slug,
                tk,
                title_hint.as_deref(),
                true,
            );
        }

        let resolved_chat_id = target_chat
            .as_ref()
            .map(|c| c.id.clone())
            .or_else(|| chat_id.filter(|s| !s.trim().is_empty()).map(ToString::to_string));
        let eff_thread_key = clean_tk
            .clone()
            .or_else(|| target_chat.as_ref().and_then(|c| c.thread_key.clone()))
            .unwrap_or_else(|| "home".to_string());
        let is_home_chat = target_chat
            .as_ref()
            .is_some_and(|c| c.kind == "home" || c.thread_key.as_deref() == Some("home"))
            || (!new_chat && eff_thread_key == "home");

        if promote_headless
            && let Some(ref cid) = resolved_chat_id
        {
            let prep_val = self.route_rpc(
                &canonical_host,
                "bots.prepare_promote_headless",
                json!({
                    "slug": bot_slug,
                    "chat_id": cid,
                    "focus": focus,
                }),
            )?;
            let prep: OpenChatPrepared = serde_json::from_value(prep_val)
                .map_err(|e| format!("decode promote headless: {e}"))?;
            let is_promote_live = matches!(&prep.op, UiCommandOp::PromoteHeadlessPane { .. });
            if is_promote_live {
                let chat_out = prep.chat.clone();
                if let Ok(pid_opt) = self.dispatch_prepared_chat(&canonical_host, prep) {
                    return Ok(json!({
                        "chat": chat_out,
                        "pane_id": pid_opt,
                        "opened": true,
                        "mode": "headless_promote_live",
                    }));
                }
                // Live pane vanished mid-promotion (headless_pane_gone race); fall through to resume.
            } else {
                let is_headless_attach = matches!(
                    &prep.op,
                    UiCommandOp::OpenBotChat { args, .. }
                        if args.iter().any(|a| a == "headless-attach")
                );
                if is_headless_attach {
                    let chat_out = prep.chat.clone();
                    let pid_opt = self.dispatch_prepared_chat(&canonical_host, prep)?;
                    return Ok(json!({
                        "chat": chat_out,
                        "pane_id": pid_opt,
                        "opened": true,
                        "mode": "headless_attach",
                    }));
                }
            }
        }

        let live_pane = if new_chat {
            None
        } else {
            self.find_live_pane_for_chat(
                &canonical_host,
                bot_slug,
                target_chat.as_ref(),
                is_home_chat,
            )
        };

        if let Some((_, state)) = live_pane {
            let prep_val = self.route_rpc(
                &canonical_host,
                "bots.prepare_open_chat",
                json!({
                    "slug": bot_slug,
                    "chat_id": resolved_chat_id,
                    "new_chat": false,
                    "title": title_hint,
                    "agent": agent,
                    "focus": focus,
                }),
            )?;
            let prep: OpenChatPrepared = serde_json::from_value(prep_val)
                .map_err(|e| format!("decode open chat: {e}"))?;
            let chat_out = prep.chat.clone();
            let pid_opt = self.dispatch_prepared_chat(&canonical_host, prep)?;
            if state == LivePaneState::Idle {
                self.dirty_wake_targets
                    .lock()
                    .unwrap()
                    .insert((canonical_host.clone(), bot_slug.to_ascii_lowercase()));
                self.flush_pending_wakes();
            }
            return Ok(json!({
                "chat": chat_out,
                "pane_id": pid_opt,
                "opened": true,
                "mode": "focus_existing",
            }));
        }

        let mut claimed: Vec<MailMessageSummary> = Vec::new();
        if !new_chat {
            let to_addr = format!("bot:{canonical_host}/{bot_slug}");
            let chat_tk = target_chat
                .as_ref()
                .and_then(|c| {
                    if c.kind == "home" {
                        Some("home")
                    } else {
                        c.thread_key.as_deref()
                    }
                })
                .or(clean_tk.as_deref());
            let pending = if let Some(cid) = resolved_chat_id.as_deref() {
                if is_local {
                    self.engine
                        .db
                        .list_pending_wakes_for_chat(&to_addr, cid, chat_tk, MAX_WAKE_ATTEMPTS, 50)
                        .unwrap_or_default()
                } else {
                    self.route_rpc(
                        &canonical_host,
                        "mail.pending_wakes",
                        json!({
                            "bot_slug": bot_slug,
                            "chat_id": cid,
                            "thread_key": chat_tk,
                            "max_attempts": MAX_WAKE_ATTEMPTS,
                            "limit": 50,
                        }),
                    )
                    .ok()
                    .and_then(|v| {
                        serde_json::from_value::<Vec<MailMessageSummary>>(v.get("messages")?.clone())
                            .ok()
                    })
                    .unwrap_or_default()
                }
            } else if is_local {
                self.engine
                    .db
                    .list_pending_wakes(Some(&to_addr), Some(&eff_thread_key), MAX_WAKE_ATTEMPTS, 50)
                    .unwrap_or_default()
            } else {
                self.route_rpc(
                    &canonical_host,
                    "mail.pending_wakes",
                    json!({
                        "bot_slug": bot_slug,
                        "thread_key": eff_thread_key,
                        "max_attempts": MAX_WAKE_ATTEMPTS,
                        "limit": 50,
                    }),
                )
                .ok()
                .and_then(|v| {
                    serde_json::from_value::<Vec<MailMessageSummary>>(v.get("messages")?.clone()).ok()
                })
                .unwrap_or_default()
            };
            if !pending.is_empty() {
                let ids: Vec<String> = pending.iter().map(|m| m.id.clone()).collect();
                claimed = if is_local {
                    self.engine.db.claim_pending_wakes(&ids).unwrap_or_default()
                } else {
                    self.route_rpc(&canonical_host, "mail.claim_wakes", json!({ "mail_ids": ids }))
                        .ok()
                        .and_then(|v| {
                            serde_json::from_value::<Vec<MailMessageSummary>>(
                                v.get("messages")?.clone(),
                            )
                            .ok()
                        })
                        .unwrap_or_default()
                };
            }
        }
        let bot_ref = format!("{canonical_host}/{bot_slug}");
        let (initial_prompt, passive_open_ids) = if claimed.is_empty() {
            (None, Vec::new())
        } else {
            let (p, pids) = self.build_claimed_wake_prompt_with_passive(
                &canonical_host,
                &bot_slug,
                &claimed,
                &bot_ref,
            );
            (Some(p), pids)
        };
        let claimed_ids: Vec<String> = claimed.iter().map(|m| m.id.clone()).collect();

        let prep_res = self
            .route_rpc(
                &canonical_host,
                "bots.prepare_open_chat",
                json!({
                    "slug": bot_slug,
                    "chat_id": resolved_chat_id,
                    "new_chat": new_chat,
                    "title": title_hint,
                    "initial_prompt": initial_prompt,
                    "agent": agent,
                    "focus": focus,
                }),
            )
            .and_then(|v| {
                serde_json::from_value::<OpenChatPrepared>(v)
                    .map_err(|e| format!("decode open chat: {e}"))
            });
        let mut prep = match prep_res {
            Ok(p) => p,
            Err(err) => {
                if !claimed_ids.is_empty() {
                    if is_local {
                        let _ = self.engine.db.requeue_or_fail_wakes(
                            &claimed_ids,
                            &err,
                            MAX_WAKE_ATTEMPTS,
                        );
                    } else {
                        let _ = self.route_rpc(
                            &canonical_host,
                            "mail.requeue_wakes",
                            json!({
                                "mail_ids": claimed_ids,
                                "error": err,
                                "max_attempts": MAX_WAKE_ATTEMPTS,
                            }),
                        );
                    }
                }
                return Err(err);
            }
        };
        if let UiCommandOp::OpenBotChat {
            existing_pane_id, ..
        } = &mut prep.op
        {
            *existing_pane_id = None;
        }
        let chat_out = prep.chat.clone();
        match self.dispatch_prepared_chat(&canonical_host, prep) {
            Ok(pid_opt) => {
                if !claimed_ids.is_empty() {
                    let tag = pid_opt
                        .map(|p| format!("pane:{p}"))
                        .unwrap_or_else(|| "gui_open".into());
                    let ack = claimed.iter().all(|m| m.msg_type != "worker_done");
                    if is_local {
                        let _ = self.engine.db.mark_wakes_delivered(&claimed_ids, &tag, ack);
                    } else {
                        let _ = self.route_rpc(
                            &canonical_host,
                            "mail.mark_wakes_delivered",
                            json!({
                                "mail_ids": claimed_ids,
                                "delivery_tag": tag,
                                "ack": ack,
                            }),
                        );
                    }
                    self.ack_passive_notes(&canonical_host, &passive_open_ids, &tag);
                }
                Ok(json!({
                    "chat": chat_out,
                    "pane_id": pid_opt,
                    "opened": true,
                    "delivered_mail_ids": claimed_ids,
                }))
            }
            Err(err) => {
                if !claimed_ids.is_empty() {
                    if is_local {
                        let _ = self.engine.db.requeue_or_fail_wakes(
                            &claimed_ids,
                            &err,
                            MAX_WAKE_ATTEMPTS,
                        );
                    } else {
                        let _ = self.route_rpc(
                            &canonical_host,
                            "mail.requeue_wakes",
                            json!({
                                "mail_ids": claimed_ids,
                                "error": err,
                                "max_attempts": MAX_WAKE_ATTEMPTS,
                            }),
                        );
                    }
                }
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_item_and_maybe_dispatch(
        self: &Arc<Self>,
        host: &str,
        bot_slug: &str,
        title: &str,
        description: Option<&str>,
        done_means: Option<&str>,
        status: Option<&str>,
        origin_chat_id: Option<&str>,
        pane_id: Option<u64>,
        dispatch: bool,
        wake_mode: WakeMode,
        from_addr: &str,
    ) -> Result<Value, String> {
        let canonical_host = self.canonical_host_name(host);
        let item_res = self.route_rpc(
            &canonical_host,
            "items.add",
            json!({
                "slug": bot_slug,
                "title": title,
                "description": description,
                "done_means": done_means,
                "status": status.unwrap_or("planned"),
                "origin_chat_id": origin_chat_id,
                "pane_id": pane_id,
            }),
        )?;
        let item_val = item_res.get("item").cloned().unwrap_or(Value::Null);
        let mut mail_val = Value::Null;
        let mut delivery_val = Value::Null;

        if dispatch
            && let Some(item_id) = item_val.get("id").and_then(Value::as_i64)
        {
            let mut body_parts = vec![format!("# Work Item #{item_id}: {title}")];
            if let Some(d) = description.map(str::trim).filter(|s| !s.is_empty()) {
                body_parts.push(d.to_string());
            }
            if let Some(dm) = done_means.map(str::trim).filter(|s| !s.is_empty()) {
                body_parts.push(format!("Done means: {dm}"));
            }
            body_parts.push(format!(
                "Inspect details with: `{} item show {item_id}`",
                crate::preamble::CLI_BIN
            ));
            let body = body_parts.join("\n\n");
            let thread_key = format!("item:{item_id}");
            let to_addr = format!("bot:{canonical_host}/{bot_slug}");
            let send_val = self.route_rpc(
                &canonical_host,
                "mail.send",
                json!({
                    "from": from_addr,
                    "to": to_addr,
                    "item_id": item_id,
                    "thread_key": thread_key,
                    "msg_type": "note",
                    "subject": title,
                    "body": body,
                    "wake_state": "pending",
                    "wake_mode": wake_mode.as_str(),
                }),
            )?;
            self.notify_mail_change();
            mail_val = send_val.get("mail").cloned().unwrap_or(Value::Null);
            let mail_summary: Option<MailMessageSummary> =
                serde_json::from_value(mail_val.clone()).ok();
            let mail_id = mail_summary.as_ref().map(|m| m.id.clone());
            let receipt = self.deliver_bot_wake(WakeRequest {
                host: canonical_host.clone(),
                bot_slug: bot_slug.to_string(),
                target_chat_id: None,
                thread_key: Some(thread_key),
                title: Some(format!("Item #{item_id}")),
                mail_id,
                mail_summary,
                msg_type: "note".into(),
                body,
                policy: WakePolicy::AutoOpen,
                wake_mode,
                urgency: MailUrgency::Normal,
                ack_on_push: true,
                hop_count: 0,
                timeout: Duration::from_secs(6),
            });
            delivery_val = serde_json::to_value(receipt).unwrap_or(Value::Null);
        }

        if !self.is_local_target(&canonical_host) {
            let _ = self.sync_remote_host(&canonical_host);
        }
        self.broadcast_snapshot();

        let mut out = json!({ "item": item_val });
        if !mail_val.is_null() {
            out["mail"] = mail_val;
        }
        if !delivery_val.is_null() {
            out["delivery"] = delivery_val;
        }
        Ok(out)
    }

    pub fn handle_daemon_rpc(self: &Arc<Self>, req: RpcRequest) -> RpcResponse {
        let id = req.id.clone();
        match req.method.as_str() {
            "hub.snapshot" => {
                let snap = self.build_bots_snapshot();
                RpcResponse::ok(id, serde_json::to_value(snap).unwrap_or_default())
            }
            "hub.notify_headless_change" => {
                self.broadcast_snapshot();
                RpcResponse::ok(id, json!({ "ok": true }))
            }
            "hub.status" => {
                let local_bots = self
                    .engine
                    .db
                    .list_bot_records()
                    .map(|v| v.len())
                    .unwrap_or(0);
                let db_remotes = self
                    .engine
                    .db
                    .list_remote_host_records()
                    .unwrap_or_default();
                let enabled_low: HashSet<String> = db_remotes
                    .iter()
                    .filter(|r| r.enabled)
                    .map(|r| cache_key(&r.name))
                    .collect();
                let remote_bots: usize = {
                    let cache = self.remote_cache.read().unwrap();
                    cache
                        .iter()
                        .filter(|(k, _)| enabled_low.contains(*k))
                        .map(|(_, c)| c.bots.len())
                        .sum()
                };
                let hosts_count = {
                    let rem_in_fleet = self
                        .fleet
                        .read()
                        .unwrap()
                        .hosts
                        .iter()
                        .filter(|h| h.kind == "remote")
                        .count();
                    1 + rem_in_fleet.max(db_remotes.len())
                };
                RpcResponse::ok(
                    id,
                    json!({
                        "daemon_running": true,
                        "build_id": crate::version::BUILD_ID,
                        "local_build_id": crate::version::BUILD_ID,
                        "hosts": hosts_count,
                        "bots": local_bots + remote_bots,
                    }),
                )
            }
            "hub.mail_ask_wait" => {
                let Some(msg_id) = req.params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, "invalid_params", "missing 'id'");
                };
                let timeout_ms = req
                    .params
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(60_000)
                    .min(600_000);
                match self.wait_for_mail_reply(msg_id, Duration::from_millis(timeout_ms)) {
                    Ok(reply) => RpcResponse::ok(id, json!({ "reply": reply })),
                    Err(e) => RpcResponse::err(id, "mail_wait_failed", e),
                }
            }
            "hub.mail_check" => {
                let Some(to_raw) = req.params.get("to").and_then(Value::as_str) else {
                    return RpcResponse::err(id, "invalid_params", "missing 'to'");
                };
                let to = self.engine.normalize_local_bot_addr(to_raw);
                let target_host = to
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/'))
                    .map(|(h, _)| h)
                    .unwrap_or("local");
                let types: Vec<String> = req
                    .params
                    .get("types")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let ack = req.params.get("ack").and_then(Value::as_str);
                let limit = req.params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                match self.route_rpc(
                    target_host,
                    "mail.check",
                    json!({ "to": to, "types": types, "ack": ack, "limit": limit }),
                ) {
                    Ok(v) => RpcResponse::ok(id, v),
                    Err(e) => {
                        let (c, m) = e.split_once(':').unwrap_or(("mail_check_failed", &e));
                        RpcResponse::err(id, c.trim(), m.trim())
                    }
                }
            }
            "hub.mail_wait" => {
                let Some(to_raw) = req.params.get("to").and_then(Value::as_str) else {
                    return RpcResponse::err(id, "invalid_params", "missing 'to'");
                };
                let to = self.engine.normalize_local_bot_addr(to_raw);
                let target_host = to
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/'))
                    .map(|(h, _)| h)
                    .unwrap_or("local")
                    .to_string();
                let types: Vec<String> = req
                    .params
                    .get("types")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let ack = req.params.get("ack").and_then(Value::as_str);
                let limit = req.params.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                let timeout_ms = req
                    .params
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(30_000)
                    .min(600_000);
                if !self.is_local_target(&target_host) {
                    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                    let mut pending_ack = ack;
                    loop {
                        match self.route_rpc(
                            &target_host,
                            "mail.check",
                            json!({
                                "to": to,
                                "types": types,
                                "ack": pending_ack.take(),
                                "limit": limit,
                            }),
                        ) {
                            Ok(v) => {
                                let empty = v
                                    .get("messages")
                                    .and_then(Value::as_array)
                                    .map(|a| a.is_empty())
                                    .unwrap_or(true);
                                if !empty || Instant::now() >= deadline {
                                    return RpcResponse::ok(id, v);
                                }
                            }
                            Err(e) => {
                                let (c, m) = e.split_once(':').unwrap_or(("mail_wait_failed", &e));
                                return RpcResponse::err(id, c.trim(), m.trim());
                            }
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
                match self.wait_for_mail_check(
                    &to,
                    &types,
                    ack,
                    limit,
                    Duration::from_millis(timeout_ms),
                ) {
                    Ok(messages) => RpcResponse::ok(id, json!({ "messages": messages })),
                    Err(e) => RpcResponse::err(id, "mail_wait_failed", e),
                }
            }
            "hub.mail_wait_immediate" => {
                let bot_slug = req
                    .params
                    .get("bot_slug")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let chat_id = req
                    .params
                    .get("chat_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if bot_slug.is_empty() || chat_id.is_empty() {
                    return RpcResponse::err(
                        id,
                        "invalid_params",
                        "missing 'bot_slug' or 'chat_id'",
                    );
                }
                let bot = match self.engine.db.get_bot_by_slug(bot_slug) {
                    Ok(Some(b)) => b,
                    Ok(None) => {
                        return RpcResponse::err(id, "bot_not_found", format!("'{bot_slug}'"));
                    }
                    Err(e) => return RpcResponse::err(id, "db_error", e),
                };
                let chat = self.engine.db.get_chat(chat_id).ok().flatten();
                let is_home_chat = chat.as_ref().is_some_and(|c| {
                    c.kind == "home" || c.thread_key.as_deref() == Some("home")
                }) || bot.home_chat_id.as_deref() == Some(chat_id);
                let req_tk = req
                    .params
                    .get("thread_key")
                    .and_then(Value::as_str)
                    .and_then(sanitize_thread_key);
                let chat_tk = req_tk
                    .as_deref()
                    .or_else(|| chat.as_ref().and_then(|c| c.thread_key.as_deref()))
                    .or(is_home_chat.then_some("home"));
                let timeout_ms = req
                    .params
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(25_000)
                    .clamp(200, 60_000);
                let local_host = self.engine.local_host_name();
                let to_addr = format!("bot:{local_host}/{}", bot.slug);
                let alias_addr = format!("bot:local/{}", bot.slug);
                let bot_ref = format!("{local_host}/{}", bot.slug);

                let key = (
                    bot.slug.to_ascii_lowercase(),
                    chat_id.to_ascii_lowercase(),
                );
                {
                    let mut map = self.active_omp_mail_listeners.lock().unwrap();
                    let entry = map.entry(key.clone()).or_insert((0, Instant::now()));
                    entry.0 += 1;
                    entry.1 = Instant::now();
                }
                let _listener_guard = OmpMailListenerGuard {
                    map: &self.active_omp_mail_listeners,
                    key: key.clone(),
                };

                let deadline = Instant::now() + Duration::from_millis(timeout_ms);
                loop {
                    {
                        let mut map = self.active_omp_mail_listeners.lock().unwrap();
                        if let Some(entry) = map.get_mut(&key) {
                            entry.1 = Instant::now();
                        }
                    }
                    let seq = *self.mail_notify.0.lock().unwrap();
                    let candidates = match self.engine.db.list_pending_immediate_wakes_for_chat(
                        &to_addr,
                        &alias_addr,
                        chat_id,
                        chat_tk,
                        is_home_chat,
                        MAX_WAKE_ATTEMPTS,
                        10,
                    ) {
                        Ok(v) => v,
                        Err(e) => return RpcResponse::err(id, "db_error", e),
                    };
                    if !candidates.is_empty() {
                        let ids: Vec<String> = candidates.iter().map(|m| m.id.clone()).collect();
                        let claimed = match self.engine.db.claim_pending_wakes(&ids) {
                            Ok(c) => c,
                            Err(e) => return RpcResponse::err(id, "db_error", e),
                        };
                        if !claimed.is_empty() {
                            let claimed_ids: Vec<String> =
                                claimed.iter().map(|m| m.id.clone()).collect();
                            let envelope = format_immediate_wake_envelope(&claimed, &bot_ref);
                            let urgency = if claimed
                                .iter()
                                .any(|m| m.parsed_urgency().interrupts_turn())
                            {
                                "interrupt"
                            } else {
                                "immediate"
                            };
                            return RpcResponse::ok(
                                id,
                                json!({
                                    "claimed": claimed,
                                    "mail_ids": claimed_ids,
                                    "envelope": envelope,
                                    "urgency": urgency,
                                }),
                            );
                        }
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        return RpcResponse::ok(
                            id,
                            json!({
                                "claimed": [],
                                "mail_ids": [],
                                "envelope": "",
                                "urgency": "none",
                            }),
                        );
                    }
                    // 250ms cap catches cross-process SQLite writes (serve-stdio / gateway).
                    let rem = (deadline - now).min(Duration::from_millis(250));
                    let guard = self.mail_notify.0.lock().unwrap();
                    if *guard == seq {
                        let _ = self.mail_notify.1.wait_timeout(guard, rem);
                    }
                }
            }
            "hub.mail_confirm_direct_delivery" => {
                let mail_ids: Vec<String> = req
                    .params
                    .get("mail_ids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let chat_id = req
                    .params
                    .get("chat_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let ok = req
                    .params
                    .get("ok")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let ack = req
                    .params
                    .get("ack")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if mail_ids.is_empty() {
                    return RpcResponse::ok(id, json!({ "ok": true, "updated": 0 }));
                }
                if ok {
                    let tag = format!("omp_ext:{chat_id}");
                    let updated = self
                        .engine
                        .db
                        .mark_wakes_delivered(&mail_ids, &tag, ack)
                        .unwrap_or(0);
                    if !chat_id.is_empty() {
                        let _ = self
                            .engine
                            .db
                            .set_mails_to_chat_id_if_null(&mail_ids, chat_id);
                    }
                    self.broadcast_snapshot();
                    RpcResponse::ok(id, json!({ "ok": true, "updated": updated }))
                } else {
                    let err = req
                        .params
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("omp_ext_inject_failed");
                    let updated = self
                        .engine
                        .db
                        .requeue_or_fail_wakes(&mail_ids, err, MAX_WAKE_ATTEMPTS)
                        .unwrap_or(0);
                    self.notify_mail_change();
                    RpcResponse::ok(id, json!({ "ok": true, "requeued": updated }))
                }
            }
            "hub.open_chat" => {
                let host = req.params.get("host").and_then(Value::as_str).unwrap_or("local");
                let slug = req.params.get("slug").and_then(Value::as_str).unwrap_or("");
                if slug.trim().is_empty() {
                    return RpcResponse::err(id, "invalid_params", "missing 'slug'");
                }
                let chat_id = req.params.get("chat_id").and_then(Value::as_str);
                let thread_key = req.params.get("thread_key").and_then(Value::as_str);
                let title = req.params.get("title").and_then(Value::as_str);
                let new_chat = req.params.get("new_chat").and_then(Value::as_bool).unwrap_or(false);
                let agent = req.params.get("agent").and_then(Value::as_str);
                let focus = req.params.get("focus").and_then(Value::as_bool).unwrap_or(true);
                match self.open_bot_chat_with_pending_wakes(
                    host,
                    slug,
                    chat_id,
                    thread_key,
                    title,
                    new_chat,
                    agent,
                    false,
                    focus,
                ) {
                    Ok(v) => RpcResponse::ok(id, v),
                    Err(e) => {
                        let (c, m) = e.split_once(':').unwrap_or(("open_chat_failed", &e));
                        RpcResponse::err(id, c.trim(), m.trim())
                    }
                }
            }
            "hub.item_add" => {
                let host = req.params.get("host").and_then(Value::as_str).unwrap_or("local");
                let slug = req.params.get("slug").and_then(Value::as_str).unwrap_or("");
                let title = req.params.get("title").and_then(Value::as_str).unwrap_or("");
                if slug.trim().is_empty() || title.trim().is_empty() {
                    return RpcResponse::err(id, "invalid_params", "missing 'slug' or 'title'");
                }
                let description = req.params.get("description").and_then(Value::as_str);
                let done_means = req.params.get("done_means").and_then(Value::as_str);
                let status = req.params.get("status").and_then(Value::as_str);
                let origin_chat_id = req.params.get("origin_chat_id").and_then(Value::as_str);
                let pane_id = req.params.get("pane_id").and_then(Value::as_u64);
                let dispatch = req.params.get("dispatch").and_then(Value::as_bool).unwrap_or(false);
                let wake_mode = WakeMode::from_str_lossy(
                    req.params
                        .get("wake_mode")
                        .and_then(Value::as_str)
                        .unwrap_or("auto"),
                );
                let from = req.params.get("from").and_then(Value::as_str).unwrap_or("owner");
                match self.create_item_and_maybe_dispatch(
                    host,
                    slug,
                    title,
                    description,
                    done_means,
                    status,
                    origin_chat_id,
                    pane_id,
                    dispatch,
                    wake_mode,
                    from,
                ) {
                    Ok(v) => RpcResponse::ok(id, v),
                    Err(e) => {
                        let (c, m) = e.split_once(':').unwrap_or(("item_add_failed", &e));
                        RpcResponse::err(id, c.trim(), m.trim())
                    }
                }
            }
            "hub.models" => {
                let refresh = req
                    .params
                    .get("refresh")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let catalog = if refresh {
                    self.refresh_catalog_sync()
                } else {
                    self.catalog_cache.read().unwrap().clone()
                };
                RpcResponse::ok(id, json!({ "catalog": catalog }))
            }
            "hub.fleet" => {
                let fleet = self.fleet_snapshot();
                RpcResponse::ok(id, serde_json::to_value(fleet).unwrap_or_default())
            }
            "hub.sync_host" => {
                let host = req
                    .params
                    .get("host")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match self.sync_remote_host(host) {
                    Ok(()) => {
                        self.broadcast_snapshot();
                        RpcResponse::ok(id, json!({ "ok": true }))
                    }
                    Err(e) => RpcResponse::err(id, "sync_failed", e),
                }
            }
            // [omp-persistent:start]
            "hub.omp_persistent_event" => match crate::omp_persistent::handle_event(&self.engine, &req.params) {
                Ok(v) => {
                    self.broadcast_snapshot();
                    RpcResponse::ok(id, v)
                }
                Err(e) => {
                    let (c, m) = e.split_once(':').unwrap_or(("omp_persistent_error", &e));
                    RpcResponse::err(id, c.trim(), m.trim())
                }
            },
            // [omp-persistent:end]
            "hub.worker_start" => match self.start_worker(&req.params) {
                Ok(v) => RpcResponse::ok(id, v),
                Err(e) => {
                    let (c, m) = e.split_once(':').unwrap_or(("worker_start_failed", &e));
                    RpcResponse::err(id, c.trim(), m.trim())
                }
            },
            "hub.worker_settle" => match self.settle_worker(&req.params) {
                Ok(v) => RpcResponse::ok(id, v),
                Err(e) => {
                    let (c, m) = e.split_once(':').unwrap_or(("worker_settle_failed", &e));
                    RpcResponse::err(id, c.trim(), m.trim())
                }
            },
            "hub.worker_stop" => {
                let did = req
                    .params
                    .get("dispatch_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match self.stop_worker(did) {
                    Ok(v) => RpcResponse::ok(id, v),
                    Err(e) => RpcResponse::err(id, "worker_stop_failed", e),
                }
            }
            "hub.worker_release" => {
                let did = req
                    .params
                    .get("dispatch_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let status = req
                    .params
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("released");
                let force = req.params.get("force").and_then(Value::as_bool).unwrap_or(false);
                let del_branch = req
                    .params
                    .get("delete_branch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.release_worker(did, status, force, del_branch) {
                    Ok(v) => RpcResponse::ok(id, v),
                    Err(e) => RpcResponse::err(id, "worker_release_failed", e),
                }
            }
            "hub.worker_read" => {
                let did = req
                    .params
                    .get("dispatch_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match self.engine.db.get_dispatch(did) {
                    Ok(Some(d)) => {
                        if let Some(pid) = d.tern_pane_id {
                            let lines = req.params.get("lines").and_then(Value::as_u64).map(|n| n as u32);
                            let transcript = req.params.get("transcript").and_then(Value::as_bool).unwrap_or(false);
                            match self.execute_ui_command(
                                UiCommandOp::ReadPane { pane_id: pid, lines, transcript },
                                Duration::from_secs(8),
                            ) {
                                Ok(ack) => RpcResponse::ok(id, json!({ "dispatch": d, "output": ack.output })),
                                Err(e) => RpcResponse::err(id, "read_failed", e),
                            }
                        } else {
                            RpcResponse::ok(id, json!({ "dispatch": d, "output": null }))
                        }
                    }
                    Ok(None) => RpcResponse::err(id, "dispatch_not_found", format!("'{did}'")),
                    Err(e) => RpcResponse::err(id, "db_error", e),
                }
            }
            "hub.mail_send" => {
                let to_raw = req.params.get("to").and_then(Value::as_str).unwrap_or("");
                let to = match self.engine.resolve_and_validate_mail_target(to_raw) {
                    Ok(norm) => norm,
                    Err(err) => {
                        let (c, m) = err.split_once(':').unwrap_or(("invalid_recipient", &err));
                        return RpcResponse::err(id, c.trim(), m.trim());
                    }
                };
                let raw_urgency = match LocalEngine::resolve_mail_urgency(
                    &req.params,
                    true,
                    MailUrgency::Normal,
                ) {
                    Ok(u) => u,
                    Err(err) => {
                        let (c, m) = err.split_once(':').unwrap_or(("invalid_params", &err));
                        return RpcResponse::err(id, c.trim(), m.trim());
                    }
                };
                let nudge = !raw_urgency.is_passive();
                let wake_mode = WakeMode::from_str_lossy(
                    req.params
                        .get("wake_mode")
                        .and_then(Value::as_str)
                        .unwrap_or("auto"),
                );
                let target_host = to
                    .strip_prefix("bot:")
                    .and_then(|rest| rest.split_once('/'))
                    .map(|(h, _)| h)
                    .unwrap_or("local");
                let mut urgency = raw_urgency;
                let mut send_params = req.params.clone();
                if let Some(obj) = send_params.as_object_mut() {
                    obj.insert("to".into(), json!(to));
                    let from_raw = req
                        .params
                        .get("from")
                        .and_then(Value::as_str)
                        .unwrap_or("owner");
                    let norm_from = self.engine.normalize_from_addr(from_raw);
                    let eff_tk = req
                        .params
                        .get("thread_key")
                        .and_then(Value::as_str)
                        .and_then(sanitize_thread_key)
                        .or_else(|| {
                            req.params
                                .get("item_id")
                                .and_then(Value::as_i64)
                                .map(|iid| format!("item:{iid}"))
                        })
                        .unwrap_or_else(|| "home".into());
                    if self.is_local_target(target_host) {
                        let (guarded, _) = self.engine.apply_immediate_loop_guard(
                            &norm_from, &to, &eff_tk, urgency,
                        );
                        urgency = guarded;
                    }
                    obj.insert("urgency".into(), json!(urgency.as_str()));
                    let from_chat_param = req.params.get("from_chat_id").and_then(Value::as_str);
                    let from_pane_id = req.params.get("from_pane_id").and_then(Value::as_u64);
                    let resolved_from_chat_id =
                        self.resolve_sender_chat_any_host(&norm_from, from_chat_param, from_pane_id);
                    if let Some(ref cid) = resolved_from_chat_id {
                        obj.insert("from_chat_id".into(), json!(cid));
                    }
                    let has_to_chat = obj
                        .get("to_chat_id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    let has_reply_to = obj
                        .get("reply_to_id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_to_chat
                        && !has_reply_to
                        && norm_from.starts_with("bot:")
                        && to.starts_with("bot:")
                        && !self.is_local_target(target_host)
                    {
                        let sender_host = norm_from
                            .strip_prefix("bot:")
                            .and_then(|r| r.split_once('/'))
                            .map(|(h, _)| h)
                            .unwrap_or("local");
                        if self.is_local_target(sender_host) {
                            let explicit_tk = req
                                .params
                                .get("thread_key")
                                .and_then(Value::as_str)
                                .and_then(sanitize_thread_key)
                                .or_else(|| {
                                    req.params
                                        .get("item_id")
                                        .and_then(Value::as_i64)
                                        .map(|id| format!("item:{id}"))
                                });
                            let sender_chat = resolved_from_chat_id
                                .as_deref()
                                .and_then(|cid| self.engine.db.get_chat(cid).ok().flatten());
                            let sender_is_home = sender_chat.as_ref().is_some_and(|c| {
                                c.kind == "home" || c.thread_key.as_deref() == Some("home")
                            });
                            let sender_tk =
                                sender_chat.as_ref().and_then(|c| c.thread_key.as_deref());
                            if let Ok(Some(inferred)) = self.engine.db.infer_reply_target_chat(
                                &norm_from,
                                &to,
                                resolved_from_chat_id.as_deref(),
                                sender_is_home,
                                sender_tk,
                                explicit_tk.as_deref(),
                            ) {
                                obj.insert("to_chat_id".into(), json!(inferred));
                            }
                        }
                    }
                    if nudge && to.starts_with("bot:") {
                        obj.entry("wake_state").or_insert_with(|| json!("pending"));
                        obj.insert("wake_mode".into(), json!(wake_mode.as_str()));
                    } else if !nudge && to.starts_with("bot:") {
                        let keep_relay_only = obj
                            .get("wake_mode")
                            .and_then(Value::as_str)
                            .is_some_and(|m| m == "relay_only");
                        if !keep_relay_only {
                            obj.insert("wake_mode".into(), json!("passive"));
                        }
                    }
                }
                let outbox_fallback = if !self.is_local_target(target_host) && to.starts_with("bot:") {
                    Some(send_params.clone())
                } else {
                    None
                };
                let res = self.route_rpc(target_host, "mail.send", send_params);
                if let Ok(mut val) = res {
                    self.notify_mail_change();
                    let mut delivery_val = Value::Null;
                    if nudge
                        && let Some(body) = req.params.get("body").and_then(Value::as_str)
                    {
                        if let Some(did) = to.strip_prefix("dispatch:") {
                            if let Ok(Some(d)) = self.engine.db.get_dispatch(did)
                                && let Some(pid) = d.tern_pane_id
                                && self.has_bridge_subscriber()
                            {
                                    let ok = self
                                    .execute_ui_command(
                                        UiCommandOp::SendToPane {
                                            pane_id: pid,
                                            text: body.to_string(),
                                            use_agent_ask: false,
                                            allow_when_working: urgency.wakes_when_working(),
                                        },
                                        Duration::from_secs(6),
                                    )
                                    .is_ok();
                                delivery_val = serde_json::to_value(WakeDeliveryReceipt {
                                    status: if ok { "pushed" } else { "push_failed" }.into(),
                                    mode: Some("pane".into()),
                                    pane_id: Some(pid),
                                    ..Default::default()
                                })
                                .unwrap_or(Value::Null);
                            }
                        } else if let Some(rest) = to.strip_prefix("bot:") {
                            let (b_host, b_slug) = rest
                                .split_once('/')
                                .unwrap_or((target_host, rest));
                            let mail_summary: Option<MailMessageSummary> = val
                                .get("mail")
                                .and_then(|m| serde_json::from_value(m.clone()).ok());
                            let mail_id = mail_summary
                                .as_ref()
                                .map(|m| m.id.clone())
                                .or_else(|| {
                                    val.get("mail")
                                        .and_then(|m| m.get("id"))
                                        .and_then(Value::as_str)
                                        .map(ToString::to_string)
                                });
                            let msg_type = req
                                .params
                                .get("msg_type")
                                .and_then(Value::as_str)
                                .unwrap_or("note")
                                .to_string();
                            let target_chat_id = req
                                .params
                                .get("to_chat_id")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                                .or_else(|| {
                                    mail_summary
                                        .as_ref()
                                        .and_then(|m| m.to_chat_id.as_deref())
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string)
                                });
                            let thread_key = req
                                .params
                                .get("thread_key")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                                .or_else(|| {
                                    mail_summary
                                        .as_ref()
                                        .and_then(|m| m.thread_key.clone())
                                });
                            let req_urgency = mail_summary
                                .as_ref()
                                .map(|m| m.parsed_urgency())
                                .unwrap_or(urgency);
                            let receipt = self.deliver_bot_wake(WakeRequest {
                                host: b_host.to_string(),
                                bot_slug: b_slug.to_string(),
                                target_chat_id,
                                thread_key,
                                title: None,
                                mail_id,
                                mail_summary,
                                msg_type,
                                body: body.to_string(),
                                policy: WakePolicy::AutoOpen,
                                wake_mode,
                                urgency: req_urgency,
                                ack_on_push: true,
                                hop_count: 0,
                                timeout: Duration::from_secs(6),
                            });
                            delivery_val = serde_json::to_value(receipt).unwrap_or(Value::Null);
                        }
                    }
                    if !nudge && to.starts_with("bot:") && delivery_val.is_null() {
                        let mail_summary: Option<MailMessageSummary> = val
                            .get("mail")
                            .and_then(|m| serde_json::from_value(m.clone()).ok());
                        delivery_val = serde_json::to_value(WakeDeliveryReceipt {
                            status: "stored_passive_no_wake".into(),
                            mode: Some("passive".into()),
                            thread_key: mail_summary
                                .as_ref()
                                .and_then(|m| m.thread_key.clone()),
                            chat_id: mail_summary
                                .as_ref()
                                .and_then(|m| m.to_chat_id.clone()),
                            ..Default::default()
                        })
                        .unwrap_or(Value::Null);
                    }
                    if let Some(obj) = val.as_object_mut()
                        && !delivery_val.is_null()
                    {
                        obj.insert("delivery".into(), delivery_val);
                    }
                    self.broadcast_snapshot();
                    RpcResponse::ok(id, val)
                } else {
                    let err = res.unwrap_err();
                    if let Some(mut outbox_params) = outbox_fallback
                        && !self.is_remote_host_explicitly_disabled(target_host)
                    {
                        if let Some(obj) = outbox_params.as_object_mut() {
                            obj.insert("urgency".into(), json!(urgency.as_str()));
                            obj.insert("wake_state".into(), json!("pending"));
                            obj.insert(
                                "wake_mode".into(),
                                json!(if nudge {
                                    wake_mode.as_str()
                                } else {
                                    "relay_only"
                                }),
                            );
                        }
                        let resp = self.engine.handle_rpc(RpcRequest {
                            id: id.clone(),
                            method: "mail.send".into(),
                            params: outbox_params,
                        });
                        if resp.ok {
                            let mut val = resp.result.unwrap_or_default();
                            let mail_summary: Option<MailMessageSummary> = val
                                .get("mail")
                                .and_then(|m| serde_json::from_value(m.clone()).ok());
                            let receipt = WakeDeliveryReceipt {
                                status: "queued_hub_relay".into(),
                                mode: Some("relay".into()),
                                thread_key: mail_summary
                                    .as_ref()
                                    .and_then(|m| m.thread_key.clone()),
                                chat_id: mail_summary
                                    .as_ref()
                                    .and_then(|m| m.to_chat_id.clone()),
                                ..Default::default()
                            };
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert(
                                    "delivery".into(),
                                    serde_json::to_value(receipt).unwrap_or(Value::Null),
                                );
                            }
                            self.notify_mail_change();
                            self.broadcast_snapshot();
                            return RpcResponse::ok(id, val);
                        }
                    }
                    let (c, m) = err.split_once(':').unwrap_or(("mail_send_failed", &err));
                    RpcResponse::err(id, c.trim(), m.trim())
                }
            }
            "hub.mail_reply" => {
                let Some(orig_id) = req.params.get("id").and_then(Value::as_str) else {
                    return RpcResponse::err(id, "invalid_params", "missing 'id'");
                };
                let body = req.params.get("body").and_then(Value::as_str).unwrap_or("");
                let from_raw = req
                    .params
                    .get("from")
                    .and_then(Value::as_str)
                    .unwrap_or("coordinator");
                let from_was_default = req
                    .params
                    .get("from_was_default")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let from_chat_param = req.params.get("from_chat_id").and_then(Value::as_str);
                let from_pane_id = req.params.get("from_pane_id").and_then(Value::as_u64);
                let wake_mode = WakeMode::from_str_lossy(
                    req.params
                        .get("wake_mode")
                        .and_then(Value::as_str)
                        .unwrap_or("auto"),
                );
                let orig = match self.engine.db.get_mail(orig_id) {
                    Ok(Some(m)) => m,
                    Ok(None) => return RpcResponse::err(id, "message_not_found", format!("'{orig_id}'")),
                    Err(e) => return RpcResponse::err(id, "db_error", e),
                };
                if let Err(err) = LocalEngine::validate_replyable_sender(&orig.from_addr) {
                    let (c, m) = err.split_once(':').unwrap_or(("invalid_reply_target", &err));
                    return RpcResponse::err(id, c.trim(), m.trim());
                }
                let default_active_urgency = if orig.msg_type == "question" {
                    MailUrgency::Immediate
                } else {
                    MailUrgency::Normal
                };
                let raw_urgency = match LocalEngine::resolve_mail_urgency(
                    &req.params,
                    true,
                    default_active_urgency,
                ) {
                    Ok(u) => u,
                    Err(err) => {
                        let (c, m) = err.split_once(':').unwrap_or(("invalid_params", &err));
                        return RpcResponse::err(id, c.trim(), m.trim());
                    }
                };
                let nudge = !raw_urgency.is_passive();
                let (effective_from, reply_from_chat_id) = if from_was_default
                    && from_raw == "coordinator"
                    && let Some(pid) = from_pane_id
                    && let Some((bot_addr, cid)) =
                        self.resolve_bot_chat_for_reply_addr_any_host(&orig.to_addr, pid)
                {
                    (bot_addr, Some(cid))
                } else {
                    let norm = self.engine.normalize_from_addr(from_raw);
                    let cid = self.resolve_sender_chat_any_host(&norm, from_chat_param, from_pane_id);
                    (norm, cid)
                };
                let mut local_reply = match self.engine.db.reply_to_mail_with_chat(
                    orig_id,
                    &effective_from,
                    reply_from_chat_id.as_deref(),
                    body,
                ) {
                    Ok(m) => m,
                    Err(e) => {
                        let (c, m) = e.split_once(':').unwrap_or(("mail_reply_failed", &e));
                        return RpcResponse::err(id, c.trim(), m.trim());
                    }
                };
                let reply_tk = local_reply.thread_key.as_deref().unwrap_or("home").to_string();
                let (urgency, _) = self.engine.apply_immediate_loop_guard(
                    &effective_from,
                    &local_reply.to_addr,
                    &reply_tk,
                    raw_urgency,
                );
                let _ = self.engine.db.set_mail_urgency(&local_reply.id, urgency);
                local_reply.urgency = urgency.as_str().to_string();
                self.notify_mail_change();
                let mut delivery_val = Value::Null;
                if let Some(rest) = orig.from_addr.strip_prefix("bot:") {
                    let (b_host, b_slug) = rest.split_once('/').unwrap_or(("local", rest));
                    let target_host = self.canonical_host_name(b_host);
                    let mut remote_mail: Option<MailMessageSummary> = None;
                    let is_local_target = self.is_local_target(&target_host);
                    if !is_local_target {
                        let fwd = json!({
                            "from": effective_from,
                            "from_chat_id": local_reply.from_chat_id,
                            "to": orig.from_addr,
                            "to_chat_id": local_reply.to_chat_id,
                            "msg_type": "reply",
                            "subject": local_reply.subject,
                            "body": body,
                            "reply_to_id": orig_id,
                            "thread_key": local_reply.thread_key,
                            "item_id": local_reply.item_id,
                            "urgency": urgency.as_str(),
                            "wake_state": if nudge { Some("pending") } else { None::<&str> },
                            "wake_mode": if nudge { Some(wake_mode.as_str()) } else { None::<&str> },
                        });
                        match self.route_rpc(&target_host, "mail.send", fwd) {
                            Ok(v) => {
                                remote_mail = v
                                    .get("mail")
                                    .and_then(|m| serde_json::from_value(m.clone()).ok());
                                let _ = self.engine.db.mark_mail_delivered(
                                    &local_reply.id,
                                    &format!("relayed:{target_host}"),
                                    true,
                                );
                                let _ = self.engine.db.set_mail_wake_state(
                                    &local_reply.id,
                                    "relayed",
                                    None,
                                    None,
                                );
                                local_reply.wake_state = Some("relayed".into());
                                local_reply.delivery_id = Some(format!("relayed:{target_host}"));
                                local_reply.acked_at = Some(now_unix_ms());
                            }
                            Err(_) if !self.is_remote_host_explicitly_disabled(&target_host) => {
                                let mode_str = if nudge {
                                    wake_mode.as_str()
                                } else {
                                    "relay_only"
                                };
                                let _ = self.engine.db.set_mail_wake_state(
                                    &local_reply.id,
                                    "pending",
                                    Some(mode_str),
                                    None,
                                );
                                local_reply.wake_state = Some("pending".into());
                                local_reply.wake_mode = Some(mode_str.into());
                                delivery_val = serde_json::to_value(WakeDeliveryReceipt {
                                    status: "queued_hub_relay".into(),
                                    mode: Some("relay".into()),
                                    thread_key: local_reply.thread_key.clone(),
                                    chat_id: local_reply.to_chat_id.clone(),
                                    ..Default::default()
                                })
                                .unwrap_or(Value::Null);
                            }
                            Err(_) => {}
                        }
                    } else {
                        let _ = crate::headless::write_mail_file(
                            &self.engine.paths.bot_home(b_slug),
                            &local_reply,
                        );
                        if nudge {
                            let _ = self.engine.db.set_mail_wake_state(
                                &local_reply.id,
                                "pending",
                                Some(wake_mode.as_str()),
                                None,
                            );
                            local_reply.wake_state = Some("pending".into());
                            local_reply.wake_mode = Some(wake_mode.as_str().into());
                        }
                    }
                    if nudge && (is_local_target || remote_mail.is_some()) {
                        let wake_mail = remote_mail.unwrap_or_else(|| local_reply.clone());
                        let eff_urgency = wake_mail.parsed_urgency();
                        let receipt = self.deliver_bot_wake(WakeRequest {
                            host: target_host,
                            bot_slug: b_slug.to_string(),
                            target_chat_id: wake_mail.to_chat_id.clone(),
                            thread_key: wake_mail.thread_key.clone(),
                            title: None,
                            mail_id: Some(wake_mail.id.clone()),
                            mail_summary: Some(wake_mail),
                            msg_type: "reply".into(),
                            body: body.to_string(),
                            policy: WakePolicy::AutoOpen,
                            wake_mode,
                            urgency: eff_urgency,
                            ack_on_push: true,
                            hop_count: 0,
                            timeout: Duration::from_secs(6),
                        });
                        delivery_val = serde_json::to_value(receipt).unwrap_or(Value::Null);
                    } else if nudge && delivery_val.is_null() {
                        delivery_val = serde_json::to_value(WakeDeliveryReceipt {
                            status: "queued_remote_retry".into(),
                            mode: Some("queued".into()),
                            thread_key: local_reply.thread_key.clone(),
                            chat_id: local_reply.to_chat_id.clone(),
                            ..Default::default()
                        })
                        .unwrap_or(Value::Null);
                    } else if !nudge && delivery_val.is_null() {
                        delivery_val = serde_json::to_value(WakeDeliveryReceipt {
                            status: "stored_passive_no_wake".into(),
                            mode: Some("passive".into()),
                            thread_key: local_reply.thread_key.clone(),
                            chat_id: local_reply.to_chat_id.clone(),
                            ..Default::default()
                        })
                        .unwrap_or(Value::Null);
                    }
                }
                self.broadcast_snapshot();
                let mut out = json!({ "mail": local_reply });
                if !delivery_val.is_null() {
                    out["delivery"] = delivery_val;
                }
                RpcResponse::ok(id, out)
            }
            "hub.fleet_read" => {
                let Some(pane_id) = req.params.get("pane_id").and_then(Value::as_u64) else {
                    return RpcResponse::err(id, "invalid_params", "missing numeric pane_id");
                };
                let lines = req.params.get("lines").and_then(Value::as_u64).map(|v| v as u32);
                let transcript = req.params.get("transcript").and_then(Value::as_bool).unwrap_or(false);
                match self.execute_ui_command(
                    UiCommandOp::ReadPane { pane_id, lines, transcript },
                    Duration::from_secs(8),
                ) {
                    Ok(ack) => RpcResponse::ok(id, json!({ "pane_id": pane_id, "output": ack.output })),
                    Err(e) => RpcResponse::err(id, "fleet_read_failed", e),
                }
            }
            "hub.fleet_send" => {
                let Some(pane_id) = req.params.get("pane_id").and_then(Value::as_u64) else {
                    return RpcResponse::err(id, "invalid_params", "missing numeric pane_id");
                };
                let text = req.params.get("text").and_then(Value::as_str).unwrap_or("");
                let use_agent_ask = req.params.get("use_agent_ask").and_then(Value::as_bool).unwrap_or(false);
                match self.execute_ui_command(
                    UiCommandOp::SendToPane { pane_id, text: text.to_string(), use_agent_ask, allow_when_working: false },
                    Duration::from_secs(8),
                ) {
                    Ok(_) => RpcResponse::ok(id, json!({ "ok": true, "pane_id": pane_id })),
                    Err(e) => RpcResponse::err(id, "fleet_send_failed", e),
                }
            }
            "hub.fleet_focus" => {
                let pane_id = req.params.get("pane_id").and_then(Value::as_u64);
                let session_name = req.params.get("session_name").and_then(Value::as_str).map(ToString::to_string);
                let host = req.params.get("host").and_then(Value::as_str).map(ToString::to_string);
                match self.execute_ui_command(
                    UiCommandOp::FocusPane { host, session_name, pane_id },
                    Duration::from_secs(8),
                ) {
                    Ok(_) => RpcResponse::ok(id, json!({ "ok": true })),
                    Err(e) => RpcResponse::err(id, "fleet_focus_failed", e),
                }
            }
            "hub.fleet_interrupt" => {
                let Some(pane_id) = req.params.get("pane_id").and_then(Value::as_u64) else {
                    return RpcResponse::err(id, "invalid_params", "missing numeric pane_id");
                };
                match self.execute_ui_command(
                    UiCommandOp::InterruptPane { pane_id },
                    Duration::from_secs(8),
                ) {
                    Ok(_) => RpcResponse::ok(id, json!({ "ok": true })),
                    Err(e) => RpcResponse::err(id, "fleet_interrupt_failed", e),
                }
            }
            "hub.auto_run_now" => {
                let aid = req.params.get("id").and_then(Value::as_str).unwrap_or("");
                let host = req.params.get("host").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                if let Some(target_host) = host
                    && !self.is_local_target(target_host)
                {
                    return match self.route_rpc(target_host, "auto.run_now", json!({ "id": aid })) {
                        Ok(val) => {
                            let _ = self.sync_remote_host(target_host);
                            self.broadcast_snapshot();
                            RpcResponse::ok(id, val)
                        }
                        Err(e) => RpcResponse::err(id, "auto_run_failed", e),
                    };
                }
                match self.engine.db.get_automation(aid) {
                    Ok(Some(auto)) => match execute_automation_now(self, &self.scheduler_state, &auto) {
                        Ok(summary) => RpcResponse::ok(id, json!({ "ok": true, "summary": summary })),
                        Err(e) => RpcResponse::err(id, "auto_run_failed", e),
                    },
                    Ok(None) => RpcResponse::err(id, "automation_not_found", format!("'{aid}'")),
                    Err(e) => RpcResponse::err(id, "db_error", e),
                }
            }
            "hub.group_post" => {
                let gid = req.params.get("group_id").and_then(Value::as_str).unwrap_or("");
                let from = req.params.get("from").and_then(Value::as_str).unwrap_or("owner");
                let text = req.params.get("text").and_then(Value::as_str).unwrap_or("");
                let depth = req.params.get("handoff_depth").and_then(Value::as_u64).unwrap_or(0) as u32;
                let wake_mode = WakeMode::from_str_lossy(
                    req.params
                        .get("wake_mode")
                        .and_then(Value::as_str)
                        .unwrap_or("auto"),
                );
                let author_kind = if from == "owner" { "owner" } else { "bot" };
                match crate::groups::post_group_message_with_mode(
                    self,
                    gid,
                    author_kind,
                    from,
                    text,
                    depth,
                    wake_mode,
                ) {
                    Ok(res) => RpcResponse::ok(id, serde_json::to_value(res).unwrap_or_default()),
                    Err(e) => {
                        let (c, m) = e.split_once(':').unwrap_or(("group_post_failed", &e));
                        RpcResponse::err(id, c.trim(), m.trim())
                    }
                }
            }
            "hub.connector_test" => {
                let cid = req.params.get("id").and_then(Value::as_str).unwrap_or("");
                match self.engine.db.get_connector(cid) {
                    Ok(Some(rec)) => match test_connector_record(self, &rec) {
                        Ok(val) => RpcResponse::ok(id, val),
                        Err(e) => RpcResponse::err(id, "connector_test_failed", e),
                    },
                    Ok(None) => RpcResponse::err(id, "connector_not_found", format!("'{cid}'")),
                    Err(e) => RpcResponse::err(id, "db_error", e),
                }
            }
            "groups.deliver_mention" => match handle_local_group_mention(self, &req.params) {
                Ok(v) => RpcResponse::ok(id, v),
                Err(e) => RpcResponse::err(id, "deliver_mention_failed", e),
            },
            "hosts.list" => {
                let snap = self.build_bots_snapshot();
                RpcResponse::ok(
                    id,
                    json!({
                        "local_build_id": snap.local_build_id,
                        "local_plugin_version": snap.local_plugin_version,
                        "hosts": snap.hosts,
                    }),
                )
            }
            "hosts.set_enabled" => {
                let host = req.params.get("host").and_then(Value::as_str).unwrap_or("");
                let enabled = req
                    .params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                match self.set_host_enabled(host, enabled) {
                    Ok(()) => {
                        let snap = self.build_bots_snapshot();
                        let entry = snap
                            .hosts
                            .into_iter()
                            .find(|h| h.host_name.eq_ignore_ascii_case(host));
                        RpcResponse::ok(id, json!({ "host": entry, "enabled": enabled }))
                    }
                    Err(e) => RpcResponse::err(id, "host_set_enabled_failed", e),
                }
            }
            "hosts.update" => {
                let host = req.params.get("host").and_then(Value::as_str).unwrap_or("");
                let force = req
                    .params
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.update_host(host, force) {
                    Ok(()) => RpcResponse::ok(id, json!({ "started": true, "host": host })),
                    Err(e) => RpcResponse::err(id, "host_update_failed", e),
                }
            }
            "hosts.update_all" => {
                let force = req
                    .params
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let started = self.update_all_enabled_hosts(force);
                RpcResponse::ok(id, json!({ "started": started }))
            }
            "hosts.add_gateway" => {
                let name = req.params.get("name").and_then(Value::as_str).unwrap_or("").trim();
                let url = req.params.get("url").and_then(Value::as_str).unwrap_or("").trim();
                let token = req.params.get("token").and_then(Value::as_str).unwrap_or("").trim();
                let saved = match save_gateway_host(
                    &self.engine.paths,
                    GatewayHostConfig {
                        name: name.to_string(),
                        url: url.to_string(),
                        token: token.to_string(),
                    },
                ) {
                    Ok(c) => c,
                    Err(e) => return RpcResponse::err(id, "add_gateway_failed", e),
                };
                if let Err(e) = self.engine.db.upsert_remote_host(
                    &saved.name,
                    Some(&saved.url),
                    None,
                    HostTransportKind::ScopedGateway,
                    "connected",
                ) {
                    return RpcResponse::err(id, "db_error", e);
                }
                let _ = self.engine.db.set_remote_host_enabled(&saved.name, true);
                let arc: Arc<dyn HostTransport> =
                    Arc::new(ScopedGatewayTransport::from_config(&saved));
                self.register_transport(saved.name.clone(), arc);
                let sync_res = self.sync_remote_host(&saved.name);
                self.broadcast_snapshot();
                RpcResponse::ok(
                    id,
                    json!({
                        "ok": true,
                        "name": saved.name,
                        "url": saved.url,
                        "transport": "scoped_gateway",
                        "synced": sync_res.is_ok(),
                        "sync_error": sync_res.err(),
                    }),
                )
            }
            "hosts.remove_gateway" => {
                let name = req.params.get("name").and_then(Value::as_str).unwrap_or("").trim();
                let removed = remove_gateway_host(&self.engine.paths, name).unwrap_or(false);
                self.invalidate_remote_transport(name);
                let _ = self.engine.db.set_remote_host_enabled(name, false);
                self.remote_cache.write().unwrap().remove(&cache_key(name));
                self.broadcast_snapshot();
                RpcResponse::ok(id, json!({ "ok": true, "name": name, "removed": removed }))
            }
            "hub.route" => {
                let host = req
                    .params
                    .get("host")
                    .and_then(Value::as_str)
                    .unwrap_or("local");
                let inner_method = req
                    .params
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let inner_params = req
                    .params
                    .get("params")
                    .cloned()
                    .unwrap_or(Value::Object(Default::default()));
                match self.route_rpc(host, inner_method, inner_params) {
                    Ok(mut v) => {
                        if !self.is_local_target(host) {
                            let canonical = self.canonical_host_name(host);
                            normalize_routed_host_value(inner_method, &canonical, &mut v);
                        }
                        if matches!(
                            inner_method,
                            "mail.send"
                                | "mail.deliver"
                                | "mail.reply"
                                | "items.reassign"
                                | "workers.settle"
                                | "groups.deliver_mention"
                        ) {
                            self.notify_mail_change();
                        }
                        if inner_method == "bots.set_paused"
                            && v.get("bot")
                                .and_then(|b| b.get("paused"))
                                .and_then(Value::as_bool)
                                == Some(false)
                        {
                            self.flush_pending_wakes();
                        }
                        if inner_method == "items.reassign"
                            && v.get("unchanged").and_then(Value::as_bool) != Some(true)
                            && let (Some(slug), Some(body)) = (
                                v.get("target_slug").and_then(Value::as_str),
                                v.get("mail_body").and_then(Value::as_str),
                            )
                        {
                            let mail_id = v
                                .get("mail_id")
                                .and_then(Value::as_str)
                                .map(ToString::to_string);
                            let _ = self.deliver_bot_wake(WakeRequest {
                                host: host.to_string(),
                                bot_slug: slug.to_string(),
                                target_chat_id: None,
                                thread_key: v
                                    .get("item")
                                    .and_then(|i| i.get("id"))
                                    .and_then(Value::as_i64)
                                    .map(|id| format!("item:{id}")),
                                title: None,
                                mail_id,
                                mail_summary: None,
                                msg_type: "item".into(),
                                body: body.to_string(),
                                policy: WakePolicy::NudgeIfOpen,
                                wake_mode: WakeMode::NudgeIfOpen,
                                urgency: MailUrgency::Normal,
                                ack_on_push: true,
                                hop_count: 0,
                                timeout: Duration::from_secs(5),
                            });
                        }
                        let mutating = matches!(
                            inner_method,
                            "bots.create"
                                | "bots.update"
                                | "bots.set_paused"
                                | "bots.delete"
                                | "bots.write_home"
                                | "bots.bind_chat_pane"
                                | "items.add"
                                | "items.set"
                                | "items.comment"
                                | "items.reassign"
                                | "runs.create"
                                | "runs.complete"
                                | "tasks.create"
                                | "tasks.add_dep"
                                | "workers.settle"
                                | "workers.mark_released"
                                | "auto.create"
                                | "auto.update"
                                | "auto.toggle"
                                | "auto.delete"
                                | "auto.defaults_set"
                                | "auto.report"
                                | "groups.create"
                                | "groups.add_member"
                                | "groups.remove_member"
                                | "groups.delete"
                                | "connectors.create"
                                | "connectors.toggle"
                                | "connectors.delete"
                                | "members.set_allowed"
                        );
                        if matches!(
                            inner_method,
                            "connectors.create" | "connectors.toggle" | "connectors.delete"
                        ) {
                            self.connector_mgr.reconcile(self);
                        }
                        if mutating {
                            if !self.is_local_target(host) {
                                let _ = self.sync_remote_host(host);
                            }
                            self.broadcast_snapshot();
                        }
                        RpcResponse::ok(id, v)
                    }
                    Err(err) => {
                        let (c, m) = err.split_once(':').unwrap_or(("rpc_error", &err));
                        RpcResponse::err(id, c.trim(), m.trim())
                    }
                }
            }
            _ => {
                let method = req.method.clone();
                let resp = self.engine.handle_rpc(req);
                if resp.ok {
                    if method.starts_with("mail.")
                        || matches!(method.as_str(), "workers.settle" | "groups.deliver_mention")
                    {
                        self.notify_mail_change();
                    }
                    self.broadcast_snapshot();
                }
                resp
            }
        }
    }
}

fn normalize_host_for_match<'a>(host: &'a str, local_host: &'a str) -> &'a str {
    let trimmed = host.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("local") {
        local_host
    } else {
        trimmed
    }
}

fn session_matches_bot(
    sess: &tern_bot_proto::FleetSession,
    bot_host: &str,
    bot_slug: &str,
    local_host: &str,
) -> bool {
    let slug = bot_slug.trim().to_ascii_lowercase();
    if slug.is_empty() {
        return false;
    }
    let norm_bot_host = normalize_host_for_match(bot_host, local_host).to_ascii_lowercase();
    let norm_sess_host =
        normalize_host_for_match(&sess.host_name, local_host).to_ascii_lowercase();
    let bot_is_local = norm_bot_host == local_host.trim().to_ascii_lowercase();
    let host_ok = norm_sess_host == norm_bot_host
        || (bot_is_local && sess.host_kind.eq_ignore_ascii_case("local"));
    if !host_ok {
        return false;
    }
    let sname = sess.name.trim().to_ascii_lowercase();
    sname == format!("bot:{slug}")
        || sname == format!("bot:{norm_bot_host}/{slug}")
        || sname == format!("ttbot:{slug}")
}

fn is_pane_working(p: &FleetPane) -> bool {
    p.busy
        || p.agent_state.as_deref() == Some("working")
        || p.status.as_deref() == Some("working")
}

fn is_pane_waiting(p: &FleetPane) -> bool {
    !is_pane_working(p)
        && (p.status.as_deref() == Some("waiting")
            || (p.status.is_none() && p.agent_state.as_deref() == Some("waiting_input")))
}

fn snapshot_fingerprint(snap: &BotsSnapshot) -> u64 {
    let mut normalized = snap.clone();
    normalized.generated_at = 0;
    for h in &mut normalized.hosts {
        h.rtt_ms = None;
    }
    let bytes = serde_json::to_vec(&normalized).unwrap_or_default();
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn parse_remote_bundle_lists(
    bv: &Value,
) -> (
    Vec<BotSummary>,
    Vec<WorkItemSummary>,
    Vec<AutomationSummary>,
    Vec<MailMessageSummary>,
) {
    let bots: Vec<BotSummary> = bv
        .get("bots")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let items: Vec<WorkItemSummary> = bv
        .get("items")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let mut automations: Vec<AutomationSummary> = bv
        .get("automations")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    automations.retain(|a| !a.is_finished_once());
    let pending_wakes: Vec<MailMessageSummary> = bv
        .get("pending_wakes")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    (bots, items, automations, pending_wakes)
}

fn normalize_remote_sync_lists(
    canonical: &str,
    bots: &mut [BotSummary],
    items: &mut [WorkItemSummary],
    automations: &mut [AutomationSummary],
) {
    for b in bots {
        b.host_name = canonical.to_string();
        b.working_dirs =
            crate::paths::prune_working_dirs_lexical(&b.working_dirs, b.home_dir.as_deref());
    }
    for it in items {
        it.host_name = canonical.to_string();
        if let Some((_, slug)) = it.bot_ref.split_once('/') {
            it.bot_ref = format!("{canonical}/{slug}");
        }
    }
    for a in automations {
        if let Some((_, slug)) = a.bot_ref.split_once('/') {
            a.bot_ref = format!("{canonical}/{slug}");
        }
    }
}

fn normalize_routed_host_value(method: &str, canonical_host: &str, val: &mut Value) {
    let rewrite_bot_obj = |obj: &mut serde_json::Map<String, Value>| {
        obj.insert("host_name".into(), json!(canonical_host));
        let home_dir = obj
            .get("home_dir")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        if let Some(arr) = obj.get("working_dirs").and_then(Value::as_array) {
            let raw_wdirs: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect();
            let pruned = crate::paths::prune_working_dirs_lexical(&raw_wdirs, home_dir.as_deref());
            obj.insert("working_dirs".into(), json!(pruned));
        }
    };
    let rewrite_bot_ref_field = |obj: &mut serde_json::Map<String, Value>| {
        if let Some(br) = obj.get("bot_ref").and_then(Value::as_str)
            && let Some((_, slug)) = br.split_once('/')
        {
            obj.insert("bot_ref".into(), json!(format!("{canonical_host}/{slug}")));
        }
    };
    match method {
        "bots.list" => {
            if let Some(arr) = val.get_mut("bots").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(obj) = item.as_object_mut() {
                        rewrite_bot_obj(obj);
                    }
                }
            }
        }
        "bots.show" | "bots.create" | "bots.update" | "bots.set_paused" | "bots.discover_working_dirs" => {
            if let Some(obj) = val.get_mut("bot").and_then(Value::as_object_mut) {
                rewrite_bot_obj(obj);
            }
        }
        "items.list" => {
            if let Some(arr) = val.get_mut("items").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("host_name".into(), json!(canonical_host));
                        rewrite_bot_ref_field(obj);
                    }
                }
            }
        }
        "auto.list" => {
            if let Some(arr) = val.get_mut("automations").and_then(Value::as_array_mut) {
                for item in arr {
                    if let Some(obj) = item.as_object_mut() {
                        rewrite_bot_ref_field(obj);
                    }
                }
            }
        }
        _ => {}
    }
}
