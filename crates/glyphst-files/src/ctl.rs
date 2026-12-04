use anyhow::{Context, Result};
use glyphst_core::discover_instance_dir;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Execute `glyphst-files ctl <subcommand>` against the running instance's Dual-Socket IPC.
pub async fn run_ctl(args: &[String]) -> Result<()> {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return Ok(());
    }

    let inst_dir = discover_instance_dir(None)?;
    let cmd = args[0].as_str();

    if cmd == "events" {
        let sock = inst_dir.join("events.sock");
        let stream = UnixStream::connect(&sock)
            .await
            .with_context(|| format!("failed to connect to {}", sock.display()))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).await? > 0 {
            print!("{line}");
            line.clear();
        }
        return Ok(());
    }

    let (method, params) = match cmd {
        "ping" => ("ping", json!({})),
        "query" => {
            let uri = args.get(1).map(String::as_str).unwrap_or("state:///buffers");
            ("query", json!({ "uri": uri }))
        }
        "list" => {
            let uri = args.get(1).map(String::as_str).unwrap_or("state:///");
            ("list", json!({ "uri": uri }))
        }
        "dispatch" => {
            let action = args
                .get(1)
                .context("usage: glyphst-files ctl dispatch <action_id> [json_args]")?;
            let action_args = match args.get(2) {
                Some(raw) => serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.clone())),
                None => Value::Null,
            };
            ("dispatch", json!({ "action": action, "args": action_args }))
        }
        "open" => {
            let uri = args
                .get(1)
                .context("usage: glyphst-files ctl open <uri> [--view pager|editor|miller] [--split]")?;
            let mut view: Option<String> = None;
            let mut target = "same_window";
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--view" => {
                        if let Some(v) = args.get(i + 1) {
                            view = Some(v.clone());
                            i += 1;
                        }
                    }
                    "--split" | "--split-h" => target = "split_h",
                    "--split-v" => target = "split_v",
                    _ => {}
                }
                i += 1;
            }
            ("open", json!({ "uri": uri, "view": view, "target": target }))
        }
        "reload" => ("reload", json!({})),
        other => anyhow::bail!("unknown ctl subcommand '{other}'. Run `glyphst-files ctl --help`."),
    };

    let sock = inst_dir.join("cmd.sock");
    let mut stream = UnixStream::connect(&sock)
        .await
        .with_context(|| format!("failed to connect to {}", sock.display()))?;

    let mut payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
    .to_string();
    payload.push('\n');
    stream.write_all(payload.as_bytes()).await?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await?;

    let resp: Value = serde_json::from_str(&resp_line)
        .with_context(|| format!("invalid JSON-RPC reply: {resp_line}"))?;

    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown IPC error");
        anyhow::bail!("{msg}");
    }

    if cmd == "query"
        && let Some(content) = resp
            .get("result")
            .and_then(|r| r.get("content"))
            .and_then(Value::as_str)
    {
        println!("{content}");
    } else if let Some(result) = resp.get("result") {
        println!("{}", serde_json::to_string_pretty(result)?);
    }

    Ok(())
}

fn print_usage() {
    println!(
        "glyphst-files ctl — Hyprland-style UNIX IPC client\n\n\
         USAGE:\n  \
           glyphst-files ctl ping\n  \
           glyphst-files ctl query <uri>        (e.g. state:///buffers, state:///jobs)\n  \
           glyphst-files ctl list <uri>         (e.g. state:///, file:///tmp)\n  \
           glyphst-files ctl dispatch <action> [json_args]\n  \
           glyphst-files ctl open <uri> [--view pager|editor|miller] [--split]\n  \
           glyphst-files ctl events             (stream live JSON events)\n  \
           glyphst-files ctl reload             (trigger XMonad compile & --resume reload)"
    );
}
