//! The dashboard's reports: `GET /platform/v1/reports/{kind}?range=1h|24h|7d`, one page each.
//!
//! - `api`: requests, refusals (4xx), errors (5xx) and p50/p95/p99 latency over time, by route group (`rest`, `auth`,
//!   `storage`, ...) and by status;
//! - `auth`: sign-ups, sign-ins and failed sign-ins over time and by provider (from `auth.events`);
//! - `storage`: bytes and files stored, by bucket; uploads, downloads and egress over time;
//! - `realtime`: sockets opened, messages sent and received, and the most sockets open at once, over time; what is
//!   open now;
//! - `database`: its size, the largest tables (the served schemas' first), connections, the cache hit ratio, and the slowest statements when
//!   `pg_stat_statements` is installed (else left out, with a note);
//! - `jobs`: job attempts by outcome over time and by function with their durations; agent runs by outcome, by agent,
//!   with how long they took.
//!
//! Request counts (and so `api`, storage's transfers and realtime's messages) are kept in memory a minute at a time
//! for a week, by this server since it started (`studio::Requests`). Everything else is read from the database. A part
//! the database can't give (a catalog the Chronos engine doesn't have) is null, and `notes` says why.

use crate::App;
use crate::studio::{Group, Minute, service};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Json;
use fb_auth::{Fail, Res};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const KINDS: [&str; 6] = ["api", "auth", "storage", "realtime", "database", "jobs"];
/// The most rows a report reads from one table.
const ROWS: i64 = 200_000;

/// A report's time range: its buckets, oldest first.
pub(crate) struct Range {
    pub name: &'static str,
    /// The minute now (since 1970), the last bucket's.
    pub now: u64,
    /// Minutes since 1970 of the first bucket, minutes a bucket, buckets.
    pub start: u64,
    pub step: u64,
    pub n: u64,
}

impl Range {
    pub(crate) fn parse(s: Option<&str>, now_min: u64) -> Res<Range> {
        let (name, step, n) = match s.unwrap_or("24h") {
            "1h" => ("1h", 1, 60),
            "24h" => ("24h", 15, 96),
            "7d" => ("7d", 60, 168),
            _ => return Err(Fail::bad("range: 1h, 24h or 7d")),
        };
        let start = (now_min / step + 1) * step - step * n;
        Ok(Range { name, now: now_min, start, step, n })
    }
    pub(crate) fn from_ms(&self) -> i64 {
        (self.start * 60_000) as i64
    }
    pub(crate) fn step_ms(&self) -> i64 {
        (self.step * 60_000) as i64
    }
    /// The bucket a time (Unix ms) falls in.
    pub(crate) fn slot(&self, at_ms: i64) -> Option<usize> {
        if at_ms < self.from_ms() {
            return None;
        }
        let i = ((at_ms - self.from_ms()) / self.step_ms()) as usize;
        (i < self.n as usize).then_some(i)
    }
    fn ats(&self) -> Vec<i64> {
        (0..self.n).map(|i| self.from_ms() + i as i64 * self.step_ms()).collect()
    }
}

/// `GET /reports/{kind}?range=`.
pub async fn report(State(app): State<App>, h: HeaderMap, Path(kind): Path<String>, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let now = crate::studio::now_ms();
    let r = Range::parse(q.get("range").map(String::as_str), now / 60_000)?;
    let mut notes: Vec<String> = vec![];
    let body = match kind.as_str() {
        "api" => api(&app, &r),
        "auth" => auth(&app, &r, &mut notes).await?,
        "storage" => storage(&app, &r, &mut notes).await,
        "realtime" => {
            app.requests.sample_realtime(now, app.realtime.counts());
            realtime(&app, &r).await
        }
        "database" => database(&app, &mut notes).await,
        "jobs" | "agents" => jobs(&app, &r, &mut notes).await?,
        _ => return Err(Fail::not_found(format!("there is no report {kind}: {}", KINDS.join(", ")))),
    };
    let mut v = json!({ "kind": kind, "range": r.name, "step_ms": r.step_ms(), "from": r.from_ms(), "notes": notes });
    if let (Value::Object(o), Value::Object(b)) = (&mut v, body) {
        o.extend(b);
    }
    Ok(Json(v))
}

fn latency(g: &Group) -> Value {
    json!({ "p50": g.quantile(0.5), "p95": g.quantile(0.95), "p99": g.quantile(0.99) })
}

/// Exact quantiles of a list of durations.
pub(crate) fn quantiles(mut d: Vec<i64>) -> Value {
    if d.is_empty() {
        return json!({ "p50": null, "p95": null, "p99": null, "max": null });
    }
    d.sort_unstable();
    let at = |q: f64| d[((d.len() as f64 * q).ceil() as usize).clamp(1, d.len()) - 1];
    json!({ "p50": at(0.5), "p95": at(0.95), "p99": at(0.99), "max": d[d.len() - 1] })
}

fn api(app: &App, r: &Range) -> Value {
    let b = app.requests.buckets(r.now, r.step, r.n);
    let mut total = Minute::default();
    for x in &b {
        total.add(x);
    }
    let series: Vec<Value> = b
        .iter()
        .map(|x| {
            json!({ "at": x.at * 60_000, "requests": x.requests, "errors": x.errors, "refused": x.refused,
                    "p50": x.quantile(0.5), "p95": x.quantile(0.95), "p99": x.quantile(0.99) })
        })
        .collect();
    let mut groups: Vec<(&&str, &Group)> = total.groups.iter().collect();
    groups.sort_by(|a, b| b.1.requests.cmp(&a.1.requests).then(a.0.cmp(b.0)));
    let mut statuses: BTreeMap<u16, u64> = BTreeMap::new();
    let by_group: Vec<Value> = groups
        .iter()
        .map(|(name, g)| {
            for (s, n) in &g.statuses {
                *statuses.entry(*s).or_default() += n;
            }
            let mut st: Vec<(&u16, &u64)> = g.statuses.iter().collect();
            st.sort();
            json!({
                "group": name, "requests": g.requests, "errors": g.errors, "refused": g.refused,
                "error_rate": if g.requests > 0 { g.errors as f64 / g.requests as f64 } else { 0.0 },
                "latency": latency(g),
                "statuses": st.iter().map(|(s, n)| json!({ "status": s, "n": n })).collect::<Vec<_>>(),
            })
        })
        .collect();
    // the busiest groups' requests over time, for a stacked chart
    let top: Vec<&str> = groups.iter().take(6).map(|(n, _)| **n).collect();
    let group_series: Vec<Value> = top
        .iter()
        .map(|name| json!({ "group": name, "requests": b.iter().map(|x| x.groups.get(name).map_or(0, |g| g.requests)).collect::<Vec<_>>() }))
        .collect();
    let mut classes: BTreeMap<String, u64> = BTreeMap::new();
    for (s, n) in &statuses {
        *classes.entry(format!("{}xx", s / 100)).or_default() += n;
    }
    json!({
        "series": series,
        "total": { "requests": total.requests, "errors": total.errors, "refused": total.refused,
                   "p50": total.quantile(0.5), "p95": total.quantile(0.95), "p99": total.quantile(0.99) },
        "groups": by_group,
        "group_series": group_series,
        "statuses": statuses.iter().map(|(s, n)| json!({ "status": s, "n": n })).collect::<Vec<_>>(),
        "classes": classes,
    })
}

/// The provider a sign-in event names: its method, or for a failure, the method its reason means.
fn provider_of(kind: &str, d: &Value) -> String {
    if let Some(m) = d["method"].as_str().or(d["provider"].as_str()) {
        return m.to_string();
    }
    match (kind, d["why"].as_str()) {
        (_, Some("wrong password" | "no password")) => "password".into(),
        (_, Some("wrong code")) => "email_code".into(),
        ("locked", _) => "locked".into(),
        _ => "other".into(),
    }
}

async fn auth(app: &App, r: &Range, notes: &mut Vec<String>) -> Res<Value> {
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    // auth.events keeps Unix seconds
    let from_s = r.from_ms() / 1000;
    let rows = c
        .query(
            "select kind, at, user_id, detail from auth.events where at >= $1 and kind in ('signup', 'signin', 'signin_failed', 'locked') \
             order by at limit $2",
            &[&from_s, &ROWS],
        )
        .await?;
    if rows.len() as i64 == ROWS {
        notes.push(format!("only the first {ROWS} sign-in events of the range are counted"));
    }
    let mut series = vec![[0u64; 3]; r.n as usize];
    let mut providers: BTreeMap<String, [u64; 3]> = BTreeMap::new();
    let mut reasons: BTreeMap<String, u64> = BTreeMap::new();
    let mut active: HashSet<String> = HashSet::new();
    for row in &rows {
        let (kind, at, user): (String, i64, Option<String>) = (row.get(0), row.get(1), row.get(2));
        let d: Value = serde_json::from_str(&row.get::<_, String>(3)).unwrap_or(Value::Null);
        let k = match kind.as_str() {
            "signup" => 0,
            "signin" => 1,
            _ => 2,
        };
        if let Some(i) = r.slot(at * 1000) {
            series[i][k] += 1;
        }
        providers.entry(provider_of(&kind, &d)).or_default()[k] += 1;
        if k == 2 {
            let why = if kind == "locked" { "too many attempts".to_string() } else { d["why"].as_str().unwrap_or("other").to_string() };
            *reasons.entry(why).or_default() += 1;
        }
        if k == 1
            && let Some(u) = user
        {
            active.insert(u);
        }
    }
    let total = series.iter().fold([0u64; 3], |a, x| [a[0] + x[0], a[1] + x[1], a[2] + x[2]]);
    let users = crate::studio::count(app, "select count(*) from auth.users").await;
    let mut prov: Vec<(String, [u64; 3])> = providers.into_iter().collect();
    prov.sort_by(|a, b| (b.1[0] + b.1[1] + b.1[2]).cmp(&(a.1[0] + a.1[1] + a.1[2])).then(a.0.cmp(&b.0)));
    Ok(json!({
        "series": r.ats().iter().zip(&series).map(|(at, s)| json!({ "at": at, "signups": s[0], "signins": s[1], "failures": s[2] })).collect::<Vec<_>>(),
        "total": { "signups": total[0], "signins": total[1], "failures": total[2], "active_users": active.len(), "users": users },
        "providers": prov.iter().map(|(p, n)| json!({ "provider": p, "signups": n[0], "signins": n[1], "failures": n[2] })).collect::<Vec<_>>(),
        "failure_reasons": reasons.iter().map(|(w, n)| json!({ "reason": w, "n": n })).collect::<Vec<_>>(),
    }))
}

async fn storage(app: &App, r: &Range, notes: &mut Vec<String>) -> Value {
    let b = app.requests.buckets(r.now, r.step, r.n);
    let mut t = crate::studio::Counters::default();
    for x in &b {
        t.add(&x.n);
    }
    let series: Vec<Value> = b
        .iter()
        .map(|x| json!({ "at": x.at * 60_000, "uploads": x.n.uploads, "upload_bytes": x.n.upload_bytes, "downloads": x.n.downloads, "egress_bytes": x.n.egress_bytes }))
        .collect();
    let (mut stored, mut buckets, mut added) = (Value::Null, Value::Null, Value::Null);
    match app.db.conn().await {
        Ok(c) => {
            match c.query_one("select count(*)::bigint, coalesce(sum(size), 0)::bigint from storage.objects", &[]).await {
                Ok(row) => stored = json!({ "objects": row.get::<_, i64>(0), "bytes": row.get::<_, i64>(1) }),
                Err(e) => notes.push(format!("files stored: {}", fb_db::sql_words(&e))),
            }
            match c
                .query(
                    "select b.name, b.public, count(o.id)::bigint, coalesce(sum(o.size), 0)::bigint from storage.buckets b \
                     left join storage.objects o on o.bucket_id = b.id group by b.name, b.public order by 4 desc, 1",
                    &[],
                )
                .await
            {
                Ok(rows) => {
                    buckets = json!(rows
                        .iter()
                        .map(|x| json!({ "bucket": x.get::<_, String>(0), "public": x.get::<_, bool>(1), "objects": x.get::<_, i64>(2), "bytes": x.get::<_, i64>(3) }))
                        .collect::<Vec<_>>())
                }
                Err(e) => notes.push(format!("buckets: {}", fb_db::sql_words(&e))),
            }
            match c
                .query_one("select count(*)::bigint, coalesce(sum(size), 0)::bigint from storage.objects where created_at >= $1", &[&r.from_ms()])
                .await
            {
                Ok(row) => added = json!({ "objects": row.get::<_, i64>(0), "bytes": row.get::<_, i64>(1) }),
                Err(e) => notes.push(format!("files added: {}", fb_db::sql_words(&e))),
            }
        }
        Err(e) => notes.push(format!("the database: {e}")),
    }
    notes.push("uploads, downloads and egress are counted by this server since it started".into());
    json!({
        "series": series,
        "total": { "uploads": t.uploads, "upload_bytes": t.upload_bytes, "downloads": t.downloads, "egress_bytes": t.egress_bytes },
        "stored": stored,
        "added": added,
        "buckets": buckets,
    })
}

async fn realtime(app: &App, r: &Range) -> Value {
    let b = app.requests.buckets(r.now, r.step, r.n);
    let mut t = crate::studio::Counters::default();
    for x in &b {
        t.add(&x.n);
    }
    let now = app.realtime.counts();
    let inspect = app.realtime.inspect().await.ok();
    let channels = inspect.as_ref().and_then(|v| v["channels"].as_array().map(Vec::len));
    let tables = inspect.as_ref().map(|v| v["tables"].clone()).unwrap_or(Value::Null);
    json!({
        "series": b.iter().map(|x| json!({ "at": x.at * 60_000, "opened": x.n.rt_opened, "sent": x.n.rt_sent, "received": x.n.rt_received, "peak": x.n.rt_peak })).collect::<Vec<_>>(),
        "total": { "opened": t.rt_opened, "sent": t.rt_sent, "received": t.rt_received, "peak": t.rt_peak },
        "now": { "open": now.open, "channels": channels, "tables": tables, "opened_since_start": now.opened, "sent_since_start": now.sent, "received_since_start": now.received },
    })
}

/// A part of a report the database can't give, said in the notes.
fn gap(notes: &mut Vec<String>, what: &str, e: &fb_db::tokio_postgres::Error) {
    notes.push(format!("{what}: not available here ({})", fb_db::sql_words(e)));
}

async fn database(app: &App, notes: &mut Vec<String>) -> Value {
    let (pool_size, pool_free) = app.db.pool_status();
    let mut out = json!({
        "kind": app.db.kind().as_str(), "version": app.db.version(),
        "size_bytes": null, "tables": null, "connections": null, "cache_hit_ratio": null, "slow_queries": null,
        "pool": { "size": pool_size, "available": pool_free },
    });
    let c = match app.db.conn().await {
        Ok(c) => c,
        Err(e) => {
            notes.push(format!("the database: {e}"));
            return out;
        }
    };
    match c.query_one("select pg_database_size(current_database())::bigint", &[]).await {
        Ok(r) => out["size_bytes"] = json!(r.get::<_, i64>(0)),
        Err(e) => gap(notes, "the database's size", &e),
    }
    // the app's own tables (the served schemas) first, largest first, then Forkbase's: its many small system tables
    // would otherwise fill the list before a young app's tables
    let served = app.rest.schemas().iter().map(|s| format!("'{}'", s.replace('\'', "''"))).collect::<Vec<_>>().join(", ");
    let served = if served.is_empty() { "''".to_string() } else { served };
    match c
        .query(
            &format!(
                "select n.nspname::text, c.relname::text, pg_total_relation_size(c.oid)::bigint, greatest(c.reltuples, 0)::bigint \
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace \
                 where c.relkind in ('r', 'p', 'm') and n.nspname::text not in ('pg_catalog', 'information_schema') \
                 and n.nspname::text not like 'pg_toast%' \
                 order by case when n.nspname::text in ({served}) then 0 else 1 end, 3 desc, 1, 2 limit 25"
            ),
            &[],
        )
        .await
    {
        Ok(rows) => {
            out["tables"] = json!(rows
                .iter()
                .map(|r| json!({ "schema": r.get::<_, String>(0), "name": r.get::<_, String>(1), "bytes": r.get::<_, i64>(2), "rows_estimate": r.get::<_, i64>(3) }))
                .collect::<Vec<_>>())
        }
        Err(e) => gap(notes, "table sizes", &e),
    }
    match c
        .query(
            "select coalesce(state, 'other')::text, count(*)::bigint from pg_stat_activity where datname = current_database() group by 1 order by 1",
            &[],
        )
        .await
    {
        Ok(rows) => {
            let by: BTreeMap<String, i64> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
            let max = c.query_one("select current_setting('max_connections')::bigint", &[]).await.ok().map(|r| r.get::<_, i64>(0));
            out["connections"] = json!({ "total": by.values().sum::<i64>(), "by_state": by, "max": max });
        }
        Err(e) => gap(notes, "connections", &e),
    }
    match c
        .query_one(
            "select coalesce(sum(blks_hit), 0)::bigint, coalesce(sum(blks_read), 0)::bigint from pg_stat_database where datname = current_database()",
            &[],
        )
        .await
    {
        Ok(r) => {
            let (hit, read): (i64, i64) = (r.get(0), r.get(1));
            out["cache_hit_ratio"] = if hit + read > 0 { json!(hit as f64 / (hit + read) as f64) } else { Value::Null };
            out["cache"] = json!({ "hit": hit, "read": read });
        }
        Err(e) => gap(notes, "the cache hit ratio", &e),
    }
    let installed = c
        .query_one("select count(*)::bigint from pg_extension where extname = 'pg_stat_statements'", &[])
        .await
        .map(|r| r.get::<_, i64>(0) > 0)
        .unwrap_or(false);
    if !installed {
        notes.push(
            "slowest queries: pg_stat_statements isn't installed in this database (add it to shared_preload_libraries and \
             run create extension pg_stat_statements to see them)"
                .into(),
        );
    } else {
        match c
            .query(
                "select query, calls::bigint, total_exec_time::float8, mean_exec_time::float8, rows::bigint from pg_stat_statements \
                 where dbid = (select oid from pg_database where datname = current_database()) order by mean_exec_time desc limit 10",
                &[],
            )
            .await
        {
            Ok(rows) => {
                out["slow_queries"] = json!(rows
                    .iter()
                    .map(|r| {
                        let q: String = r.get(0);
                        json!({ "query": q.chars().take(2000).collect::<String>(), "calls": r.get::<_, i64>(1),
                                "total_ms": r.get::<_, f64>(2), "mean_ms": r.get::<_, f64>(3), "rows": r.get::<_, i64>(4) })
                    })
                    .collect::<Vec<_>>())
            }
            Err(e) => gap(notes, "slowest queries (pg_stat_statements)", &e),
        }
    }
    out
}

async fn jobs(app: &App, r: &Range, notes: &mut Vec<String>) -> Res<Value> {
    let c = app.db.conn().await.map_err(|e| crate::studio::words(&e))?;
    let rows = c
        .query(
            "select j.function, a.status, a.started_at, a.ended_at from jobs.attempts a join jobs.jobs j on j.id = a.job_id \
             where a.started_at >= $1 order by a.started_at limit $2",
            &[&r.from_ms(), &ROWS],
        )
        .await?;
    if rows.len() as i64 == ROWS {
        notes.push(format!("only the first {ROWS} job attempts of the range are counted"));
    }
    // succeeded, failed (failed, timed out), canceled, other (running, slept)
    let mut series = vec![[0u64; 4]; r.n as usize];
    let mut by_fn: BTreeMap<String, ([u64; 4], Vec<i64>)> = BTreeMap::new();
    let mut all: Vec<i64> = vec![];
    for row in &rows {
        let (f, st, start, end): (String, String, i64, Option<i64>) = (row.get(0), row.get(1), row.get(2), row.get(3));
        let k = match st.as_str() {
            "succeeded" => 0,
            "failed" | "timed_out" => 1,
            "canceled" => 2,
            _ => 3,
        };
        if let Some(i) = r.slot(start) {
            series[i][k] += 1;
        }
        let e = by_fn.entry(f).or_default();
        e.0[k] += 1;
        if let Some(end) = end
            && k != 3
        {
            e.1.push(end - start);
            all.push(end - start);
        }
    }
    let total = series.iter().fold([0u64; 4], |a, x| [a[0] + x[0], a[1] + x[1], a[2] + x[2], a[3] + x[3]]);
    let mut fns: Vec<(String, ([u64; 4], Vec<i64>))> = by_fn.into_iter().collect();
    fns.sort_by(|a, b| b.1.0.iter().sum::<u64>().cmp(&a.1.0.iter().sum::<u64>()).then(a.0.cmp(&b.0)));
    let functions: Vec<Value> = fns
        .into_iter()
        .map(|(f, (n, d))| json!({ "function": f, "runs": n.iter().sum::<u64>(), "succeeded": n[0], "failed": n[1], "canceled": n[2], "duration_ms": quantiles(d) }))
        .collect();
    let waiting = c
        .query("select status, count(*)::bigint from jobs.jobs where status in ('queued', 'running') group by status", &[])
        .await?
        .iter()
        .map(|x| (x.get::<_, String>(0), x.get::<_, i64>(1)))
        .collect::<BTreeMap<_, _>>();
    let jobs = json!({
        "series": r.ats().iter().zip(&series).map(|(at, s)| json!({ "at": at, "succeeded": s[0], "failed": s[1], "canceled": s[2], "other": s[3] })).collect::<Vec<_>>(),
        "total": { "attempts": total.iter().sum::<u64>(), "succeeded": total[0], "failed": total[1], "canceled": total[2], "duration_ms": quantiles(all) },
        "functions": functions,
        "now": { "queued": waiting.get("queued").copied().unwrap_or(0), "running": waiting.get("running").copied().unwrap_or(0) },
    });
    let agents = if app.agents.is_none() {
        notes.push("agents are off on this server".into());
        Value::Null
    } else {
        let rows = c
            .query(
                "select r.status, r.created_at, r.updated_at, coalesce(a.name, '') from agents.runs r left join agents.agents a on a.id = r.agent_id \
                 where r.created_at >= $1 order by r.created_at limit $2",
                &[&r.from_ms(), &ROWS],
            )
            .await?;
        const OUT: [&str; 7] = ["merged", "held", "rejected", "discarded", "expired", "undone", "open"];
        let mut series = vec![[0u64; 7]; r.n as usize];
        let mut by_agent: BTreeMap<String, ([u64; 7], Vec<i64>)> = BTreeMap::new();
        let mut all = vec![];
        for row in &rows {
            let (st, made, upd, agent): (String, i64, i64, String) = (row.get(0), row.get(1), row.get(2), row.get(3));
            let k = OUT.iter().position(|o| *o == st).unwrap_or(6);
            if let Some(i) = r.slot(made) {
                series[i][k] += 1;
            }
            let name = if agent.is_empty() { "(no agent)".to_string() } else { agent };
            let e = by_agent.entry(name).or_default();
            e.0[k] += 1;
            if st != "open" {
                e.1.push(upd - made);
                all.push(upd - made);
            }
        }
        let row_of = |n: &[u64; 7]| {
            let mut v = serde_json::Map::new();
            for (i, o) in OUT.iter().enumerate() {
                v.insert(o.to_string(), json!(n[i]));
            }
            v.insert("runs".into(), json!(n.iter().sum::<u64>()));
            // a failed run: one that didn't get its changes in
            v.insert("failed".into(), json!(n[2] + n[4]));
            Value::Object(v)
        };
        let total = series.iter().fold([0u64; 7], |mut a, x| {
            for i in 0..7 {
                a[i] += x[i];
            }
            a
        });
        let mut list: Vec<(String, ([u64; 7], Vec<i64>))> = by_agent.into_iter().collect();
        list.sort_by(|a, b| b.1.0.iter().sum::<u64>().cmp(&a.1.0.iter().sum::<u64>()).then(a.0.cmp(&b.0)));
        let mut t = row_of(&total);
        t["duration_ms"] = quantiles(all);
        json!({
            "series": r.ats().iter().zip(&series).map(|(at, s)| { let mut v = row_of(s); v["at"] = json!(at); v }).collect::<Vec<_>>(),
            "total": t,
            "agents": list.into_iter().map(|(a, (n, d))| { let mut v = row_of(&n); v["agent"] = json!(a); v["duration_ms"] = quantiles(d); v }).collect::<Vec<_>>(),
        })
    };
    Ok(json!({ "jobs": jobs, "agents": agents }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_have_their_buckets() {
        let r = Range::parse(Some("1h"), 1_000_000).unwrap();
        assert_eq!((r.step, r.n, r.start), (1, 60, 1_000_000 - 59));
        assert_eq!(r.slot(r.from_ms()), Some(0));
        assert_eq!(r.slot(r.from_ms() - 1), None);
        assert_eq!(r.slot(r.from_ms() + 60 * 60_000), None);
        let r = Range::parse(None, 1_000_000).unwrap();
        assert_eq!((r.name, r.step, r.n), ("24h", 15, 96));
        assert!(Range::parse(Some("2d"), 1).is_err());
    }

    #[test]
    fn durations_have_quantiles() {
        assert_eq!(quantiles(vec![]), json!({ "p50": null, "p95": null, "p99": null, "max": null }));
        let q = quantiles((1..=100).rev().collect());
        assert_eq!((q["p50"].as_i64(), q["p95"].as_i64(), q["p99"].as_i64(), q["max"].as_i64()), (Some(50), Some(95), Some(99), Some(100)));
    }

    #[test]
    fn providers_come_from_the_event() {
        assert_eq!(provider_of("signin", &json!({"method": "github"})), "github");
        assert_eq!(provider_of("signin_failed", &json!({"why": "wrong password"})), "password");
        assert_eq!(provider_of("signin_failed", &json!({"why": "wrong code"})), "email_code");
        assert_eq!(provider_of("locked", &json!({})), "locked");
    }
}
