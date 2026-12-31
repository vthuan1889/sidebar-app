use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::daemon::{DaemonEndpoint, call_daemon_rpc, connect_rpc_client};
use crate::paths::Paths;

fn terminate_pid(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = c.status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn ensure_daemon_running(paths: &Paths) -> Result<(TcpStream, DaemonEndpoint), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    ensure_daemon_running_with_exe(paths, &exe)
}

pub fn ensure_daemon_running_with_exe(
    paths: &Paths,
    daemon_exe: &Path,
) -> Result<(TcpStream, DaemonEndpoint), String> {
    if let Ok((stream, ep)) = connect_rpc_client(paths) {
        if !ep.build_id.is_empty() && ep.build_id == crate::version::BUILD_ID {
            return Ok((stream, ep));
        }
        drop(stream);
        let _ = call_daemon_rpc(paths, "daemon.shutdown", json!({}));
        let stop_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < stop_deadline {
            if TcpStream::connect(&ep.addr).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(60));
        }
        if TcpStream::connect(&ep.addr).is_ok() {
            terminate_pid(ep.pid);
            std::thread::sleep(Duration::from_millis(120));
        }
        let _ = std::fs::remove_file(paths.daemon_endpoint_path());
    }
    let mut cmd = Command::new(daemon_exe);
    cmd.arg("--data-dir")
        .arg(&paths.root)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    cmd.spawn()
        .map_err(|e| format!("spawn tern-bot daemon failed: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(conn) = connect_rpc_client(paths) {
            return Ok(conn);
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    Err("daemon_start_timeout: daemon did not become reachable within 5s".into())
}

pub fn run_bridge_stdio(paths: &Paths) -> Result<(), String> {
    paths
        .ensure_base_dirs()
        .map_err(|e| format!("ensure dirs failed: {e}"))?;
    let (mut stream, ep) = ensure_daemon_running(paths)?;
    stream.set_read_timeout(None).ok();

    let hello = serde_json::to_string(&json!({
        "token": ep.token,
        "role": "bridge",
        "can_execute_ui": true,
    }))
    .unwrap();
    writeln!(stream, "{hello}").map_err(|e| format!("bridge auth write failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("bridge auth flush failed: {e}"))?;

    let reader_stream = stream
        .try_clone()
        .map_err(|e| format!("clone bridge stream failed: {e}"))?;
    let rx_thread = std::thread::Builder::new()
        .name("tern-bot-bridge-stdout".into())
        .spawn(move || {
            let reader = BufReader::new(reader_stream);
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            for line in reader.lines() {
                let Ok(raw) = line else { break };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if out.write_all(trimmed.as_bytes()).is_err()
                    || out.write_all(b"\n").is_err()
                    || out.flush().is_err()
                {
                    break;
                }
            }
        })
        .map_err(|e| format!("spawn bridge stdout thread failed: {e}"))?;

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if writeln!(stream, "{trimmed}").is_err() || stream.flush().is_err() {
            break;
        }
    }
    drop(stream);
    let _ = rx_thread.join();
    Ok(())
}
