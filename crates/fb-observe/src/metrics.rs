//! Counters kept in memory since the server started: ledger entries by kind and status, runs by outcome, and how
//! long agents' SQL statements and tool calls took.

use crate::Entry;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Bucket bounds, in seconds, for tool and SQL durations.
pub(crate) const BOUNDS: [f64; 11] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0];

/// Bucket bounds, in seconds, for a model's first byte (same count as `BOUNDS`, so one histogram type serves both).
pub(crate) const LLM_BOUNDS: [f64; 11] = [0.1, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 15.0, 30.0, 60.0, 120.0];

/// The kinds that are a tool call, timed.
pub(crate) fn is_tool(kind: &str) -> bool {
    matches!(kind, "sql" | "tool")
}

/// The run outcome an entry of `kind` is, if any.
pub(crate) fn outcome(kind: &str) -> Option<&str> {
    kind.strip_prefix("run.").filter(|k| {
        matches!(*k, "created" | "held" | "merged" | "rejected" | "conflict" | "discarded" | "expired" | "undone")
    })
}

#[derive(Default)]
pub struct Metrics {
    inner: Mutex<State>,
}

#[derive(Default, Clone)]
pub(crate) struct State {
    pub entries: BTreeMap<(String, String), u64>,
    pub runs: BTreeMap<String, u64>,
    /// Per tool name: bucket counts (one per bound, then +Inf), sum in seconds, count.
    pub tools: BTreeMap<String, Histogram>,
    /// Model calls through `/llm/v1`, by (model, result).
    pub llm_calls: BTreeMap<(String, String), u64>,
    /// Their tokens, by (model, direction: input or output).
    pub llm_tokens: BTreeMap<(String, String), u64>,
    /// Their cost in micro-dollars, by model.
    pub llm_cost_micros: BTreeMap<String, u64>,
    /// How long until the provider's first byte.
    pub llm_first_byte: Histogram,
}

#[derive(Default, Clone)]
pub(crate) struct Histogram {
    pub buckets: [u64; BOUNDS.len() + 1],
    pub sum: f64,
    pub count: u64,
}

impl Metrics {
    pub(crate) fn count(&self, e: &Entry) {
        let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        *s.entries.entry((e.kind.clone(), e.status.clone())).or_default() += 1;
        if let Some(o) = outcome(&e.kind) {
            *s.runs.entry(o.to_string()).or_default() += 1;
        }
        if e.kind == "llm" {
            let d = &e.detail;
            let model = d.get("model").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
            let result = d.get("result").and_then(|v| v.as_str()).unwrap_or(&e.status).to_string();
            *s.llm_calls.entry((model.clone(), result)).or_default() += 1;
            for dir in ["input", "output"] {
                if let Some(n) = d.get(format!("{dir}_tokens")).and_then(|v| v.as_u64()) {
                    *s.llm_tokens.entry((model.clone(), dir.to_string())).or_default() += n;
                }
            }
            if let Some(c) = d.get("cost_micros").and_then(|v| v.as_u64()) {
                *s.llm_cost_micros.entry(model).or_default() += c;
            }
            if let Some(ms) = d.get("first_byte_ms").and_then(|v| v.as_u64()) {
                let secs = ms as f64 / 1000.0;
                let h = &mut s.llm_first_byte;
                let i = LLM_BOUNDS.iter().position(|b| secs <= *b).unwrap_or(LLM_BOUNDS.len());
                h.buckets[i] += 1;
                h.sum += secs;
                h.count += 1;
            }
        }
        if is_tool(&e.kind)
            && let Some(ms) = e.duration_ms
        {
            let name = e.detail.get("tool").and_then(|v| v.as_str()).unwrap_or(&e.kind).to_string();
            let h = s.tools.entry(name).or_default();
            let secs = ms as f64 / 1000.0;
            let i = BOUNDS.iter().position(|b| secs <= *b).unwrap_or(BOUNDS.len());
            h.buckets[i] += 1;
            h.sum += secs;
            h.count += 1;
        }
    }

    pub(crate) fn snapshot(&self) -> State {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(crate) fn prometheus(&self, dropped: u64) -> String {
        let s = self.snapshot();
        let mut out = String::new();
        out.push_str("# HELP forkbase_ledger_entries_total Steps of agent runs kept in the ledger.\n");
        out.push_str("# TYPE forkbase_ledger_entries_total counter\n");
        for ((kind, status), n) in &s.entries {
            out.push_str(&format!("forkbase_ledger_entries_total{{kind=\"{}\",status=\"{}\"}} {n}\n", esc(kind), esc(status)));
        }
        out.push_str("# HELP forkbase_ledger_dropped_total Ledger entries that couldn't be kept.\n");
        out.push_str("# TYPE forkbase_ledger_dropped_total counter\n");
        out.push_str(&format!("forkbase_ledger_dropped_total {dropped}\n"));
        out.push_str("# HELP forkbase_runs_total Agent runs by what happened to them.\n");
        out.push_str("# TYPE forkbase_runs_total counter\n");
        for (o, n) in &s.runs {
            out.push_str(&format!("forkbase_runs_total{{outcome=\"{}\"}} {n}\n", esc(o)));
        }
        out.push_str("# HELP forkbase_agent_tool_duration_seconds How long agents' SQL statements and tool calls took.\n");
        out.push_str("# TYPE forkbase_agent_tool_duration_seconds histogram\n");
        for (tool, h) in &s.tools {
            let t = esc(tool);
            let mut acc = 0;
            for (i, b) in BOUNDS.iter().enumerate() {
                acc += h.buckets[i];
                out.push_str(&format!("forkbase_agent_tool_duration_seconds_bucket{{tool=\"{t}\",le=\"{b}\"}} {acc}\n"));
            }
            acc += h.buckets[BOUNDS.len()];
            out.push_str(&format!("forkbase_agent_tool_duration_seconds_bucket{{tool=\"{t}\",le=\"+Inf\"}} {acc}\n"));
            out.push_str(&format!("forkbase_agent_tool_duration_seconds_sum{{tool=\"{t}\"}} {}\n", h.sum));
            out.push_str(&format!("forkbase_agent_tool_duration_seconds_count{{tool=\"{t}\"}} {}\n", h.count));
        }
        out.push_str("# HELP forkbase_llm_requests_total Model calls through /llm/v1, by model and result.\n");
        out.push_str("# TYPE forkbase_llm_requests_total counter\n");
        for ((m, r), n) in &s.llm_calls {
            out.push_str(&format!("forkbase_llm_requests_total{{model=\"{}\",status=\"{}\"}} {n}\n", esc(m), esc(r)));
        }
        out.push_str("# HELP forkbase_llm_tokens_total Tokens of model calls, by model and direction.\n");
        out.push_str("# TYPE forkbase_llm_tokens_total counter\n");
        for ((m, d), n) in &s.llm_tokens {
            out.push_str(&format!("forkbase_llm_tokens_total{{model=\"{}\",direction=\"{}\"}} {n}\n", esc(m), esc(d)));
        }
        out.push_str("# HELP forkbase_llm_cost_usd_total What model calls cost, by model, from the price table.\n");
        out.push_str("# TYPE forkbase_llm_cost_usd_total counter\n");
        for (m, c) in &s.llm_cost_micros {
            out.push_str(&format!("forkbase_llm_cost_usd_total{{model=\"{}\"}} {}\n", esc(m), *c as f64 / 1e6));
        }
        out.push_str("# HELP forkbase_llm_first_byte_seconds How long until a model provider's first byte.\n");
        out.push_str("# TYPE forkbase_llm_first_byte_seconds histogram\n");
        let h = &s.llm_first_byte;
        let mut acc = 0;
        for (i, b) in LLM_BOUNDS.iter().enumerate() {
            acc += h.buckets[i];
            out.push_str(&format!("forkbase_llm_first_byte_seconds_bucket{{le=\"{b}\"}} {acc}\n"));
        }
        acc += h.buckets[LLM_BOUNDS.len()];
        out.push_str(&format!("forkbase_llm_first_byte_seconds_bucket{{le=\"+Inf\"}} {acc}\n"));
        out.push_str(&format!("forkbase_llm_first_byte_seconds_sum {}\n", h.sum));
        out.push_str(&format!("forkbase_llm_first_byte_seconds_count {}\n", h.count));
        out
    }
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}
