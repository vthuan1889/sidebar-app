use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::Value;
use tern_bot_proto::{HostTransportKind, RpcRequest, RpcResponse};

use super::HostTransport;

pub fn parse_ssh_config_aliases(config_text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_line in config_text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        if !key.eq_ignore_ascii_case("host") {
            continue;
        }
        for pat in parts {
            let p = pat.trim();
            if p.is_empty() || p.starts_with('!') || p.contains('*') || p.contains('?') {
                continue;
            }
            out.push(p.to_string());
        }
    }
    out
}

pub fn resolve_ssh_target(host_name: &str, address: Option<&str>) -> String {
    let trimmed_host = host_name.trim();
    if !trimmed_host.is_empty() {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        if let Some(h) = home {
            let cfg_path = h.join(".ssh").join("config");
            if let Ok(cfg) = fs::read_to_string(cfg_path) {
                for alias in parse_ssh_config_aliases(&cfg) {
                    if alias.eq_ignore_ascii_case(trimmed_host) {
                        return alias;
                    }
                }
            }
        }
    }
    address
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed_host)
        .to_string()
}

pub type RemoteEventFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SshStdioTransport {
    address: String,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    pending: Arc<Mutex<HashMap<String, mpsc::Sender<RpcResponse>>>>,
    online: Arc<AtomicBool>,
}

impl SshStdioTransport {
    pub fn connect_ssh(
        address: &str,
        remote_bin: Option<&str>,
        remote_os: Option<&str>,
    ) -> Result<Self, String> {
        Self::connect_ssh_with_events(address, remote_bin, remote_os, None)
    }

    pub fn connect_ssh_with_events(
        address: &str,
        remote_bin: Option<&str>,
        remote_os: Option<&str>,
        on_event: Option<RemoteEventFn>,
    ) -> Result<Self, String> {
        let is_windows_remote = remote_os
            .map(|s| s.eq_ignore_ascii_case("windows"))
            .unwrap_or(false);
        let remote_cmd = match remote_bin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(bin) if is_windows_remote => {
                if bin.contains(' ') {
                    format!("\"{}\" serve-stdio", bin.replace('"', ""))
                } else {
                    format!("{bin} serve-stdio")
                }
            }
            Some(bin) => format!("exec '{}' serve-stdio", bin.replace('\'', "'\\''")),
            None if is_windows_remote => {
                "powershell -NoProfile -Command \"& (if (Test-Path (Join-Path $env:USERPROFILE '.tern-bots\\bin\\tern-bot.exe')) { Join-Path $env:USERPROFILE '.tern-bots\\bin\\tern-bot.exe' } else { 'tern-bot' }) serve-stdio\"".to_string()
            }
            None => {
                "sh -c 'if [ -x \"$HOME/.tern-bots/bin/tern-bot\" ]; then exec \"$HOME/.tern-bots/bin/tern-bot\" serve-stdio; else exec tern-bot serve-stdio; fi'".to_string()
            }
        };
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=8",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            address,
            &remote_cmd,
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        Self::spawn_command_with_events(address.to_string(), cmd, on_event)
    }

    pub fn spawn_command(label: String, cmd: Command) -> Result<Self, String> {
        Self::spawn_command_with_events(label, cmd, None)
    }

    pub fn spawn_command_with_events(
        label: String,
        mut cmd: Command,
        on_event: Option<RemoteEventFn>,
    ) -> Result<Self, String> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn transport '{label}' failed: {e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing stdin pipe".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "missing stdout pipe".to_string())?;
        let stderr = child.stderr.take();

        let pending: Arc<Mutex<HashMap<String, mpsc::Sender<RpcResponse>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let online = Arc::new(AtomicBool::new(true));

        let pending_reader = Arc::clone(&pending);
        let online_reader = Arc::clone(&online);
        std::thread::Builder::new()
            .name(format!("ssh-stdio-rx-{label}"))
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(raw) = line else { break };
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(resp) = serde_json::from_str::<RpcResponse>(trimmed) {
                        let tx_opt = pending_reader.lock().unwrap().remove(&resp.id);
                        if let Some(tx) = tx_opt {
                            let _ = tx.send(resp);
                        }
                    } else if let Some(ref cb) = on_event
                        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
                        && let Some(ev) = val.get("event").and_then(Value::as_str)
                    {
                        let cb_bg = Arc::clone(cb);
                        let ev_name = ev.to_string();
                        std::thread::spawn(move || {
                            cb_bg(&ev_name);
                        });
                    }
                }
                online_reader.store(false, Ordering::SeqCst);
                let mut map = pending_reader.lock().unwrap();
                for (id, tx) in map.drain() {
                    let _ = tx.send(RpcResponse::err(
                        id,
                        "transport_closed",
                        "remote stdio stream closed",
                    ));
                }
            })
            .map_err(|e| format!("spawn reader thread failed: {e}"))?;

        if let Some(err_pipe) = stderr {
            std::thread::Builder::new()
                .name(format!("ssh-stdio-err-{label}"))
                .spawn(move || {
                    let reader = BufReader::new(err_pipe);
                    for _line in reader.lines().map_while(Result::ok) {}
                })
                .ok();
        }

        Ok(Self {
            address: label,
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            pending,
            online,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }
}

impl HostTransport for SshStdioTransport {
    fn transport_kind(&self) -> HostTransportKind {
        HostTransportKind::Ssh
    }

    fn is_online(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }

    fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        if !self.is_online() {
            return Err(format!("transport_offline: '{}'", self.address));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let req = RpcRequest {
            id: id.clone(),
            method: method.to_string(),
            params,
        };
        let encoded = serde_json::to_string(&req).map_err(|e| format!("encode rpc: {e}"))?;
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);

        {
            let mut guard = self.stdin.lock().unwrap();
            let Some(stdin) = guard.as_mut() else {
                self.pending.lock().unwrap().remove(&id);
                self.online.store(false, Ordering::SeqCst);
                return Err("transport_closed: stdin gone".into());
            };
            if let Err(e) = stdin
                .write_all(encoded.as_bytes())
                .and_then(|_| stdin.write_all(b"\n"))
                .and_then(|_| stdin.flush())
            {
                self.pending.lock().unwrap().remove(&id);
                self.online.store(false, Ordering::SeqCst);
                return Err(format!("transport_write_failed: {e}"));
            }
        }

        match rx.recv_timeout(timeout) {
            Ok(resp) => {
                if resp.ok {
                    Ok(resp.result.unwrap_or(Value::Null))
                } else {
                    let err = resp.error.unwrap_or(tern_bot_proto::RpcError {
                        code: "remote_error".into(),
                        message: "unknown remote error".into(),
                    });
                    Err(format!("{}: {}", err.code, err.message))
                }
            }
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("transport_timeout: '{}' timed out calling '{method}'", self.address))
            }
        }
    }
}

impl Drop for SshStdioTransport {
    fn drop(&mut self) {
        self.online.store(false, Ordering::SeqCst);
        let _ = self.stdin.lock().unwrap().take();
        if let Some(mut ch) = self.child.lock().unwrap().take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}
