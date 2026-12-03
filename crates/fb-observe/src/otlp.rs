//! OTLP/HTTP export with the JSON encoding (`/v1/traces`, `/v1/metrics`), which every OpenTelemetry collector takes.
//!
//! A run is one trace. Its trace id and its own span's id are made from the run's id (the first bytes of a SHA-256),
//! so every step of the run is a child of the run's span, whichever request, server or job recorded it, and the
//! run's span itself is sent once the run ends. Span names and attributes follow the GenAI semantic conventions:
//! `invoke_agent <agent>` for the run, `execute_tool <tool>` for each SQL statement and tool call.

use crate::metrics::{BOUNDS, Metrics};
use crate::{Entry, RunEnd, now_ms};
use fb_core::Secret;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

pub(crate) struct Otlp {
    traces: String,
    metrics: String,
    headers: reqwest::header::HeaderMap,
    service: String,
    http: reqwest::Client,
}

fn hex_of(seed: &str, bytes: usize) -> String {
    hex::encode(&Sha256::digest(seed.as_bytes())[..bytes])
}

/// The trace id of run `run`: 16 bytes, as 32 hex digits.
pub(crate) fn trace_id(run: &str) -> String {
    hex_of(&format!("forkbase:trace:{run}"), 16)
}

/// The id of run `run`'s own span: 8 bytes, as 16 hex digits.
pub(crate) fn root_span_id(run: &str) -> String {
    hex_of(&format!("forkbase:run:{run}"), 8)
}

fn nanos(ms: i64) -> String {
    (ms.max(0) as u128 * 1_000_000).to_string()
}

fn attr(key: &str, v: impl Into<Value>) -> Value {
    let v: Value = v.into();
    let value = match &v {
        Value::Bool(b) => json!({ "boolValue": b }),
        Value::Number(n) if n.is_i64() || n.is_u64() => json!({ "intValue": n.to_string() }),
        Value::Number(n) => json!({ "doubleValue": n.as_f64() }),
        Value::String(s) => json!({ "stringValue": s }),
        other => json!({ "stringValue": other.to_string() }),
    };
    json!({ "key": key, "value": value })
}

/// An entry as a span.
pub(crate) fn span(e: &Entry) -> Value {
    let d = &e.detail;
    let tool = match e.kind.as_str() {
        "sql" => Some("run_sql".to_string()),
        "tool" => Some(d.get("tool").and_then(Value::as_str).unwrap_or("tool").to_string()),
        _ => None,
    };
    let llm = e.kind == "llm";
    let model = d.get("model").and_then(Value::as_str).unwrap_or("unknown");
    let name = match &tool {
        Some(t) => format!("execute_tool {t}"),
        None if llm => format!("chat {model}"),
        None => e.kind.clone(),
    };
    let mut attrs = vec![
        attr("gen_ai.conversation.id", e.run_id.as_str()),
        attr("forkbase.run.id", e.run_id.as_str()),
        attr("forkbase.ledger.kind", e.kind.as_str()),
        attr("forkbase.ledger.id", e.id.as_str()),
    ];
    if let Some(t) = &tool {
        attrs.push(attr("gen_ai.operation.name", "execute_tool"));
        attrs.push(attr("gen_ai.tool.name", t.as_str()));
        attrs.push(attr("gen_ai.tool.type", "function"));
    }
    if llm {
        attrs.push(attr("gen_ai.operation.name", "chat"));
        attrs.push(attr("gen_ai.request.model", model));
        if let Some(p) = d.get("provider").and_then(Value::as_str) {
            attrs.push(attr("gen_ai.provider.name", p));
        }
        if let Some(m) = d.get("response_model").and_then(Value::as_str) {
            attrs.push(attr("gen_ai.response.model", m));
        }
        for (k, key) in [("input_tokens", "gen_ai.usage.input_tokens"), ("output_tokens", "gen_ai.usage.output_tokens")] {
            if let Some(n) = d.get(k).and_then(Value::as_i64) {
                attrs.push(attr(key, n));
            }
        }
        for (k, key) in [("connection", "forkbase.connection"), ("cost_usd", "forkbase.cost_usd"), ("result", "forkbase.result")] {
            if let Some(v) = d.get(k).filter(|v| v.is_string() || v.is_number()) {
                attrs.push(attr(key, v.clone()));
            }
        }
    }
    if let Some(a) = &e.actor {
        attrs.push(attr("forkbase.actor", a.as_str()));
    }
    if let Some(sql) = d.get("sql").and_then(Value::as_str) {
        attrs.push(attr("db.system.name", "postgresql"));
        attrs.push(attr("db.query.text", sql));
    }
    for (k, key) in [("rows", "forkbase.rows"), ("via", "forkbase.via"), ("policy", "forkbase.policy"), ("by", "forkbase.by")] {
        if let Some(v) = d.get(k).filter(|v| v.is_string() || v.is_number()) {
            attrs.push(attr(key, v.clone()));
        }
    }
    let start = e.at - e.duration_ms.unwrap_or(0);
    let status = if e.status == "ok" {
        json!({ "code": 1 })
    } else {
        let msg = d.get("error").and_then(Value::as_str).unwrap_or(&e.summary);
        json!({ "code": 2, "message": msg })
    };
    json!({
        "traceId": trace_id(&e.run_id),
        "spanId": hex_of(&format!("forkbase:entry:{}", e.id), 8),
        "parentSpanId": root_span_id(&e.run_id),
        "name": name,
        "kind": 1,
        "startTimeUnixNano": nanos(start),
        "endTimeUnixNano": nanos(e.at),
        "attributes": attrs,
        "status": status,
    })
}

/// A run's own span.
pub(crate) fn root(r: &RunEnd) -> Value {
    json!({
        "traceId": trace_id(&r.run_id),
        "spanId": root_span_id(&r.run_id),
        "name": format!("invoke_agent {}", r.agent),
        "kind": 1,
        "startTimeUnixNano": nanos(r.started_at),
        "endTimeUnixNano": nanos(r.ended_at.max(r.started_at)),
        "attributes": [
            attr("gen_ai.operation.name", "invoke_agent"),
            attr("gen_ai.agent.name", r.agent.as_str()),
            attr("gen_ai.agent.id", r.agent_id.as_str()),
            attr("gen_ai.conversation.id", r.run_id.as_str()),
            attr("forkbase.run.id", r.run_id.as_str()),
            attr("forkbase.run.intent", r.intent.as_str()),
            attr("forkbase.run.outcome", r.outcome.as_str()),
        ],
        "status": { "code": 1 },
    })
}

impl Otlp {
    pub(crate) fn new(endpoint: &str, headers: &[Secret], service: &str) -> Result<Otlp, String> {
        let mut h = reqwest::header::HeaderMap::new();
        for x in headers {
            let (k, v) = x.as_str().split_once('=').ok_or("observe.otlp_headers: name=value each")?;
            let k = reqwest::header::HeaderName::from_bytes(k.trim().as_bytes())
                .map_err(|_| format!("observe.otlp_headers: {:?} is not a header name", k.trim()))?;
            let v = reqwest::header::HeaderValue::from_str(v.trim()).map_err(|_| "observe.otlp_headers: a value is not valid")?;
            h.insert(k, v);
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("forkbase/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        let base = endpoint.trim_end_matches('/');
        Ok(Otlp {
            traces: format!("{base}/v1/traces"),
            metrics: format!("{base}/v1/metrics"),
            headers: h,
            service: service.to_string(),
            http,
        })
    }

    fn resource(&self) -> Value {
        json!({ "attributes": [
            attr("service.name", self.service.as_str()),
            attr("service.version", env!("CARGO_PKG_VERSION")),
        ]})
    }

    fn scope() -> Value {
        json!({ "name": "forkbase", "version": env!("CARGO_PKG_VERSION") })
    }

    async fn post(&self, url: &str, body: &Value) {
        let res = self.http.post(url).headers(self.headers.clone()).json(body).send().await;
        match res {
            Ok(r) if r.status().is_success() => {}
            Ok(r) => tracing::warn!(status = r.status().as_u16(), "observe: OTLP export to {url} refused"),
            Err(e) => tracing::warn!("observe: OTLP export to {url}: {e}"),
        }
    }

    pub(crate) async fn send_spans(&self, entries: &[Entry], ends: &[RunEnd]) {
        let mut spans: Vec<Value> = entries.iter().map(span).collect();
        spans.extend(ends.iter().map(root));
        if spans.is_empty() {
            return;
        }
        let body = json!({ "resourceSpans": [{
            "resource": self.resource(),
            "scopeSpans": [{ "scope": Self::scope(), "spans": spans }],
        }]});
        self.post(&self.traces, &body).await;
    }

    pub(crate) async fn send_metrics(&self, m: &Metrics, dropped: u64, start: i64) {
        let s = m.snapshot();
        let (t0, t) = (nanos(start), nanos(now_ms()));
        let point = |attrs: Vec<Value>, n: u64| json!({ "attributes": attrs, "startTimeUnixNano": t0, "timeUnixNano": t, "asInt": n.to_string() });
        let sum = |name: &str, unit: &str, desc: &str, points: Vec<Value>| {
            json!({ "name": name, "unit": unit, "description": desc,
                    "sum": { "aggregationTemporality": 2, "isMonotonic": true, "dataPoints": points } })
        };
        let entries = s.entries.iter().map(|((k, st), n)| point(vec![attr("kind", k.as_str()), attr("status", st.as_str())], *n)).collect();
        let runs = s.runs.iter().map(|(o, n)| point(vec![attr("outcome", o.as_str())], *n)).collect();
        let tools: Vec<Value> = s
            .tools
            .iter()
            .map(|(name, h)| {
                json!({
                    "attributes": [attr("gen_ai.tool.name", name.as_str())],
                    "startTimeUnixNano": t0, "timeUnixNano": t,
                    "count": h.count.to_string(), "sum": h.sum,
                    "bucketCounts": h.buckets.iter().map(|b| b.to_string()).collect::<Vec<_>>(),
                    "explicitBounds": BOUNDS,
                })
            })
            .collect();
        let metrics = vec![
            sum("forkbase.ledger.entries", "{entry}", "Steps of agent runs kept in the ledger.", entries),
            sum("forkbase.ledger.dropped", "{entry}", "Ledger entries that couldn't be kept.", vec![point(vec![], dropped)]),
            sum("forkbase.runs", "{run}", "Agent runs by what happened to them.", runs),
            json!({ "name": "forkbase.agent.tool.duration", "unit": "s",
                    "description": "How long agents' SQL statements and tool calls took.",
                    "histogram": { "aggregationTemporality": 2, "dataPoints": tools } }),
        ];
        let body = json!({ "resourceMetrics": [{
            "resource": self.resource(),
            "scopeMetrics": [{ "scope": Self::scope(), "metrics": metrics }],
        }]});
        self.post(&self.metrics, &body).await;
    }
}
