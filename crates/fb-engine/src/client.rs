//! A client for the engine's HTTP API: `POST /v1/<op>` with a JSON body, `POST /mcp`, `GET /v1/health`. Calls go as
//! the admin (the database's own user) unless an agent's token is given, so the engine checks every step of an agent
//! as that agent's. Ported from chronos-gateway's `engine.rs`.

use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct EngineError {
    /// The engine's HTTP status; 0 when it couldn't be reached.
    pub status: u16,
    pub message: String,
    /// The SQLSTATE, where the engine gives one.
    pub code: Option<String>,
    /// A merge's conflicting rows.
    pub conflicts: Option<Value>,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.code {
            Some(c) => write!(f, "{} ({c})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for EngineError {}

impl EngineError {
    fn unreachable(e: impl std::fmt::Display) -> EngineError {
        EngineError { status: 0, message: format!("the engine can't be reached: {e}"), code: None, conflicts: None }
    }

    fn not_started() -> EngineError {
        EngineError { status: 503, message: "the engine isn't started".into(), code: Some("no_engine".into()), conflicts: None }
    }

    /// The engine's error body, `{"error": "..."}` or `{"error": {"message", "code", "conflicts"}}`.
    fn from_body(status: u16, body: &Value) -> EngineError {
        let e = &body["error"];
        let message = e["message"].as_str().or(e.as_str()).unwrap_or("the engine refused it").to_string();
        EngineError {
            status,
            message,
            code: e["code"].as_str().map(String::from),
            conflicts: e.get("conflicts").filter(|c| !c.is_null()).cloned(),
        }
    }

    /// A merge held for a person by the agent's merge policy (it waits in SHOW REVIEWS).
    pub fn held(&self) -> bool {
        self.message.contains("SHOW REVIEWS")
    }

    /// A merge refused because what its world read changed since the fork (not a conflict of written rows).
    pub fn stale_reads(&self) -> bool {
        self.message.ends_with("redo the work in a new world forked from now")
    }

    /// Rows both sides changed: settled by a person, or by merging again.
    pub fn conflict(&self) -> bool {
        self.code.as_deref() == Some("40001")
            || self.conflicts.is_some()
            || ["settle them as any conflict", "changed on both sides", "changed in Postgres since"]
                .iter()
                .any(|m| self.message.contains(m))
    }
}

/// Where the engine is and the admin token it takes.
#[derive(Clone)]
pub struct Target {
    pub url: String,
    pub admin_token: String,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target").field("url", &self.url).finish_non_exhaustive()
    }
}

/// The engine's client. Cheap to clone; every clone sees the target the supervisor sets at each start.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<RwLock<Option<(Target, reqwest::Client)>>>,
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

/// A client that trusts `ca_pem` alone, over https only: the authority made for one start of the engine, so a
/// process that took the engine's port first can't answer as it and is never handed a token.
pub fn pinned_client(ca_pem: &str) -> Result<reqwest::Client, String> {
    let ca = reqwest::Certificate::from_pem(ca_pem.as_bytes()).map_err(|e| format!("the engine's authority: {e}"))?;
    reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(5))
        .tls_built_in_root_certs(false)
        .add_root_certificate(ca)
        .https_only(true)
        .no_proxy()
        .build()
        .map_err(|e| format!("an HTTP client: {e}"))
}

impl Engine {
    pub fn new() -> Engine {
        Engine { inner: Arc::new(RwLock::new(None)) }
    }

    /// The engine started at `t`, reached only over TLS to a certificate `ca_pem` signed.
    pub fn set_pinned_target(&self, t: Target, ca_pem: &str) -> Result<(), String> {
        let c = pinned_client(ca_pem)?;
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = Some((t, c));
        Ok(())
    }

    /// Forgets the engine (it stopped).
    pub fn clear(&self) {
        *self.inner.write().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn now(&self) -> Result<(Target, reqwest::Client), EngineError> {
        self.inner.read().unwrap_or_else(|p| p.into_inner()).clone().ok_or_else(EngineError::not_started)
    }

    pub fn url(&self) -> Option<String> {
        self.inner.read().unwrap_or_else(|p| p.into_inner()).as_ref().map(|(t, _)| t.url.clone())
    }

    /// `POST /v1/<op>` with `body`, as the admin (`token` None) or as the agent whose token it is.
    pub async fn op(&self, op: &str, body: Value, token: Option<&str>) -> Result<Value, EngineError> {
        let (t, http) = self.now()?;
        let res = http
            .post(format!("{}/v1/{op}", t.url))
            .bearer_auth(token.unwrap_or(&t.admin_token))
            .json(&body)
            .send()
            .await
            .map_err(EngineError::unreachable)?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(EngineError::unreachable)?;
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "error": text }));
        if (200..300).contains(&status) { Ok(v) } else { Err(EngineError::from_body(status, &v)) }
    }

    /// `POST /mcp`: one JSON-RPC message, as the agent whose token it is. None: a notification, answered with nothing.
    pub async fn mcp(&self, body: &Value, token: &str) -> Result<(u16, Option<Value>), EngineError> {
        let (t, http) = self.now()?;
        let res = http
            .post(format!("{}/mcp", t.url))
            .bearer_auth(token)
            .json(body)
            .send()
            .await
            .map_err(EngineError::unreachable)?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(EngineError::unreachable)?;
        if text.trim().is_empty() {
            return Ok((status, None));
        }
        Ok((status, Some(serde_json::from_str(&text).unwrap_or_else(|_| json!({ "error": text })))))
    }

    /// `POST /mcp` as the agent whose token it is (the engine's MCP serves agents only): one tool call, answered with
    /// its text (`isError` as an error).
    pub async fn tool(&self, name: &str, arguments: Value, token: &str) -> Result<String, EngineError> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
        let (status, v) = self.mcp(&body, token).await?;
        let v = v.unwrap_or(Value::Null);
        if let Some(e) = v.get("error") {
            return Err(EngineError::from_body(if status < 300 { 400 } else { status }, &json!({ "error": e["message"].as_str().unwrap_or("the engine refused") })));
        }
        let text = v["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if v["result"]["isError"] == true {
            return Err(EngineError::from_body(400, &json!({ "error": text })));
        }
        Ok(text)
    }

    /// Whether the engine answers its health check.
    pub async fn healthy(&self) -> bool {
        let Ok((t, http)) = self.now() else { return false };
        matches!(http.get(format!("{}/v1/health", t.url)).send().await, Ok(r) if r.status().is_success())
    }

    /// The engine's version (given only to the admin); None when it doesn't answer.
    pub async fn version(&self) -> Option<String> {
        let (t, http) = self.now().ok()?;
        let v: Value =
            http.get(format!("{}/v1/health", t.url)).bearer_auth(&t.admin_token).send().await.ok()?.json().await.ok()?;
        v["version"].as_str().map(String::from)
    }

    /// SQL as the admin on `branch` (main by default): the last statement's rows, as objects.
    pub async fn sql(&self, sql: &str, params: Vec<Value>, branch: Option<&str>) -> Result<Vec<Value>, EngineError> {
        let mut body = json!({ "sql": sql, "params": params });
        if let Some(b) = branch {
            body["branch"] = b.into();
        }
        let v = self.op("sql", body, None).await?;
        let results = v["results"].as_array().cloned().unwrap_or_default();
        Ok(results.last().and_then(|r| r["rows"].as_array().cloned()).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_told_apart() {
        let said = |m: &str| EngineError { status: 400, message: m.into(), code: Some("40001".into()), conflicts: None };
        let stale = said("merging w read t/1, which changed since it forked; redo the work in a new world forked from now");
        assert!(stale.stale_reads());
        assert!(!said("t/1 changed on both sides: settle them as any conflict").stale_reads());
        let held = EngineError::from_body(409, &json!({"error": {"message": "held for review: see SHOW REVIEWS"}}));
        assert!(held.held() && held.code.is_none());
        let plain = EngineError::from_body(500, &json!({"error": "boom"}));
        assert_eq!((plain.status, plain.message.as_str()), (500, "boom"));
    }

    #[tokio::test]
    async fn an_engine_not_started_is_said_so() {
        let e = Engine::new();
        assert!(!e.healthy().await);
        assert_eq!(e.op("status", json!({}), None).await.unwrap_err().status, 503);
        assert!(format!("{:?}", Target { url: "u".into(), admin_token: "secret".into() }).contains("u"));
        assert!(!format!("{:?}", Target { url: "u".into(), admin_token: "secret".into() }).contains("secret"));
    }
}
