use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{broadcast, mpsc, oneshot};

/// Incoming JSON-RPC request received on `cmd.sock` to be executed on the authoritative Kernel.
pub struct IpcRequest {
    pub method: String,
    pub params: Value,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

/// Default runtime directory for UNIX sockets (`$XDG_RUNTIME_DIR/glyphst-files`).
pub fn default_runtime_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("glyphst-files");
    }
    std::env::temp_dir().join("glyphst-files")
}

/// Resolve the active running instance directory for `glyphst-files ctl`.
pub fn discover_instance_dir(override_dir: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = override_dir {
        return Ok(dir);
    }
    if let Ok(env_dir) = std::env::var("GLYPHST_INSTANCE_DIR")
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    let latest = default_runtime_dir().join("latest");
    if latest.exists() {
        let resolved = std::fs::canonicalize(&latest).unwrap_or(latest);
        return Ok(resolved);
    }
    anyhow::bail!(
        "No running glyphst-files instance found under {}",
        default_runtime_dir().display()
    )
}

/// Hyprland-inspired Dual-Socket UNIX IPC server (`cmd.sock` JSON-RPC + `events.sock` push stream).
pub struct IpcServerHandle {
    pub instance_dir: PathBuf,
    pub cmd_sock: PathBuf,
    pub events_sock: PathBuf,
    latest_link: PathBuf,
    event_tx: broadcast::Sender<String>,
    cmd_task: tokio::task::JoinHandle<()>,
    events_task: tokio::task::JoinHandle<()>,
}

impl IpcServerHandle {
    pub fn start(
        base_dir: PathBuf,
        cmd_tx: mpsc::UnboundedSender<IpcRequest>,
    ) -> Result<Self> {
        let instance_dir = base_dir.join(format!("pid-{}", std::process::id()));
        std::fs::create_dir_all(&instance_dir)
            .with_context(|| format!("failed to create IPC dir {}", instance_dir.display()))?;

        let cmd_sock = instance_dir.join("cmd.sock");
        let events_sock = instance_dir.join("events.sock");
        let _ = std::fs::remove_file(&cmd_sock);
        let _ = std::fs::remove_file(&events_sock);

        let cmd_listener = UnixListener::bind(&cmd_sock)
            .with_context(|| format!("failed to bind {}", cmd_sock.display()))?;
        let events_listener = UnixListener::bind(&events_sock)
            .with_context(|| format!("failed to bind {}", events_sock.display()))?;

        let latest_link = base_dir.join("latest");
        let _ = std::fs::remove_file(&latest_link);
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&instance_dir, &latest_link);

        let (event_tx, _) = broadcast::channel::<String>(256);

        // Socket 1: `cmd.sock` newline-delimited JSON-RPC 2.0
        let cmd_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = cmd_listener.accept().await else {
                    break;
                };
                let tx = cmd_tx.clone();
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut line = String::new();
                    while let Ok(n) = reader.read_line(&mut line).await {
                        if n == 0 {
                            break;
                        }
                        let raw = line.trim();
                        if raw.is_empty() {
                            line.clear();
                            continue;
                        }
                        let resp = match serde_json::from_str::<Value>(raw) {
                            Ok(val) => {
                                let id = val.get("id").cloned().unwrap_or(Value::Null);
                                let method = val
                                    .get("method")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let params = val.get("params").cloned().unwrap_or(Value::Null);
                                let (reply_tx, reply_rx) = oneshot::channel();
                                if tx
                                    .send(IpcRequest {
                                        method,
                                        params,
                                        reply: reply_tx,
                                    })
                                    .is_err()
                                {
                                    json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "error": { "code": -32001, "message": "kernel unavailable" }
                                    })
                                } else {
                                    match reply_rx.await {
                                        Ok(Ok(res)) => json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": res
                                        }),
                                        Ok(Err(msg)) => json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "error": { "code": -32000, "message": msg }
                                        }),
                                        Err(_) => json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "error": { "code": -32002, "message": "request dropped" }
                                        }),
                                    }
                                }
                            }
                            Err(e) => json!({
                                "jsonrpc": "2.0",
                                "id": Value::Null,
                                "error": { "code": -32700, "message": format!("parse error: {e}") }
                            }),
                        };
                        let mut out = resp.to_string();
                        out.push('\n');
                        if write_half.write_all(out.as_bytes()).await.is_err() {
                            break;
                        }
                        line.clear();
                    }
                });
            }
        });

        // Socket 2: `events.sock` push-based real-time event stream
        let ev_tx_clone = event_tx.clone();
        let events_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = events_listener.accept().await else {
                    break;
                };
                let mut rx = ev_tx_clone.subscribe();
                tokio::spawn(async move {
                    while let Ok(msg) = rx.recv().await {
                        if stream.write_all(msg.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        Ok(Self {
            instance_dir,
            cmd_sock,
            events_sock,
            latest_link,
            event_tx,
            cmd_task,
            events_task,
        })
    }

    pub fn event_sender(&self) -> broadcast::Sender<String> {
        self.event_tx.clone()
    }

    pub fn cleanup_files(&self) {
        let _ = std::fs::remove_file(&self.cmd_sock);
        let _ = std::fs::remove_file(&self.events_sock);
        let _ = std::fs::remove_dir(&self.instance_dir);
        if let Ok(target) = std::fs::read_link(&self.latest_link)
            && target == self.instance_dir
        {
            let _ = std::fs::remove_file(&self.latest_link);
        }
    }
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.cmd_task.abort();
        self.events_task.abort();
        self.cleanup_files();
    }
}

pub fn format_ipc_event(event_name: &str, data: Value) -> String {
    let mut s = json!({ "event": event_name, "data": data }).to_string();
    s.push('\n');
    s
}

/// Write a `SessionSnapshot` JSON file in `runtime_dir` for XMonad `--resume`.
pub fn write_resume_snapshot(runtime_dir: &Path, json_payload: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(runtime_dir)?;
    let path = runtime_dir.join(format!("resume-{}.json", std::process::id()));
    std::fs::write(&path, json_payload)?;
    Ok(path)
}
