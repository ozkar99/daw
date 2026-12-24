use std::env;
use std::process;

use daw_control::{
    list_live_sessions, send_to_session, Action, ControlRequest, ControlResponse, NodeId,
};
use serde_json::{json, Value};

fn print_usage() {
    eprintln!(
        "\
daw-cli — control running DAW sessions over local IPC

USAGE:
  daw-cli sessions
  daw-cli [--pid <PID>] discover [node] [--depth <N>]
  daw-cli [--pid <PID>] describe <node>
  daw-cli [--pid <PID>] search [query]
  daw-cli [--pid <PID>] state <node>
  daw-cli [--pid <PID>] exec <action_id> [json_args]

OPTIONS:
  --pid <PID>    Target a specific DAW session (defaults to most recent)
  --depth <N>    Max traversal depth for `discover` (default: 2)
  -h, --help     Show this help message"
    );
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {}", err);
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if raw_args.is_empty()
        || raw_args
            .iter()
            .any(|a| a == "-h" || a == "--help" || a == "help")
    {
        print_usage();
        return Ok(());
    }

    let mut pid: Option<u32> = None;
    let mut depth: usize = 2;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--pid" => {
                i += 1;
                let val = raw_args
                    .get(i)
                    .ok_or_else(|| "missing value for --pid".to_string())?;
                pid = Some(
                    val.parse::<u32>()
                        .map_err(|_| format!("invalid --pid '{}'", val))?,
                );
            }
            "--depth" => {
                i += 1;
                let val = raw_args
                    .get(i)
                    .ok_or_else(|| "missing value for --depth".to_string())?;
                depth = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --depth '{}'", val))?;
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }

    let cmd = positional
        .first()
        .map(String::as_str)
        .ok_or_else(|| "missing command (run `daw-cli --help`)".to_string())?;

    if cmd == "sessions" {
        let sessions = list_live_sessions();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "sessions": sessions }))
                .map_err(|e| e.to_string())?
        );
        return Ok(());
    }

    let request = match cmd {
        "discover" => {
            let start = positional
                .get(1)
                .cloned()
                .unwrap_or_else(|| "app".to_string());
            ControlRequest::Discover {
                start: NodeId::from(start),
                max_depth: depth,
            }
        }
        "describe" => {
            let node = positional
                .get(1)
                .ok_or_else(|| "usage: daw-cli describe <node>".to_string())?;
            ControlRequest::Describe {
                node: NodeId::from(node.as_str()),
            }
        }
        "search" => {
            let query = positional.get(1).cloned().unwrap_or_default();
            ControlRequest::Search { query }
        }
        "state" => {
            let node = positional
                .get(1)
                .ok_or_else(|| "usage: daw-cli state <node>".to_string())?;
            ControlRequest::GetState {
                node: NodeId::from(node.as_str()),
            }
        }
        "exec" => {
            let action_id = positional
                .get(1)
                .ok_or_else(|| "usage: daw-cli exec <action_id> [json_args]".to_string())?;
            let args: Value = match positional.get(2) {
                Some(raw_json) => serde_json::from_str(raw_json)
                    .map_err(|e| format!("invalid JSON args: {}", e))?,
                None => json!({}),
            };
            ControlRequest::Execute(Action::new(action_id.as_str(), args))
        }
        other => {
            return Err(format!(
                "unknown command '{}' (run `daw-cli --help`)",
                other
            ))
        }
    };

    let (_session, response) = send_to_session(pid, &request)?;
    let is_error = matches!(response, ControlResponse::Error { .. });
    let rendered = serde_json::to_string_pretty(&response).map_err(|e| e.to_string())?;

    if is_error {
        eprintln!("{}", rendered);
        process::exit(1);
    }

    println!("{}", rendered);
    Ok(())
}
