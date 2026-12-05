//! Forkbase's own model calls: a model connection (`anthropic`, `openai`, `openai_compatible`) asked with a system
//! prompt and messages, its answer's text given back piece by piece as the provider streams it (or whole, when the
//! provider answers without streaming). The dashboard's SQL assistant uses it.
//!
//! These calls are made by the server for an admin, not by a run, so no run's policy or budget applies and nothing is
//! metered to a run (as with the embeddings vector collections ask for). The connection's `last_used_at` is updated.

use crate::Gateway;
use crate::connections::Conn;
use axum::http::StatusCode;
use fb_agents::{Fail, Res};
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Duration;

/// The kinds of connection a model is reached through.
pub const MODEL_KINDS: [&str; 3] = ["anthropic", "openai", "openai_compatible"];
/// The model asked of an Anthropic connection when none is named.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-sonnet-5-5";
/// How long a provider may take to start answering.
const FIRST_BYTE: Duration = Duration::from_secs(120);
/// How long a whole answer may take.
const WHOLE: Duration = Duration::from_secs(300);
/// The largest answer read whole (one that isn't streamed).
const MAX_ANSWER: usize = 4 << 20;

/// A question for a model.
#[derive(Debug, Clone)]
pub struct Ask {
    /// `<connection>/<model>`, a bare model (when one model connection is set up), or None: the only model
    /// connection, with `DEFAULT_ANTHROPIC_MODEL` when it is Anthropic's.
    pub model: Option<String>,
    pub system: String,
    /// `(role, text)`: `user` or `assistant`, in order.
    pub messages: Vec<(String, String)>,
    pub max_tokens: u32,
}

/// An answer on its way: which model answers, and its text as it comes (an `Err` ends it: the provider failed).
pub struct Answer {
    /// `<connection>/<model>`.
    pub model: String,
    pub text: BoxStream<'static, Result<String, String>>,
}

/// Why no model can be asked, with where to fix it.
fn no_connection() -> Fail {
    Fail::new(
        StatusCode::BAD_REQUEST,
        "no_model_connection",
        "no model connection is set up: an admin adds one in the dashboard (Settings, Connections), of kind anthropic, \
         openai or openai_compatible, or with POST /gateway/v1/connections",
    )
}

impl Gateway {
    /// The connection and model `name` means (see `Ask::model`).
    pub async fn model_target(&self, name: Option<&str>) -> Res<(Conn, String)> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some((c, m)) = name.and_then(|n| n.split_once('/'))
            && let Some(conn) = self.connections().get(c).await?
        {
            if !MODEL_KINDS.contains(&conn.kind.as_str()) {
                return Err(Fail::bad(format!("connection {c} is a {} connection, not a model provider's", conn.kind)));
            }
            if m.is_empty() {
                return Err(Fail::bad(format!("model: {c}/<model>")));
            }
            return Ok((conn, m.to_string()));
        }
        let mut all = vec![];
        for v in self.connections().list().await? {
            if let (Some(n), Some(k)) = (v["name"].as_str(), v["kind"].as_str())
                && MODEL_KINDS.contains(&k)
            {
                all.push(n.to_string());
            }
        }
        let one = match all.as_slice() {
            [] => return Err(no_connection()),
            [one] => one.clone(),
            many => {
                return Err(Fail::bad(format!(
                    "several model connections are set up ({}): name the model as <connection>/<model>, or set gateway.assistant_model",
                    many.join(", ")
                )));
            }
        };
        let conn = self.connections().get(&one).await?.ok_or_else(no_connection)?;
        let model = match name {
            Some(m) => m.to_string(),
            None if conn.kind == "anthropic" => DEFAULT_ANTHROPIC_MODEL.to_string(),
            None => {
                return Err(Fail::bad(format!(
                    "which model of connection {one}? name it as {one}/<model>, or set gateway.assistant_model"
                )));
            }
        };
        Ok((conn, model))
    }

    /// Asks a model; its answer streams back. Fails before any text when the provider can't be reached or refuses.
    pub async fn complete(&self, ask: Ask) -> Res<Answer> {
        let (conn, model) = self.model_target(ask.model.as_deref()).await?;
        let anthropic = conn.kind == "anthropic";
        let base = conn.base().ok_or_else(|| Fail::bad(format!("connection {} has no base_url", conn.name)))?;
        let url = crate::llm::endpoint_for(&base, if anthropic { "messages" } else { "chat/completions" });
        let parsed = url::Url::parse(&url).map_err(|e| Fail::bad(format!("{url}: {e}")))?;
        let client = crate::net::client_for(&parsed, self.connections().allow_private(&conn), WHOLE)
            .await
            .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", e))?;
        let turns: Vec<Value> = ask.messages.iter().map(|(r, t)| json!({ "role": r, "content": t })).collect();
        let mut req = client.post(parsed);
        let body = if anthropic {
            if let Some(k) = conn.secret_str("api_key") {
                req = req.header("x-api-key", k);
            }
            req = req.header("anthropic-version", "2023-06-01");
            json!({ "model": model, "max_tokens": ask.max_tokens, "system": ask.system, "messages": turns, "stream": true })
        } else {
            if let Some(k) = conn.secret_str("api_key") {
                req = req.bearer_auth(k);
            }
            if let Some(o) = conn.meta_str("organization") {
                req = req.header("openai-organization", o);
            }
            let mut all = vec![json!({ "role": "system", "content": ask.system })];
            all.extend(turns);
            json!({ "model": model, "max_tokens": ask.max_tokens, "messages": all, "stream": true })
        };
        let res = tokio::time::timeout(FIRST_BYTE, req.json(&body).send())
            .await
            .map_err(|_| Fail::new(StatusCode::GATEWAY_TIMEOUT, "provider_timeout", format!("{} didn't answer in time", conn.name)))?
            .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "provider_unreachable", format!("{}: {}", conn.name, crate::connections::net_words(&e))))?;
        self.connections().touch(&conn.name).await;
        let status = res.status();
        let target = format!("{}/{model}", conn.name);
        if !status.is_success() {
            let text = res.text().await.unwrap_or_default();
            let said = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().or(v["message"].as_str()).map(String::from))
                .unwrap_or(text);
            let said: String = said.chars().take(300).collect();
            return Err(Fail::new(StatusCode::BAD_GATEWAY, "model_failed", format!("{target} answered {status}: {said}")));
        }
        let streamed = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.starts_with("text/event-stream"));
        tracing::info!(model = %target, streamed, "assistant: model asked");
        if !streamed {
            let bytes = res.bytes().await.map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "model_failed", format!("{target}: {e}")))?;
            if bytes.len() > MAX_ANSWER {
                return Err(Fail::new(StatusCode::BAD_GATEWAY, "model_failed", format!("{target}: the answer is larger than 4 MB")));
            }
            let v: Value = serde_json::from_slice(&bytes)
                .map_err(|e| Fail::new(StatusCode::BAD_GATEWAY, "model_failed", format!("{target}: the answer isn't JSON: {e}")))?;
            let text = whole_text(&v);
            return Ok(Answer { model: target, text: futures_util::stream::iter([Ok(text)]).boxed() });
        }
        let state = (res.bytes_stream().boxed(), Deltas::new(anthropic), VecDeque::<Result<String, String>>::new(), false);
        let text = futures_util::stream::unfold(state, |(mut s, mut d, mut q, mut done)| async move {
            loop {
                if let Some(x) = q.pop_front() {
                    return Some((x, (s, d, q, done)));
                }
                if done {
                    return None;
                }
                match s.next().await {
                    None => {
                        d.feed(b"\n");
                        q.extend(d.take());
                        done = true;
                    }
                    Some(Err(e)) => {
                        q.extend(d.take());
                        q.push_back(Err(format!("the model's answer broke off: {e}")));
                        done = true;
                    }
                    Some(Ok(chunk)) => {
                        d.feed(&chunk);
                        q.extend(d.take());
                    }
                }
            }
        })
        .boxed();
        Ok(Answer { model: target, text })
    }
}

/// The text of an answer that wasn't streamed: Anthropic's `content[].text`, or OpenAI's first choice's content.
fn whole_text(v: &Value) -> String {
    if let Some(blocks) = v["content"].as_array() {
        return blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("");
    }
    v["choices"][0]["message"]["content"].as_str().unwrap_or_default().to_string()
}

/// Reads an SSE stream's text deltas, line by line.
struct Deltas {
    anthropic: bool,
    line: Vec<u8>,
    out: Vec<Result<String, String>>,
}

impl Deltas {
    fn new(anthropic: bool) -> Deltas {
        Deltas { anthropic, line: vec![], out: vec![] }
    }

    fn feed(&mut self, chunk: &[u8]) {
        for &b in chunk {
            if b == b'\n' {
                self.take_line();
                self.line.clear();
            } else if self.line.len() < 1 << 20 {
                self.line.push(b);
            }
        }
    }

    fn take(&mut self) -> Vec<Result<String, String>> {
        std::mem::take(&mut self.out)
    }

    fn take_line(&mut self) {
        let line = String::from_utf8_lossy(&self.line);
        let Some(data) = line.trim_end_matches('\r').strip_prefix("data:") else { return };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        if v["type"] == "error" || v["error"].is_object() {
            let m = v["error"]["message"].as_str().unwrap_or("the provider sent an error");
            self.out.push(Err(m.to_string()));
            return;
        }
        let piece = if self.anthropic {
            (v["type"] == "content_block_delta" && v["delta"]["type"] == "text_delta").then(|| v["delta"]["text"].as_str()).flatten()
        } else {
            v["choices"][0]["delta"]["content"].as_str()
        };
        if let Some(p) = piece.filter(|p| !p.is_empty()) {
            self.out.push(Ok(p.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_deltas_are_read() {
        let mut d = Deltas::new(true);
        d.feed(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n");
        d.feed(b"data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"sel");
        assert!(d.take().is_empty(), "half a line waits");
        d.feed(b"ect 1\"}}\r\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"x\"}}\n");
        assert_eq!(d.take(), vec![Ok("select 1".to_string())]);
        d.feed(b"data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n");
        assert_eq!(d.take(), vec![Err("Overloaded".to_string())]);
    }

    #[test]
    fn openai_deltas_are_read() {
        let mut d = Deltas::new(false);
        d.feed(b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n");
        assert_eq!(d.take(), vec![Ok("hi".to_string())]);
    }

    #[test]
    fn whole_answers_are_read() {
        assert_eq!(whole_text(&json!({"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]})), "ab");
        assert_eq!(whole_text(&json!({"choices": [{"message": {"content": "c"}}]})), "c");
        assert_eq!(whole_text(&json!({})), "");
    }
}
