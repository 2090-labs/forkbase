//! Log drains: the server's logs sent on as they happen, to an HTTP endpoint (JSON), Datadog (its logs intake API),
//! Grafana Loki (its push API), or a syslog server over TCP or TLS (RFC 5424, octet-counted frames).
//!
//! Each drain has a queue of its own (`QUEUE` events; past that, new events are dropped and counted) and a task that
//! sends them in batches: up to the drain's `batch_size`, or what arrived within a second. A batch that fails is
//! tried again after 1, 2, 4 and 8 seconds (a 4xx other than 408 and 429 is not tried again), then counted as failed
//! with the error kept for the dashboard. Sending never slows the request or step that logged.
//!
//! What a drain is sent is chosen by source: `api` (every request answered), `auth` (requests to `/auth/v1`),
//! `functions` (functions and jobs: requests, and each attempt's end), `database` (statements the database refused),
//! `agents` (each step of each agent run, as the ledger keeps it).

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

/// What a drain may be sent.
pub const SOURCES: &[&str] = &["api", "auth", "functions", "database", "agents"];
/// Events waiting for one drain at most.
const QUEUE: usize = 5_000;
/// The most events in one batch.
pub const MAX_BATCH: usize = 1_000;
/// Waits before each try again of a failed batch.
const BACKOFF: [u64; 4] = [1, 2, 4, 8];

/// One log line.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LogEvent {
    /// Unix ms.
    pub at: i64,
    /// One of `SOURCES` (`test` for a drain's test event).
    pub source: String,
    /// `info`, `warn` or `error`.
    pub level: String,
    pub message: String,
    pub fields: Value,
}

impl LogEvent {
    pub fn new(source: &str, level: &str, message: impl Into<String>, fields: Value) -> LogEvent {
        LogEvent { at: crate::now_ms(), source: source.into(), level: level.into(), message: message.into(), fields }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Http,
    Datadog,
    Loki,
    Syslog,
}

impl Kind {
    pub fn parse(s: &str) -> Result<Kind, String> {
        Ok(match s {
            "http" | "webhook" => Kind::Http,
            "datadog" => Kind::Datadog,
            "loki" => Kind::Loki,
            "syslog" => Kind::Syslog,
            o => return Err(format!("kind {o:?}: http, datadog, loki or syslog")),
        })
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Http => "http",
            Kind::Datadog => "datadog",
            Kind::Loki => "loki",
            Kind::Syslog => "syslog",
        }
    }
}

/// A drain as its task needs it: the secrets in it are open (they are sealed where they are kept).
#[derive(Clone, PartialEq)]
pub struct Spec {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// http: the endpoint; datadog: the intake URL; loki: the server (`/loki/api/v1/push` is added); syslog: host:port.
    pub url: String,
    /// syslog: over TLS.
    pub tls: bool,
    /// http, datadog, loki: the body gzipped.
    pub gzip: bool,
    pub batch_size: usize,
    /// Sent with each batch (http, datadog, loki); Datadog's API key goes here as `DD-API-KEY`.
    pub headers: Vec<(String, String)>,
    pub sources: Vec<String>,
    pub paused: bool,
}

impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spec").field("id", &self.id).field("kind", &self.kind).field("url", &self.url).finish_non_exhaustive()
    }
}

impl Spec {
    /// Whether it is complete and its address is one it can send to.
    pub fn check(&self) -> Result<(), String> {
        match self.kind {
            Kind::Syslog => {
                let (host, port) = self.url.rsplit_once(':').ok_or("syslog: the address is host:port")?;
                if host.is_empty() || port.parse::<u16>().map_or(true, |p| p == 0) {
                    return Err("syslog: the address is host:port".into());
                }
            }
            _ => {
                let u = url::Url::parse(&self.url).map_err(|e| format!("url: {e}"))?;
                if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
                    return Err("url: an http:// or https:// address".into());
                }
            }
        }
        if self.batch_size == 0 || self.batch_size > MAX_BATCH {
            return Err(format!("batch_size: 1 to {MAX_BATCH}"));
        }
        for s in &self.sources {
            if !SOURCES.contains(&s.as_str()) {
                return Err(format!("sources: {s:?} is not one of {}", SOURCES.join(", ")));
            }
        }
        for (k, v) in &self.headers {
            if reqwest::header::HeaderName::from_bytes(k.as_bytes()).is_err() || reqwest::header::HeaderValue::from_str(v).is_err() {
                return Err(format!("headers: {k:?} is not a header that can be sent"));
            }
        }
        Ok(())
    }

    fn wants(&self, source: &str) -> bool {
        !self.paused && self.sources.iter().any(|s| s == source)
    }
}

/// How a drain's sending has gone since this server started.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    /// Events delivered.
    pub sent: u64,
    /// Events given up on after every try.
    pub failed: u64,
    /// Events not queued: its queue was full.
    pub dropped: u64,
    pub last_sent_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_error_at: Option<i64>,
}

struct Worker {
    spec: Spec,
    tx: mpsc::Sender<LogEvent>,
    task: tokio::task::JoinHandle<()>,
}

/// Every drain's queue and task. Cheap to clone.
#[derive(Clone)]
pub struct Drains {
    inner: Arc<Inner>,
}

struct Inner {
    workers: Mutex<HashMap<String, Worker>>,
    status: Arc<Mutex<HashMap<String, Status>>>,
    http: reqwest::Client,
    host: String,
    service: String,
}

impl Default for Drains {
    fn default() -> Self {
        Drains::new("forkbase")
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()))
        .unwrap_or_else(|| "forkbase".into())
}

impl Drains {
    pub fn new(service: &str) -> Drains {
        Drains {
            inner: Arc::new(Inner {
                workers: Mutex::new(HashMap::new()),
                status: Arc::new(Mutex::new(HashMap::new())),
                http: reqwest::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .connect_timeout(Duration::from_secs(5))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .expect("an HTTP client"),
                host: hostname(),
                service: service.to_string(),
            }),
        }
    }

    /// Runs exactly these drains: a new or changed one gets a fresh task (its status kept), one gone is stopped
    /// (what its queue held is dropped).
    pub fn set(&self, specs: Vec<Spec>) {
        let mut workers = self.inner.workers.lock().unwrap();
        let keep: Vec<String> = specs.iter().map(|s| s.id.clone()).collect();
        workers.retain(|id, w| {
            let stay = keep.contains(id);
            if !stay {
                w.task.abort();
            }
            stay
        });
        self.inner.status.lock().unwrap().retain(|id, _| keep.contains(id));
        for spec in specs {
            if workers.get(&spec.id).is_some_and(|w| w.spec == spec) {
                continue;
            }
            if let Some(old) = workers.remove(&spec.id) {
                old.task.abort();
            }
            let (tx, rx) = mpsc::channel(QUEUE);
            let me = self.clone();
            let s = spec.clone();
            let task = tokio::spawn(async move { me.run(s, rx).await });
            self.inner.status.lock().unwrap().entry(spec.id.clone()).or_default();
            workers.insert(spec.id.clone(), Worker { spec, tx, task });
        }
    }

    /// Stops every drain.
    pub fn stop(&self) {
        for (_, w) in self.inner.workers.lock().unwrap().drain() {
            w.task.abort();
        }
    }

    /// Whether any drain takes `source` now: skip building an event nobody wants.
    pub fn wants(&self, source: &str) -> bool {
        self.inner.workers.lock().unwrap().values().any(|w| w.spec.wants(source))
    }

    /// Queues `e` for each drain that takes its source. Never waits.
    pub fn log(&self, e: LogEvent) {
        let workers = self.inner.workers.lock().unwrap();
        for w in workers.values().filter(|w| w.spec.wants(&e.source)) {
            if w.tx.try_send(e.clone()).is_err() {
                let mut st = self.inner.status.lock().unwrap();
                let s = st.entry(w.spec.id.clone()).or_default();
                s.dropped += 1;
                if s.dropped.is_power_of_two() {
                    tracing::warn!(drain = %w.spec.name, dropped = s.dropped, "a log drain's queue is full: events are dropped");
                }
            }
        }
    }

    pub fn status(&self, id: &str) -> Status {
        self.inner.status.lock().unwrap().get(id).cloned().unwrap_or_default()
    }

    /// Events waiting in a drain's queue.
    pub fn queued(&self, id: &str) -> usize {
        self.inner.workers.lock().unwrap().get(id).map(|w| QUEUE - w.tx.capacity()).unwrap_or(0)
    }

    /// Sends one test event to `spec` now, once: Ok with how long it took, or why it failed.
    pub async fn test(&self, spec: &Spec) -> Result<u64, String> {
        spec.check()?;
        let e = LogEvent::new("test", "info", format!("a test event from Forkbase for the drain {:?}", spec.name), json!({ "drain": spec.name }));
        let started = std::time::Instant::now();
        self.send(spec, &[e]).await.map_err(|(e, _)| e)?;
        Ok(started.elapsed().as_millis() as u64)
    }

    async fn run(self, spec: Spec, mut rx: mpsc::Receiver<LogEvent>) {
        loop {
            let Some(first) = rx.recv().await else { return };
            let mut batch = vec![first];
            let until = tokio::time::Instant::now() + Duration::from_secs(1);
            while batch.len() < spec.batch_size {
                match tokio::time::timeout_at(until, rx.recv()).await {
                    Ok(Some(e)) => batch.push(e),
                    _ => break,
                }
            }
            self.deliver(&spec, &batch).await;
        }
    }

    /// Sends a batch, trying again after each wait in `BACKOFF`; the outcome goes in the drain's status.
    async fn deliver(&self, spec: &Spec, batch: &[LogEvent]) {
        let mut tries = 0;
        loop {
            match self.send(spec, batch).await {
                Ok(()) => {
                    let mut st = self.inner.status.lock().unwrap();
                    let s = st.entry(spec.id.clone()).or_default();
                    s.sent += batch.len() as u64;
                    s.last_sent_at = Some(crate::now_ms());
                    return;
                }
                Err((e, again)) => {
                    if again && tries < BACKOFF.len() {
                        tokio::time::sleep(Duration::from_secs(BACKOFF[tries])).await;
                        tries += 1;
                        continue;
                    }
                    tracing::warn!(drain = %spec.name, events = batch.len(), "a log drain failed: {e}");
                    let mut st = self.inner.status.lock().unwrap();
                    let s = st.entry(spec.id.clone()).or_default();
                    s.failed += batch.len() as u64;
                    s.last_error = Some(e);
                    s.last_error_at = Some(crate::now_ms());
                    return;
                }
            }
        }
    }

    /// One try: Err(why, whether to try again).
    async fn send(&self, spec: &Spec, batch: &[LogEvent]) -> Result<(), (String, bool)> {
        if spec.kind == Kind::Syslog {
            return syslog(spec, &self.inner.host, &self.inner.service, batch).await.map_err(|e| (e, true));
        }
        let (url, body) = match spec.kind {
            Kind::Datadog => (spec.url.clone(), datadog_body(batch, &self.inner.host, &self.inner.service)),
            Kind::Loki => (format!("{}/loki/api/v1/push", spec.url.trim_end_matches('/')), loki_body(batch, &self.inner.service)),
            _ => (spec.url.clone(), serde_json::to_vec(batch).unwrap_or_default()),
        };
        let mut r = self.inner.http.post(url).header(reqwest::header::CONTENT_TYPE, "application/json");
        for (k, v) in &spec.headers {
            r = r.header(k.as_str(), v.as_str());
        }
        let body = if spec.gzip {
            r = r.header(reqwest::header::CONTENT_ENCODING, "gzip");
            gzip(&body).map_err(|e| (format!("gzip: {e}"), false))?
        } else {
            body
        };
        let res = r.body(body).send().await.map_err(|e| (format!("sending: {e}"), true))?;
        let status = res.status();
        if status.is_success() {
            return Ok(());
        }
        let text = res.text().await.unwrap_or_default();
        let text: String = text.chars().take(300).collect();
        let again = status.is_server_error() || status.as_u16() == 429 || status.as_u16() == 408;
        Err((format!("{} answered {status}: {}", spec.kind.as_str(), text.trim()), again))
    }
}

pub fn gzip(b: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut g = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    g.write_all(b)?;
    g.finish()
}

/// Datadog's logs intake body: one object per event.
fn datadog_body(batch: &[LogEvent], host: &str, service: &str) -> Vec<u8> {
    let v: Vec<Value> = batch
        .iter()
        .map(|e| {
            json!({
                "ddsource": "forkbase",
                "service": service,
                "hostname": host,
                "ddtags": format!("source:{},level:{}", e.source, e.level),
                "status": e.level,
                "message": e.message,
                "timestamp": e.at,
                "forkbase": { "source": e.source, "fields": e.fields },
            })
        })
        .collect();
    serde_json::to_vec(&v).unwrap_or_default()
}

/// Loki's push body: a stream per source and level, each value `[ns, line]` with the line as JSON.
fn loki_body(batch: &[LogEvent], service: &str) -> Vec<u8> {
    let mut streams: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    for e in batch {
        let line = json!({ "message": e.message, "fields": e.fields }).to_string();
        streams.entry((e.source.clone(), e.level.clone())).or_default().push(json!([format!("{}000000", e.at), line]));
    }
    let streams: Vec<Value> = streams
        .into_iter()
        .map(|((source, level), values)| json!({ "stream": { "service": service, "source": source, "level": level }, "values": values }))
        .collect();
    serde_json::to_vec(&json!({ "streams": streams })).unwrap_or_default()
}

/// `2026-12-05T09:20:00.123Z`.
pub fn rfc3339(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, rem % 3600 / 60, rem % 60, ms.rem_euclid(1000))
}

/// One RFC 5424 message, octet-counted (RFC 6587): facility local0, the severity from the level, the source as
/// MSGID, and the event as JSON.
pub fn syslog_frame(e: &LogEvent, host: &str, app: &str) -> String {
    let sev = match e.level.as_str() {
        "error" => 3,
        "warn" => 4,
        "debug" => 7,
        _ => 6,
    };
    let clean = |s: &str| -> String {
        let t: String = s.chars().filter(|c| c.is_ascii_graphic()).take(48).collect();
        if t.is_empty() { "-".into() } else { t }
    };
    let msg = json!({ "message": e.message, "level": e.level, "source": e.source, "fields": e.fields }).to_string();
    let line = format!("<{}>1 {} {} {} - {} - {msg}", 16 * 8 + sev, rfc3339(e.at), clean(host), clean(app), clean(&e.source));
    format!("{} {line}", line.len())
}

async fn syslog(spec: &Spec, host: &str, app: &str, batch: &[LogEvent]) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut out = String::new();
    for e in batch {
        out.push_str(&syslog_frame(e, host, app));
    }
    let tcp = tokio::time::timeout(Duration::from_secs(10), tokio::net::TcpStream::connect(&spec.url))
        .await
        .map_err(|_| format!("connecting to {}: timed out", spec.url))?
        .map_err(|e| format!("connecting to {}: {e}", spec.url))?;
    let write = async {
        if spec.tls {
            let server = spec.url.rsplit_once(':').map(|(h, _)| h).unwrap_or(&spec.url).trim_matches(['[', ']']).to_string();
            let mut s = tls()?
                .connect(tokio_rustls::rustls::pki_types::ServerName::try_from(server).map_err(|e| format!("the server's name: {e}"))?, tcp)
                .await
                .map_err(|e| format!("TLS with {}: {e}", spec.url))?;
            s.write_all(out.as_bytes()).await.map_err(|e| e.to_string())?;
            s.flush().await.map_err(|e| e.to_string())?;
            let _ = s.shutdown().await;
        } else {
            let mut s = tcp;
            s.write_all(out.as_bytes()).await.map_err(|e| e.to_string())?;
            s.flush().await.map_err(|e| e.to_string())?;
            let _ = s.shutdown().await;
        }
        Ok::<(), String>(())
    };
    tokio::time::timeout(Duration::from_secs(20), write).await.map_err(|_| format!("writing to {}: timed out", spec.url))?
}

fn tls() -> Result<tokio_rustls::TlsConnector, String> {
    use tokio_rustls::rustls;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(tokio_rustls::TlsConnector::from(Arc::new(cfg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(source: &str, level: &str) -> LogEvent {
        LogEvent { at: 1_764_667_200_123, source: source.into(), level: level.into(), message: "GET /rest/v1/x 200".into(), fields: json!({"status": 200}) }
    }

    fn spec(kind: Kind, url: &str) -> Spec {
        Spec { id: "d1".into(), name: "d".into(), kind, url: url.into(), tls: false, gzip: false, batch_size: 100, headers: vec![], sources: vec!["api".into()], paused: false }
    }

    #[test]
    fn formats() {
        assert_eq!(rfc3339(1_764_667_200_123), "2025-12-02T09:20:00.123Z");
        let f = syslog_frame(&ev("api", "error"), "host one", "forkbase");
        let (n, rest) = f.split_once(' ').unwrap();
        assert_eq!(n.parse::<usize>().unwrap(), rest.len());
        assert!(rest.starts_with("<131>1 2025-12-02T09:20:00.123Z hostone forkbase - api - {"), "{rest}");
        let l: Value = serde_json::from_slice(&loki_body(&[ev("api", "info"), ev("auth", "info"), ev("api", "info")], "fb")).unwrap();
        assert_eq!(l["streams"].as_array().unwrap().len(), 2);
        assert_eq!(l["streams"][0]["values"].as_array().unwrap().len(), 2);
        assert_eq!(l["streams"][0]["values"][0][0], "1764667200123000000");
        let d: Value = serde_json::from_slice(&datadog_body(&[ev("api", "warn")], "h", "fb")).unwrap();
        assert_eq!((d[0]["status"].as_str(), d[0]["ddtags"].as_str()), (Some("warn"), Some("source:api,level:warn")));
        let z = gzip(b"hello hello hello").unwrap();
        assert_eq!(&z[..2], &[0x1f, 0x8b]);
    }

    #[test]
    fn specs_are_checked() {
        assert!(spec(Kind::Http, "https://logs.example.com/in").check().is_ok());
        assert!(spec(Kind::Http, "ftp://x").check().is_err());
        assert!(spec(Kind::Syslog, "logs.example.com:6514").check().is_ok());
        assert!(spec(Kind::Syslog, "logs.example.com").check().is_err());
        let mut s = spec(Kind::Loki, "http://loki:3100");
        s.sources = vec!["nope".into()];
        assert!(s.check().is_err());
        s.sources = vec![];
        s.batch_size = 0;
        assert!(s.check().is_err());
        assert!(!format!("{:?}", Spec { headers: vec![("x".into(), "secret".into())], ..spec(Kind::Http, "http://x") }).contains("secret"));
    }

    #[tokio::test]
    async fn events_go_only_where_wanted() {
        let d = Drains::new("fb");
        assert!(!d.wants("api"));
        let mut paused = spec(Kind::Http, "http://127.0.0.1:9");
        paused.id = "d2".into();
        paused.paused = true;
        d.set(vec![spec(Kind::Http, "http://127.0.0.1:9"), paused]);
        assert!(d.wants("api") && !d.wants("auth"));
        d.set(vec![]);
        assert!(!d.wants("api"));
    }
}
