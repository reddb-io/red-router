//! `red-routerd mcp-stdio`: the management MCP server's stdio transport
//! (legacy `bin/mcp-server.mjs` and `startMcpStdio`).
//!
//! The legacy stdio server is a separate process whose tools call the
//! router's HTTP API with `OMNIROUTE_API_KEY`. This bridge does the same with
//! the whole protocol: it reads one JSON-RPC message per line on standard
//! input, relays it to the running daemon's `POST /api/mcp/stdio` (so tools,
//! scopes, the audit trail and the CCR store are the daemon's), and writes
//! each reply as one line on standard output, which carries nothing else.
//! Every five seconds it sends a heartbeat notification, which
//! `/api/mcp/status` reports as the stdio process liveness.
//!
//! The daemon is `RED_ROUTER_MCP_URL`, else `http://` and
//! `RED_ROUTER_LISTEN` (`127.0.0.1:19091` by default); the credential is
//! `RED_ROUTER_MCP_KEY`, else the legacy `OMNIROUTE_API_KEY` or
//! `ROUTER_API_KEY`: a client key with the `mcp:connect` (or `manage`)
//! scope, or the admin key. The daemon answers whatever `mcp_enabled` and
//! `mcp_transport` say, as the legacy stdio process does. A message the
//! daemon cannot answer gets a JSON-RPC error carrying the HTTP status and
//! body.

use serde_json::{json, Value};
use std::error::Error;
use std::io::{BufRead, Write};

use crate::control_plane::mcp_server::{
    STDIO_HEARTBEAT_MS, STDIO_PID_HEADER, STDIO_SESSION_HEADER,
};

#[derive(Clone)]
struct Relay {
    client: reqwest::Client,
    url: String,
    key: String,
    session: String,
}

/// What the daemon made of one relayed line.
enum Relayed {
    /// The reply body (one JSON value).
    Reply(Value),
    /// Notifications alone.
    Accepted,
    /// The daemon refused or could not be reached.
    Failed(String),
}

impl Relay {
    async fn send(&self, body: String) -> Relayed {
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.key)
            .header("content-type", "application/json")
            .header(STDIO_SESSION_HEADER, &self.session)
            .header(STDIO_PID_HEADER, std::process::id().to_string())
            .body(body)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => return Relayed::Failed(format!("RedRouter API unreachable: {error}")),
        };
        let status = response.status();
        if status == reqwest::StatusCode::ACCEPTED {
            return Relayed::Accepted;
        }
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Relayed::Failed(format!("RedRouter API error [{}]: {text}", status.as_u16()));
        }
        match serde_json::from_str(&text) {
            Ok(reply) => Relayed::Reply(reply),
            Err(_) => Relayed::Failed("RedRouter API answered with invalid JSON".to_owned()),
        }
    }
}

/// The reply line for one input line, if any.
async fn relay_line(relay: &Relay, line: &str) -> Option<String> {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Some(
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "Parse error"}})
                .to_string(),
        );
    };
    match relay.send(line.to_owned()).await {
        Relayed::Reply(reply) => Some(reply.to_string()),
        Relayed::Accepted => None,
        Relayed::Failed(error) => {
            eprintln!("[MCP] {error}");
            // A request still gets an answer; a notification does not.
            message
                .get("id")
                .filter(|_| message.get("method").is_some())
                .map(|id| {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": error}})
                        .to_string()
                })
        }
    }
}

fn endpoint() -> String {
    match std::env::var("RED_ROUTER_MCP_URL") {
        Ok(url) if !url.trim().is_empty() => url.trim().trim_end_matches('/').to_owned(),
        _ => {
            let listen =
                std::env::var("RED_ROUTER_LISTEN").unwrap_or_else(|_| "127.0.0.1:19091".to_owned());
            format!("http://{}", listen.trim())
        }
    }
}

fn credential() -> Option<String> {
    ["RED_ROUTER_MCP_KEY", "OMNIROUTE_API_KEY", "ROUTER_API_KEY"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|value| value.trim().to_owned())
        .find(|value| !value.is_empty())
}

fn session_id() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "cannot generate an MCP stdio session id")?;
    Ok(hex::encode(bytes))
}

/// Run the bridge until standard input closes.
pub async fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    let key = credential().ok_or(
        "set RED_ROUTER_MCP_KEY (or OMNIROUTE_API_KEY) to a client key with the mcp:connect scope or to the admin key",
    )?;
    let base = endpoint();
    let relay = Relay {
        client: reqwest::Client::builder().no_proxy().build()?,
        url: format!("{base}/api/mcp/stdio"),
        key,
        session: session_id()?,
    };
    let heartbeat = relay.clone();
    let beat = tokio::spawn(async move {
        let period = std::time::Duration::from_millis(STDIO_HEARTBEAT_MS.unsigned_abs());
        let mut ticks = tokio::time::interval(period);
        loop {
            ticks.tick().await;
            let notice = json!({"jsonrpc": "2.0", "method": "notifications/heartbeat"});
            if let Relayed::Failed(error) = heartbeat.send(notice.to_string()).await {
                eprintln!("[MCP] heartbeat: {error}");
            }
        }
    });
    eprintln!("[MCP] red-routerd MCP bridge (stdio transport) relaying to {base}");
    // Standard input is read on its own thread (blocking reads), one line
    // at a time, in order.
    let (lines, mut incoming) = tokio::sync::mpsc::unbounded_channel::<std::io::Result<String>>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let failed = line.is_err();
            if lines.send(line).is_err() || failed {
                break;
            }
        }
    });
    let result = async {
        while let Some(line) = incoming.recv().await {
            let line = line?;
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(reply) = relay_line(&relay, line).await {
                let mut stdout = std::io::stdout().lock();
                stdout.write_all(reply.as_bytes())?;
                stdout.write_all(b"\n")?;
                stdout.flush()?;
            }
        }
        Ok::<(), Box<dyn Error + Send + Sync>>(())
    }
    .await;
    beat.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unparsable_lines_and_unreachable_daemons_answer_json_rpc_errors() {
        let relay = Relay {
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            // A closed port: every relay fails.
            url: "http://127.0.0.1:1/api/mcp/stdio".to_owned(),
            key: "k".to_owned(),
            session: session_id().unwrap(),
        };
        let parse: Value = serde_json::from_str(&relay_line(&relay, "{").await.unwrap()).unwrap();
        assert_eq!(parse["error"]["code"], -32700);
        let failed: Value = serde_json::from_str(
            &relay_line(&relay, r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(failed["id"], 7);
        assert_eq!(failed["error"]["code"], -32603);
        assert!(
            relay_line(&relay, r#"{"jsonrpc":"2.0","method":"notifications/x"}"#)
                .await
                .is_none()
        );
        assert_eq!(relay.session.len(), 32);
    }
}
