//! A client of an upstream MCP server over Streamable HTTP: `initialize`, then `tools/list` and `tools/call`, nothing
//! else. A server may answer a POST with JSON or with a server-sent-event stream; both are read. A session id the
//! server gives (`Mcp-Session-Id`) is sent back on every later request.

use crate::connections::{Conn, Connections, net_words};
use crate::net;
use serde_json::{Value, json};
use std::time::Duration;

/// The protocol version asked for; the server may answer with another it speaks.
const VERSION: &str = "2025-06-18";
/// The most of an answer read.
const MAX_BODY: usize = 4 * 1024 * 1024;
/// The most pages of `tools/list` read.
const MAX_PAGES: usize = 20;

/// Why a request didn't work: `Again` when trying later may (the network, a timeout, 429, 5xx), `Failed` when it won't.
#[derive(Debug)]
pub enum UpErr {
    Again(String),
    Failed(String),
}

impl UpErr {
    pub fn message(&self) -> &str {
        match self {
            UpErr::Again(m) | UpErr::Failed(m) => m,
        }
    }
}

pub struct Upstream {
    url: url::Url,
    token: Option<String>,
    http: reqwest::Client,
    session: Option<String>,
    version: String,
    next: i64,
    /// What `initialize` answered.
    pub info: Value,
}

/// The JSON-RPC message with id `id` in a server-sent-event stream.
fn from_events(text: &str, id: i64) -> Option<Value> {
    let mut data = String::new();
    let mut found = None;
    let mut flush = |data: &mut String| {
        if !data.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(data)
                && v["id"] == id
            {
                found = Some(v);
            }
            data.clear();
        }
    };
    for line in text.lines() {
        if line.is_empty() {
            flush(&mut data);
        } else if let Some(d) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    flush(&mut data);
    found
}

impl Upstream {
    /// Connects to the MCP server of connection `conn` (kind `mcp`) and initializes a session.
    pub async fn open(conns: &Connections, conn: &Conn, timeout: Duration) -> Result<Upstream, UpErr> {
        if conn.kind != "mcp" {
            return Err(UpErr::Failed(format!("connection {} is {}, not mcp", conn.name, conn.kind)));
        }
        let url = net::base_url(conn.meta_str("url").unwrap_or_default()).map_err(UpErr::Failed)?;
        let http = net::client_for(&url, conns.allow_private(conn), timeout).await.map_err(UpErr::Failed)?;
        let mut up = Upstream {
            url,
            token: conn.secret_str("bearer_token").filter(|t| !t.is_empty()).map(String::from),
            http,
            session: None,
            version: VERSION.into(),
            next: 1,
            info: Value::Null,
        };
        let init = up
            .rpc(
                "initialize",
                json!({ "protocolVersion": VERSION, "capabilities": {}, "clientInfo": { "name": "forkbase", "version": fb_core::VERSION } }),
            )
            .await?;
        if let Some(v) = init["protocolVersion"].as_str() {
            up.version = v.to_string();
        }
        up.info = json!({ "protocolVersion": init["protocolVersion"], "serverInfo": init["serverInfo"] });
        up.notify("notifications/initialized").await?;
        conns.touch(&conn.name).await;
        Ok(up)
    }

    fn request(&self, body: &Value) -> reqwest::RequestBuilder {
        let mut r = self
            .http
            .post(self.url.clone())
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", &self.version)
            .json(body);
        if let Some(t) = &self.token {
            r = r.bearer_auth(t);
        }
        if let Some(s) = &self.session {
            r = r.header("mcp-session-id", s);
        }
        r
    }

    fn status_err(s: reqwest::StatusCode) -> UpErr {
        let m = format!("the MCP server answered {s}");
        if s.as_u16() == 429 || s.is_server_error() || s.as_u16() == 408 { UpErr::Again(m) } else { UpErr::Failed(m) }
    }

    async fn notify(&mut self, method: &str) -> Result<(), UpErr> {
        let res = self.request(&json!({ "jsonrpc": "2.0", "method": method })).send().await.map_err(|e| UpErr::Again(net_words(&e)))?;
        if !res.status().is_success() {
            return Err(Self::status_err(res.status()));
        }
        Ok(())
    }

    /// One JSON-RPC request: its `result`.
    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, UpErr> {
        let id = self.next;
        self.next += 1;
        let res = self
            .request(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .send()
            .await
            .map_err(|e| UpErr::Again(net_words(&e)))?;
        if !res.status().is_success() {
            return Err(Self::status_err(res.status()));
        }
        if let Some(s) = res.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            self.session = Some(s.to_string());
        }
        let events = res.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.starts_with("text/event-stream"));
        let bytes = res.bytes().await.map_err(|e| UpErr::Again(net_words(&e)))?;
        if bytes.len() > MAX_BODY {
            return Err(UpErr::Failed(format!("the MCP server's answer is larger than {} MB", MAX_BODY / 1024 / 1024)));
        }
        let text = String::from_utf8_lossy(&bytes);
        let msg = if events {
            from_events(&text, id).ok_or_else(|| UpErr::Failed(format!("the MCP server's stream had no answer to {method}")))?
        } else {
            serde_json::from_str::<Value>(&text).map_err(|_| UpErr::Failed(format!("the MCP server's answer to {method} isn't JSON")))?
        };
        if let Some(e) = msg.get("error").filter(|e| !e.is_null()) {
            return Err(UpErr::Failed(format!("the MCP server refused {method}: {}", e["message"].as_str().unwrap_or("an error"))));
        }
        Ok(msg["result"].clone())
    }

    /// Every tool the server lists, page by page.
    pub async fn list_tools(&mut self) -> Result<Vec<Value>, UpErr> {
        let mut out = vec![];
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let r = self.rpc("tools/list", params).await?;
            out.extend(r["tools"].as_array().cloned().unwrap_or_default());
            match r["nextCursor"].as_str() {
                Some(c) if !c.is_empty() => cursor = Some(c.to_string()),
                _ => return Ok(out),
            }
        }
        Ok(out)
    }

    /// Calls tool `name`: its result (`content`, `structuredContent`?, `isError`?).
    pub async fn call(&mut self, name: &str, arguments: &Value) -> Result<Value, UpErr> {
        self.rpc("tools/call", json!({ "name": name, "arguments": arguments })).await
    }
}

/// A tool result's text, for an error or a ledger line.
pub fn result_text(r: &Value) -> String {
    let t: Vec<&str> = r["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
    if t.is_empty() { r.to_string() } else { t.join("\n") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_read() {
        let s = "event: message\ndata: {\"jsonrpc\":\"2.0\",\ndata: \"id\":3,\"result\":{\"b\":2}}\n\n";
        assert_eq!(from_events(s, 3).unwrap()["result"]["b"], 2, "data lines join with a line break");
        let s = "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{}}\n\ndata: {\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"a\":1}}\n";
        assert_eq!(from_events(s, 3).unwrap()["result"]["a"], 1);
        assert_eq!(result_text(&json!({ "content": [{ "type": "text", "text": "hi" }] })), "hi");
    }
}
