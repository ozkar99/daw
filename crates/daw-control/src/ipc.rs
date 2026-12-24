use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::protocol::{ControlRequest, ControlResponse};
use crate::types::ControlError;

/// Metadata written to `<sessions_dir>/<pid>.json` by each running DAW instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub pid: u32,
    pub port: u16,
    pub started_at_unix: u64,
}

/// Cross-OS directory storing active session discovery files.
pub fn default_sessions_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("daw").join("sessions");
    }

    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("daw")
            .join("sessions");
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("daw").join("sessions");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("daw")
                .join("sessions");
        }
    }

    std::env::temp_dir().join("daw-sessions")
}

/// RAII handle for a running local NDJSON-over-TCP IPC control server.
/// Dropping this handle stops the listener thread and removes its session file.
pub struct IpcServerHandle {
    info: SessionInfo,
    session_file: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl IpcServerHandle {
    /// Starts the local IPC server bound to `127.0.0.1:0` (OS-assigned port) and
    /// registers its session file inside `default_sessions_dir()`.
    pub fn start<H>(handler: H) -> Result<Self, String>
    where
        H: Fn(ControlRequest) -> ControlResponse + Send + Sync + 'static,
    {
        Self::start_in_dir(default_sessions_dir(), handler)
    }

    /// Starts the local IPC server and writes its session discovery file into `sessions_dir`.
    pub fn start_in_dir<H>(sessions_dir: PathBuf, handler: H) -> Result<Self, String>
    where
        H: Fn(ControlRequest) -> ControlResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("failed to bind IPC listener: {}", e))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("failed to read IPC local addr: {}", e))?
            .port();

        let started_at_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let info = SessionInfo {
            pid: std::process::id(),
            port,
            started_at_unix,
        };

        let session_file = write_session_file(&sessions_dir, &info).ok();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let handler = Arc::new(handler);

        let worker = thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_worker.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = incoming else { continue };
                if stop_worker.load(Ordering::Acquire) {
                    break;
                }
                let h = Arc::clone(&handler);
                thread::spawn(move || {
                    handle_client(stream, &*h);
                });
            }
        });

        Ok(Self {
            info,
            session_file,
            stop,
            worker: Some(worker),
        })
    }

    pub fn info(&self) -> &SessionInfo {
        &self.info
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Nudge blocking `accept()` so the listener thread exits promptly.
        let addr = SocketAddr::from(([127, 0, 0, 1], self.info.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(path) = self.session_file.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn handle_client<H>(mut stream: TcpStream, handler: &H)
where
    H: Fn(ControlRequest) -> ControlResponse,
{
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let response = match serde_json::from_str::<ControlRequest>(trimmed) {
                    Ok(req) => handler(req),
                    Err(err) => ControlResponse::Error {
                        error: ControlError::InvalidArgs(format!("malformed request JSON: {}", err)),
                    },
                };
                if let Ok(mut json) = serde_json::to_string(&response) {
                    json.push('\n');
                    if stream.write_all(json.as_bytes()).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                }
            }
            Err(_) => break,
        }
    }
}

fn write_session_file(dir: &Path, info: &SessionInfo) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {}", dir.display(), e))?;
    let path = dir.join(format!("{}.json", info.pid));
    let json = serde_json::to_string_pretty(info)
        .map_err(|e| format!("failed to serialize session info: {}", e))?;
    fs::write(&path, json).map_err(|e| format!("failed to write {}: {}", path.display(), e))?;
    Ok(path)
}

/// Lists live running DAW sessions from `default_sessions_dir()`, pruning stale files.
pub fn list_live_sessions() -> Vec<SessionInfo> {
    list_live_sessions_in_dir(&default_sessions_dir())
}

/// Lists live running DAW sessions from `sessions_dir`, pruning stale/unreachable entries.
pub fn list_live_sessions_in_dir(sessions_dir: &Path) -> Vec<SessionInfo> {
    let Ok(entries) = fs::read_dir(sessions_dir) else {
        return Vec::new();
    };

    let mut live = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(info) = serde_json::from_str::<SessionInfo>(&raw) else {
            let _ = fs::remove_file(&path);
            continue;
        };

        let addr = SocketAddr::from(([127, 0, 0, 1], info.port));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok() {
            live.push(info);
        } else {
            // Stale session from an earlier crashed/killed DAW process — prune cleanly.
            let _ = fs::remove_file(&path);
        }
    }

    live.sort_by_key(|s| std::cmp::Reverse(s.started_at_unix));
    live
}

/// Sends one [`ControlRequest`] to `127.0.0.1:<port>` and waits for the [`ControlResponse`].
pub fn send_request(port: u16, req: &ControlRequest) -> Result<ControlResponse, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("failed to connect to DAW on {}: {}", addr, e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut line =
        serde_json::to_string(req).map_err(|e| format!("failed to serialize request: {}", e))?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("failed to send request: {}", e))?;
    stream
        .flush()
        .map_err(|e| format!("failed to flush request: {}", e))?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    let n = reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("failed to read response: {}", e))?;
    if n == 0 {
        return Err("DAW closed connection before replying".to_string());
    }

    serde_json::from_str::<ControlResponse>(resp_line.trim())
        .map_err(|e| format!("invalid response JSON: {}", e))
}

/// Resolves a target running DAW session (by explicit PID or most recent live session)
/// and sends `req`.
pub fn send_to_session(
    pid: Option<u32>,
    req: &ControlRequest,
) -> Result<(SessionInfo, ControlResponse), String> {
    send_to_session_in_dir(&default_sessions_dir(), pid, req)
}

pub fn send_to_session_in_dir(
    sessions_dir: &Path,
    pid: Option<u32>,
    req: &ControlRequest,
) -> Result<(SessionInfo, ControlResponse), String> {
    let sessions = list_live_sessions_in_dir(sessions_dir);
    let target = match pid {
        Some(wanted) => sessions
            .into_iter()
            .find(|s| s.pid == wanted)
            .ok_or_else(|| format!("no running DAW session found with PID {}", wanted))?,
        None => sessions
            .into_iter()
            .next()
            .ok_or_else(|| "no running DAW sessions found (start `daw` first)".to_string())?,
    };

    let resp = send_request(target.port, req)?;
    Ok((target, resp))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::types::NodeId;

    #[test]
    fn ipc_server_registers_session_serves_requests_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!(
            "daw-ipc-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let server = IpcServerHandle::start_in_dir(dir.clone(), |req| match req {
            ControlRequest::GetState { node } => ControlResponse::State {
                node,
                state: json!({ "alive": true }),
            },
            _ => ControlResponse::Error {
                error: ControlError::InvalidArgs("unexpected".into()),
            },
        })
        .expect("server start failed");

        let sessions = list_live_sessions_in_dir(&dir);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].port, server.info().port);

        let (_, resp) = send_to_session_in_dir(
            &dir,
            Some(server.info().pid),
            &ControlRequest::GetState {
                node: NodeId::from("app"),
            },
        )
        .expect("IPC request failed");

        match resp {
            ControlResponse::State { node, state } => {
                assert_eq!(node, NodeId::from("app"));
                assert_eq!(state["alive"], true);
            }
            other => panic!("unexpected response: {:?}", other),
        }

        drop(server);
        assert!(list_live_sessions_in_dir(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
