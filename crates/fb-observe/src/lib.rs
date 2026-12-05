//! Observability: the **run ledger** and its export.
//!
//! - **The ledger** (`observe.ledger`) keeps every step of every agent run, in order: its creation, each SQL statement
//!   and tool call it ran in its world, its proposal, the policy's decision, a hold and who approved or rejected it,
//!   the merge, a conflict, an undo, its expiry, and the attempts and steps of the job it ran in. Services record
//!   steps with [`Observe::record`]; a writer task keeps them in batches, off the request's path, so an agent never
//!   waits on the ledger. Read it with [`Observe::ledger`] (`GET /agents/v1/runs/{id}/ledger`).
//! - **OpenTelemetry:** with `observe.otlp_endpoint` set, each entry is also sent as a span over OTLP/HTTP (JSON).
//!   A run is one trace: its id is made from the run's id, so steps recorded by different requests, servers and jobs
//!   join up. The run's own span (`invoke_agent <agent>`) is sent when it ends; each SQL statement or tool call is an
//!   `execute_tool` span, as the GenAI semantic conventions name them.
//! - **Metrics:** counters of entries by kind and status, runs by outcome, and how long agents' SQL and tool calls
//!   take, for `/metrics` (Prometheus text) and, with an endpoint, OTLP every `observe.metrics_every_s`.
//!
//! - **Log drains** ([`drains`]): requests, auth, functions and jobs, database errors and agents' steps, sent on to
//!   HTTP endpoints, Datadog, Loki or syslog as they happen ([`Observe::log`]).
//!
//! An entry that can't be kept (the database is down, the queue is full) is counted
//! (`forkbase_ledger_dropped_total`) and logged; it never fails the step it describes.

pub mod drains;
mod metrics;
mod otlp;

use fb_core::ObserveConfig;
use fb_db::Db;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

pub use metrics::Metrics;

/// How many entries wait for the writer at most; past that, new ones are dropped (and counted).
const QUEUE: usize = 10_000;
/// The writer keeps entries at least this often, or once this many wait.
const EVERY: Duration = Duration::from_millis(250);
const BATCH: usize = 200;

/// One step of a run, as kept.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub run_id: String,
    pub seq: i64,
    /// When the step ended, Unix ms.
    pub at: i64,
    pub kind: String,
    /// `ok` or `error`.
    pub status: String,
    pub duration_ms: Option<i64>,
    /// Who: `service`, `agent:<name>`, `run`, `link:<who>`, `policy`, `job:<function>`.
    pub actor: Option<String>,
    pub summary: String,
    pub detail: Value,
}

/// What a run's own span needs when the run ends.
#[derive(Debug, Clone)]
pub struct RunEnd {
    pub run_id: String,
    pub agent_id: String,
    pub agent: String,
    pub intent: String,
    pub started_at: i64,
    pub ended_at: i64,
    /// merged, rejected, discarded, expired.
    pub outcome: String,
}

enum Msg {
    Entry(Entry),
    End(RunEnd),
    Flush(oneshot::Sender<()>),
}

/// The ledger and its export. Cheap to clone.
#[derive(Clone)]
pub struct Observe {
    inner: Arc<Inner>,
}

struct Inner {
    db: Db,
    cfg: ObserveConfig,
    tx: mpsc::Sender<Msg>,
    rx: tokio::sync::Mutex<Option<mpsc::Receiver<Msg>>>,
    seq: AtomicI64,
    dropped: AtomicU64,
    metrics: Metrics,
    otlp: Option<otlp::Otlp>,
    drains: drains::Drains,
}

tokio::task_local! {
    static VIA: String;
}

/// Runs `f` with every entry it records marked as coming through `via` (`mcp`, `mcp:<client>`, `job:<id>`).
pub async fn via<F: std::future::Future>(via: impl Into<String>, f: F) -> F::Output {
    VIA.scope(via.into(), f).await
}

fn current_via() -> Option<String> {
    VIA.try_with(Clone::clone).ok()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Observe {
    pub fn new(db: Db, cfg: ObserveConfig) -> Result<Observe, String> {
        let (tx, rx) = mpsc::channel(QUEUE);
        let otlp = match &cfg.otlp_endpoint {
            Some(endpoint) => Some(otlp::Otlp::new(endpoint, &cfg.otlp_headers, &cfg.service_name)?),
            None => None,
        };
        Ok(Observe {
            inner: Arc::new(Inner {
                db,
                cfg: cfg.clone(),
                tx,
                rx: tokio::sync::Mutex::new(Some(rx)),
                seq: AtomicI64::new(0),
                dropped: AtomicU64::new(0),
                metrics: Metrics::default(),
                drains: drains::Drains::new(&cfg.service_name),
                otlp,
            }),
        })
    }

    /// The background work: the writer, the daily clean-up, and the metrics export.
    pub async fn start(&self) -> Vec<tokio::task::JoinHandle<()>> {
        let mut tasks = vec![];
        if let Some(rx) = self.inner.rx.lock().await.take() {
            let me = self.clone();
            tasks.push(tokio::spawn(async move { me.write(rx).await }));
        }
        let me = self.clone();
        tasks.push(tokio::spawn(async move { me.prune_daily().await }));
        if self.inner.otlp.is_some() {
            let me = self.clone();
            tasks.push(tokio::spawn(async move { me.export_metrics().await }));
        }
        tasks
    }

    /// Whether spans are sent (an OTLP endpoint is set).
    pub fn exporting(&self) -> bool {
        self.inner.otlp.is_some()
    }

    pub fn metrics(&self) -> &Metrics {
        &self.inner.metrics
    }

    /// The log drains.
    pub fn drains(&self) -> &drains::Drains {
        &self.inner.drains
    }

    /// Sends a log line to the drains that take `source` (see `drains::SOURCES`). Never waits.
    pub fn log(&self, source: &str, level: &str, message: impl Into<String>, fields: Value) {
        if self.inner.drains.wants(source) {
            self.inner.drains.log(drains::LogEvent::new(source, level, message, fields));
        }
    }

    /// Records a step of run `run`. Never waits and never fails: an entry that can't be queued is counted.
    pub fn record(&self, run: &str, kind: &str, ok: bool, took: Option<Duration>, actor: Option<&str>, summary: impl Into<String>, mut detail: Value) {
        if let Some(v) = current_via()
            && let Value::Object(m) = &mut detail
        {
            m.entry("via").or_insert(Value::String(v));
        }
        let at = now_ms();
        let e = Entry {
            id: fb_core::id("led_"),
            run_id: run.to_string(),
            seq: self.inner.seq.fetch_add(1, Ordering::Relaxed),
            at,
            kind: kind.to_string(),
            status: if ok { "ok" } else { "error" }.into(),
            duration_ms: took.map(|d| d.as_millis() as i64),
            actor: actor.map(str::to_string),
            summary: summary.into(),
            detail,
        };
        self.inner.metrics.count(&e);
        if self.inner.drains.wants("agents") {
            let level = if ok { "info" } else { "warn" };
            self.inner.drains.log(drains::LogEvent::new(
                "agents",
                level,
                format!("{} {}: {}", e.run_id, e.kind, e.summary),
                json!({ "run_id": e.run_id, "kind": e.kind, "status": e.status, "actor": e.actor, "duration_ms": e.duration_ms, "detail": e.detail }),
            ));
        }
        if self.inner.tx.try_send(Msg::Entry(e)).is_err() {
            let n = self.inner.dropped.fetch_add(1, Ordering::Relaxed);
            if n.is_power_of_two() {
                tracing::warn!(dropped = n + 1, "observe: the ledger's queue is full; entries are being dropped");
            }
        }
    }

    /// Marks a run's end, for its own span (`invoke_agent`): sent once, with the outcome.
    pub fn end_run(&self, end: RunEnd) {
        if self.inner.otlp.is_some() {
            let _ = self.inner.tx.try_send(Msg::End(end));
        }
    }

    /// `sql` as the ledger keeps it: its first `observe.sql_text_bytes` bytes (and its length).
    pub fn sql(&self, sql: &str) -> Value {
        let max = self.inner.cfg.sql_text_bytes;
        let mut cut = sql.len().min(max);
        while !sql.is_char_boundary(cut) {
            cut -= 1;
        }
        if max == 0 {
            json!({ "sql_bytes": sql.len() })
        } else if cut < sql.len() {
            json!({ "sql": &sql[..cut], "sql_bytes": sql.len(), "truncated": true })
        } else {
            json!({ "sql": sql })
        }
    }

    /// Waits until every entry recorded so far is kept (and sent, when exporting).
    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.inner.tx.send(Msg::Flush(tx)).await.is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(10), rx).await;
        }
    }

    /// A run's entries, oldest first: after the entry `after` (its id; None: from the start), at most `limit`.
    pub async fn ledger(&self, run: &str, after: Option<&str>, limit: i64) -> Result<Vec<Entry>, String> {
        self.flush().await;
        let c = self.inner.db.conn().await.map_err(|e| e.to_string())?;
        let cols = "id, run_id, seq, at, kind, status, duration_ms, actor, summary, detail";
        let from = match after {
            None => None,
            Some(a) => {
                let r = c
                    .query("select at, seq, id from observe.ledger where id = $1 and run_id = $2", &[&a, &run])
                    .await
                    .map_err(|e| fb_db::sql_words(&e))?;
                match r.first() {
                    Some(r) => Some((r.get::<_, i64>(0), r.get::<_, i64>(1), r.get::<_, String>(2))),
                    None => return Err(format!("no ledger entry {a} in this run")),
                }
            }
        };
        let rows = match &from {
            None => {
                c.query(
                    &format!("select {cols} from observe.ledger where run_id = $1 order by at, seq, id limit $2"),
                    &[&run, &limit],
                )
                .await
            }
            Some((at, seq, id)) => {
                c.query(
                    &format!(
                        "select {cols} from observe.ledger where run_id = $1 and (at > $2 or (at = $2 and \
                         (seq > $3 or (seq = $3 and id > $4)))) order by at, seq, id limit $5"
                    ),
                    &[&run, at, seq, id, &limit],
                )
                .await
            }
        }
        .map_err(|e| fb_db::sql_words(&e))?;
        Ok(rows
            .iter()
            .map(|r| Entry {
                id: r.get(0),
                run_id: r.get(1),
                seq: r.get(2),
                at: r.get(3),
                kind: r.get(4),
                status: r.get(5),
                duration_ms: r.get(6),
                actor: r.get(7),
                summary: r.get(8),
                detail: serde_json::from_str(r.get::<_, &str>(9)).unwrap_or(Value::Null),
            })
            .collect())
    }

    /// `/metrics` lines (Prometheus text).
    pub fn prometheus(&self) -> String {
        self.inner.metrics.prometheus(self.inner.dropped.load(Ordering::Relaxed))
    }

    async fn write(&self, mut rx: mpsc::Receiver<Msg>) {
        let mut buf: Vec<Entry> = vec![];
        let mut ends: Vec<RunEnd> = vec![];
        loop {
            let msg = match tokio::time::timeout(EVERY, rx.recv()).await {
                Ok(Some(m)) => Some(m),
                Ok(None) => {
                    self.keep(&mut buf, &mut ends).await;
                    return;
                }
                Err(_) => None,
            };
            match msg {
                Some(Msg::Entry(e)) => {
                    buf.push(e);
                    if buf.len() >= BATCH {
                        self.keep(&mut buf, &mut ends).await;
                    }
                }
                Some(Msg::End(e)) => ends.push(e),
                Some(Msg::Flush(done)) => {
                    self.keep(&mut buf, &mut ends).await;
                    let _ = done.send(());
                }
                None => self.keep(&mut buf, &mut ends).await,
            }
        }
    }

    /// Writes what waits, in one transaction, and sends it on; on a database error it is kept for the next try
    /// (the oldest past `QUEUE` are dropped).
    async fn keep(&self, buf: &mut Vec<Entry>, ends: &mut Vec<RunEnd>) {
        if buf.is_empty() && ends.is_empty() {
            return;
        }
        if !buf.is_empty() {
            match self.insert(buf).await {
                Ok(()) => {}
                Err(e) => {
                    tracing::warn!(entries = buf.len(), "observe: keeping ledger entries: {e}");
                    if buf.len() > QUEUE {
                        let over = buf.len() - QUEUE;
                        buf.drain(..over);
                        self.inner.dropped.fetch_add(over as u64, Ordering::Relaxed);
                    }
                    return;
                }
            }
        }
        if let Some(o) = &self.inner.otlp {
            o.send_spans(buf, ends).await;
        }
        buf.clear();
        ends.clear();
    }

    async fn insert(&self, buf: &[Entry]) -> Result<(), String> {
        let mut conn = self.inner.db.conn().await.map_err(|e| e.to_string())?;
        let tx = conn.transaction().await.map_err(|e| fb_db::sql_words(&e))?;
        for e in buf {
            tx.execute(
                "insert into observe.ledger (id, run_id, seq, at, kind, status, duration_ms, actor, summary, detail) \
                 values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) on conflict (id) do nothing",
                &[&e.id, &e.run_id, &e.seq, &e.at, &e.kind, &e.status, &e.duration_ms, &e.actor, &e.summary, &e.detail.to_string()],
            )
            .await
            .map_err(|e| fb_db::sql_words(&e))?;
        }
        tx.commit().await.map_err(|e| fb_db::sql_words(&e))
    }

    /// Deletes entries past `observe.retention_days`, now and then once a day.
    async fn prune_daily(&self) {
        let days = self.inner.cfg.retention_days;
        if days == 0 {
            return;
        }
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let cutoff = now_ms() - (days as i64) * 86_400_000;
            match self.inner.db.conn().await {
                Ok(c) => match c.execute("delete from observe.ledger where at < $1", &[&cutoff]).await {
                    Ok(n) if n > 0 => tracing::info!(deleted = n, "observe: ledger entries past retention_days deleted"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!("observe: deleting old ledger entries: {}", fb_db::sql_words(&e)),
                },
                Err(e) => tracing::warn!("observe: deleting old ledger entries: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(86_400 - 60)).await;
        }
    }

    async fn export_metrics(&self) {
        let every = Duration::from_secs(self.inner.cfg.metrics_every_s.max(1));
        let Some(o) = &self.inner.otlp else { return };
        let start = now_ms();
        loop {
            tokio::time::sleep(every).await;
            o.send_metrics(&self.inner.metrics, self.inner.dropped.load(Ordering::Relaxed), start).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_of_a_run_are_stable() {
        assert_eq!(otlp::trace_id("run_1"), otlp::trace_id("run_1"));
        assert_ne!(otlp::trace_id("run_1"), otlp::trace_id("run_2"));
        assert_eq!(otlp::trace_id("run_1").len(), 32);
        assert_eq!(otlp::root_span_id("run_1").len(), 16);
    }
}
