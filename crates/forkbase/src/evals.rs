//! `forkbase eval`: runs an agent function's eval cases against a running Forkbase and says which pass.
//!
//! A suite is a TOML file (`evals/*.toml`):
//!
//! ```toml
//! function = "triage"                  # the agent function every case runs
//! ignore_columns = ["updated_at"]      # left out when a case's repeats are compared
//! max_cost_usd = 0.50                  # optional: no more cases start once the suite's model calls cost this
//! decision_columns = ["status"]        # optional: repeats must agree on these columns only
//!
//! [[case]]
//! name = "approves a small claim"
//! payload = { claim = 1 }
//! repeat = 3                           # run it 3 times: every run must pass, and the runs must agree
//! setup.sql = ["insert into claims (id, amount, status) values (1, 40, 'new')"]
//!
//!   [[case.expect]]
//!   sql = "select status from claims where id = 1"
//!   rows = [{ status = "approved" }]
//!
//!   [[case.expect]]
//!   changes = "claims"                 # rows of this table it changed: count, and match on the new values
//!   count = 1
//!   match = { status = "approved" }
//!
//!   [[case.expect]]
//!   no_changes = "payments"
//!
//!   [[case.expect]]
//!   action = "email.send"              # an effect it queued (NOTIFY ON MERGE): channel, payload match, count
//!   match = { template = "approved" }
//!
//!   [[case.expect]]
//!   would = "merge"                    # what its merge policy would decide: merge, hold, refuse, conflict
//!
//!   [[case.expect]]
//!   status = "succeeded"               # how the job ended
//!
//!   [[case.expect]]
//!   guardrail = "pii"                  # its policy's guardrails found this (a kind, or what: "email", a tool...)
//!   no_guardrail = true                # or found nothing (`no_guardrail = "injection"`: nothing of that kind)
//!
//!   [[case.expect]]
//!   max_cost_usd = 0.05                # what its model calls through /llm/v1 may cost, at most
//!   max_tokens = 20000                 # and their tokens, input and output
//! ```
//!
//! Every case runs as a trial (`mode = "eval"`): in a world of its own forked from the data (and its setup), which
//! never merges and sends nothing. `sql` expectations run in that world as the run's checks, before it is discarded.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A running Forkbase and its service key.
pub struct Server {
    pub url: String,
    pub key: String,
    http: reqwest::Client,
}

impl Server {
    pub fn new(url: &str, key: &str) -> Server {
        Server { url: url.trim_end_matches('/').to_string(), key: key.to_string(), http: reqwest::Client::new() }
    }

    pub async fn call(&self, m: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
        let mut r = self.http.request(m, format!("{}{path}", self.url)).header("apikey", &self.key).bearer_auth(&self.key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.map_err(|e| format!("{}: {e}", self.url))?;
        let status = res.status();
        let v: Value = res.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(format!("{path}: {status}: {}", v["message"].as_str().unwrap_or(&v.to_string())));
        }
        Ok(v)
    }

    /// Starts a trial job of `function` and waits up to `timeout` for it to end.
    pub async fn trial(&self, function: &str, body: Value, timeout: Duration) -> Result<Value, String> {
        let path = format!("/jobs/v1/functions/{function}/invoke?wait=30");
        let job = self.call(reqwest::Method::POST, &path, Some(body)).await?;
        self.wait(job, timeout).await
    }

    /// The job once it has ended (or an error after `timeout`).
    pub async fn wait(&self, mut job: Value, timeout: Duration) -> Result<Value, String> {
        let id = job["id"].as_str().ok_or("the server answered without a job id")?.to_string();
        let until = Instant::now() + timeout;
        while !ended(&job) {
            if Instant::now() > until {
                return Err(format!("job {id} didn't end within {}s", timeout.as_secs()));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            job = self.call(reqwest::Method::GET, &format!("/jobs/v1/jobs/{id}"), None).await?;
        }
        Ok(job)
    }

    /// The snapshot of the run a trial job worked in.
    pub async fn snapshot(&self, job: &Value) -> Result<Value, String> {
        let run = job["run"].as_str().or(job["merge"]["run"].as_str()).ok_or("the job worked in no run")?;
        self.call(reqwest::Method::GET, &format!("/agents/v1/runs/{run}/snapshot"), None).await
    }
}

fn ended(job: &Value) -> bool {
    matches!(job["status"].as_str(), Some("succeeded" | "failed" | "canceled"))
}

/// One eval suite, as read from its file.
#[derive(Debug, Clone)]
pub struct Suite {
    pub file: PathBuf,
    pub function: String,
    pub ignore_columns: Vec<String>,
    pub decision_columns: Vec<String>,
    /// No more cases start once the suite's runs cost this much.
    pub max_cost_usd: Option<f64>,
    pub cases: Vec<Case>,
}

#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub payload: Value,
    pub setup: Value,
    pub repeat: u32,
    pub expect: Vec<Value>,
}

const KINDS: [&str; 11] =
    ["sql", "changes", "no_changes", "action", "would", "status", "checks", "max_cost_usd", "max_tokens", "guardrail", "no_guardrail"];

/// Whether a guardrail finding is the one `want` names: its kind (`pii`, `secret`, `term`, `injection`, `tool_args`,
/// `check`, `limit`) or what it found (`email`, `aws_access_key`, a word, a tool, a check's name).
fn hit_is(h: &Value, want: &str) -> bool {
    h["kind"] == want || h["what"] == want
}

fn strings(v: &Value, what: &str) -> Result<Vec<String>, String> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) => a.iter().map(|s| s.as_str().map(String::from).ok_or(format!("{what}: a list of names"))).collect(),
        _ => Err(format!("{what}: a list of names")),
    }
}

impl Suite {
    pub fn parse(file: &Path, text: &str) -> Result<Suite, String> {
        let at = |m: String| format!("{}: {m}", file.display());
        let v: Value = toml::from_str(text).map_err(|e| at(e.to_string()))?;
        let function = v["function"].as_str().ok_or_else(|| at("function: the agent function the cases run".into()))?.to_string();
        let mut cases = vec![];
        for (i, c) in v["case"].as_array().ok_or_else(|| at("no [[case]]".into()))?.iter().enumerate() {
            let name = c["name"].as_str().map(String::from).unwrap_or_else(|| format!("case {}", i + 1));
            let repeat = match &c["repeat"] {
                Value::Null => 1,
                r => r.as_u64().filter(|r| (1..=20).contains(r)).ok_or_else(|| at(format!("{name}: repeat is 1 to 20")))? as u32,
            };
            let expect = c["expect"].as_array().cloned().unwrap_or_default();
            for e in &expect {
                if !KINDS.iter().any(|k| !e[*k].is_null()) {
                    return Err(at(format!("{name}: an expect needs one of {}", KINDS.join(", "))));
                }
                if !e["sql"].is_null() && e["rows"].is_null() && e["count"].is_null() {
                    return Err(at(format!("{name}: an sql expect needs rows or count")));
                }
            }
            cases.push(Case { name, payload: c["payload"].clone(), setup: c["setup"].clone(), repeat, expect });
        }
        let max_cost_usd = match &v["max_cost_usd"] {
            Value::Null => None,
            m => Some(m.as_f64().filter(|m| *m >= 0.0).ok_or_else(|| at("max_cost_usd: a number of dollars".into()))?),
        };
        Ok(Suite {
            max_cost_usd,
            file: file.to_path_buf(),
            function,
            ignore_columns: strings(&v["ignore_columns"], "ignore_columns").map_err(at)?,
            decision_columns: strings(&v["decision_columns"], "decision_columns").map_err(at)?,
            cases,
        })
    }

    /// The suites in `paths` (files, or folders of `*.toml`), in order.
    pub fn load(paths: &[PathBuf]) -> Result<Vec<Suite>, String> {
        let mut files = vec![];
        for p in paths {
            if p.is_dir() {
                let mut found: Vec<PathBuf> = std::fs::read_dir(p)
                    .map_err(|e| format!("{}: {e}", p.display()))?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|f| f.extension().is_some_and(|x| x == "toml"))
                    .collect();
                found.sort();
                files.extend(found);
            } else {
                files.push(p.clone());
            }
        }
        if files.is_empty() {
            return Err("no eval files (evals/*.toml)".into());
        }
        files
            .iter()
            .map(|f| Suite::parse(f, &std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?))
            .collect()
    }
}

/// How one case went.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub suite: String,
    pub case: String,
    pub passed: u32,
    pub runs: u32,
    /// What failed, by run (`run 2: ...`), and disagreements between runs.
    pub failures: Vec<String>,
    pub seconds: f64,
    pub jobs: Vec<String>,
    /// The agent runs (trials) its repeats made, in order.
    pub run_ids: Vec<String>,
    /// What its runs' model calls cost.
    pub cost_usd: f64,
    /// Not run: the suite's `max_cost_usd` was spent.
    pub skipped: bool,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.skipped || self.failures.is_empty() && self.passed == self.runs
    }

    /// A case not run because the suite's budget was spent.
    pub fn skip(suite: &Suite, case: &Case) -> Outcome {
        Outcome {
            suite: suite_name(suite),
            case: case.name.clone(),
            passed: 0,
            runs: case.repeat,
            failures: vec![],
            seconds: 0.0,
            jobs: vec![],
            run_ids: vec![],
            cost_usd: 0.0,
            skipped: true,
        }
    }
}

/// A suite's name: its file's name without `.toml`.
pub fn suite_name(suite: &Suite) -> String {
    suite.file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

/// Whether `got` holds every key of `want` with an equal value (numbers and strings compared loosely: 1 and "1").
pub fn matches(got: &Value, want: &Value) -> bool {
    match (got, want) {
        (_, Value::Object(w)) => w.iter().all(|(k, v)| matches(&got[k.as_str()], v)),
        (Value::Number(a), Value::String(b)) | (Value::String(b), Value::Number(a)) => a.to_string() == *b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (g, w) => g == w,
    }
}

fn table_of(key: &str) -> &str {
    key.split_once('/').map_or(key, |(t, _)| t)
}

fn same_table(key: &str, want: &str) -> bool {
    let t = table_of(key);
    t == want || t.rsplit_once('.').is_some_and(|(_, bare)| bare == want)
}

/// Checks one run (its job and snapshot) against a case's expectations: what failed.
pub fn check(case: &Case, job: &Value, snap: &Value) -> Vec<String> {
    let mut bad = vec![];
    let checks = snap["checks"].as_array().cloned().unwrap_or_default();
    let mut sql_i = 0;
    for e in &case.expect {
        if let Some(max) = e["max_cost_usd"].as_f64() {
            let spent = snap["usage"]["cost_usd"].as_f64().unwrap_or(0.0);
            if spent > max {
                bad.push(format!("max_cost_usd: at most ${max} expected, its model calls cost ${spent:.4}"));
            }
        }
        if let Some(max) = e["max_tokens"].as_i64() {
            let used = snap["usage"]["input_tokens"].as_i64().unwrap_or(0) + snap["usage"]["output_tokens"].as_i64().unwrap_or(0);
            if used > max {
                bad.push(format!("max_tokens: at most {max} expected, its model calls used {used}"));
            }
        }
        if let Some(want) = e["status"].as_str()
            && job["status"] != want
        {
            bad.push(format!("status: {want} expected, the job {} ({})", job["status"].as_str().unwrap_or("?"), job["error"].as_str().unwrap_or("")));
        }
        let hits: Vec<&Value> = snap["guardrails"]["hits"].as_array().into_iter().flatten().collect();
        if let Some(want) = e["guardrail"].as_str()
            && !hits.iter().any(|h| hit_is(h, want))
        {
            let found: Vec<String> = hits.iter().map(|h| format!("{} {}", h["kind"].as_str().unwrap_or("?"), h["what"].as_str().unwrap_or("?"))).collect();
            bad.push(format!("guardrail: {want} expected, its guardrails found {}", if found.is_empty() { "nothing".to_string() } else { found.join(", ") }));
        }
        match &e["no_guardrail"] {
            Value::Bool(true) if !hits.is_empty() => bad.push(format!("no_guardrail: its guardrails found {} thing(s)", hits.len())),
            Value::String(k) if hits.iter().any(|h| hit_is(h, k)) => bad.push(format!("no_guardrail {k}: its guardrails found it")),
            _ => {}
        }
        if let Some(want) = e["would"].as_str()
            && snap["would"]["decision"] != want
        {
            bad.push(format!(
                "would: {want} expected, its policy would {} ({})",
                snap["would"]["decision"].as_str().unwrap_or("?"),
                snap["would"]["reasons"].as_str().unwrap_or("")
            ));
        }
        if let Some(table) = e["changes"].as_str() {
            let rows: Vec<&Value> = snap["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| c["key"].as_str().is_some_and(|k| same_table(k, table)))
                .filter(|c| e["match"].is_null() || matches(&c["after"], &e["match"]))
                .collect();
            let n = rows.len() as u64;
            match e["count"].as_u64() {
                Some(want) if n != want => bad.push(format!("changes {table}: {want} row(s) expected, {n} changed{}", if e["match"].is_null() { "" } else { " as matched" })),
                None if n == 0 => bad.push(format!("changes {table}: a changed row expected{}, none", if e["match"].is_null() { "" } else { " that matches" })),
                _ => {}
            }
        }
        if let Some(table) = e["no_changes"].as_str() {
            let n = snap["changes"].as_array().into_iter().flatten().filter(|c| c["key"].as_str().is_some_and(|k| same_table(k, table))).count();
            if n > 0 {
                bad.push(format!("no_changes {table}: {n} row(s) changed"));
            }
        }
        if let Some(channel) = e["action"].as_str() {
            let n = snap["effects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|x| x["channel"] == channel)
                .filter(|x| {
                    let p = match &x["payload"] {
                        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::String(s.clone())),
                        p => p.clone(),
                    };
                    e["match"].is_null() || matches(&p, &e["match"])
                })
                .count() as u64;
            match e["count"].as_u64() {
                Some(want) if n != want => bad.push(format!("action {channel}: {want} expected, {n} queued")),
                None if n == 0 => bad.push(format!("action {channel}: one expected, none queued")),
                _ => {}
            }
        }
        if e["sql"].is_string() {
            let c = checks.get(sql_i).cloned().unwrap_or(Value::Null);
            sql_i += 1;
            let label = e["sql"].as_str().unwrap_or_default();
            if c["ok"] != true {
                bad.push(format!("sql {label}: {}", c["error"].as_str().unwrap_or("it didn't run (the job ended before its world was checked)")));
                continue;
            }
            let rows = c["rows"].as_array().cloned().unwrap_or_default();
            if let Some(want) = e["count"].as_u64()
                && rows.len() as u64 != want
            {
                bad.push(format!("sql {label}: {want} row(s) expected, {} returned", rows.len()));
            }
            if let Some(want) = e["rows"].as_array() {
                let ok = want.len() == rows.len() && want.iter().zip(&rows).all(|(w, g)| matches(g, w));
                if !ok {
                    bad.push(format!("sql {label}: {} expected, got {}", Value::Array(want.clone()), Value::Array(rows)));
                }
            }
        }
    }
    bad
}

/// A snapshot cut to what repeats are compared on: `decision` columns only (when given), less `ignore` columns.
fn decisive(snap: &Value, decision: &[String]) -> Value {
    let mut s = snap.clone();
    if decision.is_empty() {
        return s;
    }
    for c in s["changes"].as_array_mut().into_iter().flatten() {
        if let Value::Object(after) = &mut c["after"] {
            after.retain(|k, _| decision.iter().any(|d| d == k));
        }
    }
    s
}

/// The checks a case's `sql` expectations become, in order.
fn checks_of(case: &Case) -> Value {
    Value::Array(
        case.expect
            .iter()
            .filter_map(|e| e["sql"].as_str())
            .enumerate()
            .map(|(i, sql)| json!({ "name": format!("expect {}", i + 1), "sql": sql }))
            .collect(),
    )
}

/// Runs one case (all its repeats), at the function's deployed code or at `version`.
pub async fn run_case(server: &Server, suite: &Suite, case: &Case, timeout: Duration, version: Option<i64>) -> Outcome {
    let t = Instant::now();
    let mut out = Outcome {
        suite: suite_name(suite),
        case: case.name.clone(),
        passed: 0,
        runs: case.repeat,
        failures: vec![],
        seconds: 0.0,
        jobs: vec![],
        run_ids: vec![],
        cost_usd: 0.0,
        skipped: false,
    };
    let mut body = json!({ "mode": "eval", "payload": case.payload, "setup": case.setup, "checks": checks_of(case) });
    if let Some(v) = version {
        body["version"] = json!(v);
    }
    let mut snaps: Vec<Value> = vec![];
    for n in 1..=case.repeat {
        let tag = if case.repeat > 1 { format!("run {n}: ") } else { String::new() };
        let job = match server.trial(&suite.function, body.clone(), timeout).await {
            Ok(j) => j,
            Err(e) => {
                out.failures.push(format!("{tag}{e}"));
                continue;
            }
        };
        out.jobs.push(job["id"].as_str().unwrap_or_default().to_string());
        if let Some(r) = job["run"].as_str().or(job["merge"]["run"].as_str()) {
            out.run_ids.push(r.to_string());
        }
        let snap = match server.snapshot(&job).await {
            Ok(s) => s,
            // a job that failed before its run was proposed has no snapshot: only its status can be judged
            Err(_) => json!({ "changes": [], "effects": [], "checks": [], "would": {} }),
        };
        out.cost_usd += snap["usage"]["cost_usd"].as_f64().unwrap_or(0.0);
        let bad = check(case, &job, &snap);
        if bad.is_empty() {
            out.passed += 1;
        }
        out.failures.extend(bad.into_iter().map(|b| format!("{tag}{b}")));
        snaps.push(snap);
    }
    // the runs must agree with the first, on the columns that decide
    if let Some(first) = snaps.first() {
        let a = decisive(first, &suite.decision_columns);
        for (i, s) in snaps.iter().enumerate().skip(1) {
            let cmp = fb_agents::compare(&a, &decisive(s, &suite.decision_columns), &suite.ignore_columns);
            if cmp["same"] != true {
                let mut why = vec![];
                for r in cmp["rows"].as_array().into_iter().flatten() {
                    why.push(format!("{} differs in {}", r["key"].as_str().unwrap_or("?"), r["columns"]));
                }
                for k in cmp["only_a"].as_array().into_iter().flatten() {
                    why.push(format!("{} changed in run 1 only", k.as_str().unwrap_or("?")));
                }
                for k in cmp["only_b"].as_array().into_iter().flatten() {
                    why.push(format!("{} changed in run {} only", k.as_str().unwrap_or("?"), i + 1));
                }
                if cmp["effects"]["same"] != true {
                    why.push("the effects queued differ".into());
                }
                if cmp["would"]["a"]["decision"] != cmp["would"]["b"]["decision"] {
                    why.push("the policy's verdict differs".into());
                }
                out.failures.push(format!("run {} disagrees with run 1: {}", i + 1, why.join("; ")));
            }
        }
    }
    out.seconds = t.elapsed().as_secs_f64();
    out
}

/// Runs every case of every suite, one at a time; once a suite's `max_cost_usd` is spent, its other cases are skipped.
pub async fn run(server: &Server, suites: &[Suite], timeout: Duration, mut each: impl FnMut(&Outcome)) -> Vec<Outcome> {
    let mut all = vec![];
    for s in suites {
        let mut spent = 0.0;
        for c in &s.cases {
            if s.max_cost_usd.is_some_and(|m| spent >= m) {
                let o = Outcome::skip(s, c);
                each(&o);
                all.push(o);
                continue;
            }
            let o = run_case(server, s, c, timeout, None).await;
            spent += o.cost_usd;
            each(&o);
            all.push(o);
        }
    }
    all
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The outcomes as JUnit XML, one `<testsuite>` per file, for CI.
pub fn junit(outcomes: &[Outcome]) -> String {
    let mut by: Vec<(String, Vec<&Outcome>)> = vec![];
    for o in outcomes {
        match by.iter_mut().find(|(s, _)| *s == o.suite) {
            Some((_, v)) => v.push(o),
            None => by.push((o.suite.clone(), vec![o])),
        }
    }
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"forkbase eval\">\n");
    for (suite, cases) in &by {
        let failed = cases.iter().filter(|c| !c.ok()).count();
        let time: f64 = cases.iter().map(|c| c.seconds).sum();
        x.push_str(&format!(
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{failed}\" time=\"{time:.3}\">\n",
            xml(suite),
            cases.len()
        ));
        for c in cases {
            x.push_str(&format!("    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"", xml(suite), xml(&c.case), c.seconds));
            if c.skipped {
                x.push_str(">\n      <skipped message=\"the suite's max_cost_usd was spent\"/>\n    </testcase>\n");
            } else if c.ok() {
                x.push_str("/>\n");
            } else {
                let msg = format!("{}/{} runs passed", c.passed, c.runs);
                x.push_str(&format!(">\n      <failure message=\"{}\">{}</failure>\n    </testcase>\n", xml(&msg), xml(&c.failures.join("\n"))));
            }
        }
        x.push_str("  </testsuite>\n");
    }
    x.push_str("</testsuites>\n");
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUITE: &str = r#"
function = "triage"
ignore_columns = ["updated_at"]

[[case]]
name = "approves"
payload = { claim = 1 }
repeat = 2
setup.sql = "insert into claims values (1)"

  [[case.expect]]
  sql = "select status from claims where id = 1"
  rows = [{ status = "approved" }]

  [[case.expect]]
  changes = "claims"
  count = 1
  match = { status = "approved" }

  [[case.expect]]
  action = "email.send"
  match = { to = "a@x" }

  [[case.expect]]
  would = "merge"

  [[case.expect]]
  status = "succeeded"

  [[case.expect]]
  no_changes = "payments"
"#;

    #[test]
    fn suites_are_read_and_checked() {
        let s = Suite::parse(Path::new("evals/triage.toml"), SUITE).unwrap();
        assert_eq!(s.function, "triage");
        assert_eq!(s.cases[0].repeat, 2);
        assert_eq!(checks_of(&s.cases[0]).as_array().unwrap().len(), 1);
        let job = json!({ "status": "succeeded" });
        let mut snap = json!({
            "changes": [{ "key": "public.claims/1", "before": { "status": "new" }, "after": { "status": "approved", "id": 1 } }],
            "effects": [{ "channel": "email.send", "payload": "{\"to\":\"a@x\"}" }],
            "would": { "decision": "merge" },
            "checks": [{ "ok": true, "rows": [{ "status": "approved" }] }],
        });
        assert_eq!(check(&s.cases[0], &job, &snap), Vec::<String>::new());
        snap["would"]["decision"] = json!("hold");
        snap["checks"][0]["rows"][0]["status"] = json!("denied");
        snap["changes"].as_array_mut().unwrap().push(json!({ "key": "payments/9", "before": null, "after": {} }));
        let bad = check(&s.cases[0], &json!({ "status": "failed", "error": "boom" }), &snap);
        assert_eq!(bad.len(), 4, "{bad:?}");
        assert!(Suite::parse(Path::new("x.toml"), "function = \"f\"\n[[case]]\n[[case.expect]]\nsql = \"select 1\"\n").is_err());
        assert!(Suite::parse(Path::new("x.toml"), "[[case]]\n").is_err());
        assert!(Suite::parse(Path::new("x.toml"), "function = \"f\"\nmax_cost_usd = \"lots\"\n[[case]]\n").is_err());
        assert_eq!(Suite::parse(Path::new("x.toml"), "function = \"f\"\nmax_cost_usd = 0.5\n[[case]]\n").unwrap().max_cost_usd, Some(0.5));
    }

    #[test]
    fn values_match_loosely() {
        assert!(matches(&json!({ "a": 1, "b": "x" }), &json!({ "a": "1" })));
        assert!(matches(&json!({ "a": 1.0 }), &json!({ "a": 1 })));
        assert!(!matches(&json!({ "a": 2 }), &json!({ "a": 1 })));
        assert!(!matches(&json!({}), &json!({ "a": null, "b": 1 })));
    }

    #[test]
    fn junit_is_written() {
        let o = Outcome {
            suite: "triage".into(),
            case: "a <b>".into(),
            passed: 1,
            runs: 2,
            failures: vec!["run 2: x & y".into()],
            seconds: 1.5,
            jobs: vec![],
            run_ids: vec![],
            cost_usd: 0.0,
            skipped: false,
        };
        let ok = Outcome { case: "fine".into(), passed: 1, runs: 1, failures: vec![], ..o.clone() };
        let x = junit(&[o, ok]);
        assert!(x.contains("tests=\"2\" failures=\"1\""));
        assert!(x.contains("a &lt;b&gt;"));
        assert!(x.contains("run 2: x &amp; y"));
        assert!(x.contains("name=\"fine\" time=\"1.500\"/>"));
    }

    #[test]
    fn budgets_are_checked() {
        let case = Case {
            name: "c".into(),
            payload: json!({}),
            setup: json!(null),
            repeat: 1,
            expect: vec![json!({ "max_cost_usd": 0.05 }), json!({ "max_tokens": 1000 })],
        };
        let job = json!({ "status": "succeeded" });
        let cheap = json!({ "usage": { "cost_usd": 0.01, "input_tokens": 400, "output_tokens": 100 } });
        assert!(check(&case, &job, &cheap).is_empty());
        let dear = json!({ "usage": { "cost_usd": 0.2, "input_tokens": 900, "output_tokens": 300 } });
        let bad = check(&case, &job, &dear);
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(bad[0].starts_with("max_cost_usd"));
    }
}
