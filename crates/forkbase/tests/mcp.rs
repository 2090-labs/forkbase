//! MCP and its OAuth end to end in both database modes: the metadata a client discovers, dynamic registration, an
//! authorization with PKCE that an operator approves for an agent, code and refresh-token rules (single use, rotation,
//! reuse ends the grant), the MCP tools working as that agent through a run to a merge and a hold, an agent's own token
//! as a bearer, the scopes deciding the tools, revoking; then the TypeScript and Python SDKs against the same server.

use base64::Engine as _;
use fb_core::DbMode;
use crate::common::*;
use reqwest::Method as M;
use serde_json::{Value, json};
use sha2::Digest as _;
use std::collections::HashMap;

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, key: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base));
        if let Some(k) = key {
            r = r.bearer_auth(k);
            if !k.starts_with("fb") {
                r = r.header("apikey", k);
            }
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(m, path, Some(&self.service.clone()), body).await
    }
    async fn form(&self, path: &str, f: &[(&str, &str)]) -> (u16, Value) {
        let res = self.http.post(format!("{}{path}", self.base)).form(f).send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    /// One JSON-RPC call to /mcp with `token`: (HTTP status, the response).
    async fn rpc(&self, token: &str, method: &str, params: Value) -> (u16, Value) {
        self.call(M::POST, "/mcp", Some(token), Some(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))).await
    }
    /// A tool's result: (isError, structuredContent or the text).
    async fn tool(&self, token: &str, name: &str, args: Value) -> (bool, Value) {
        let (s, v) = self.rpc(token, "tools/call", json!({ "name": name, "arguments": args })).await;
        assert_eq!(s, 200, "{name}: {v}");
        let r = &v["result"];
        assert!(r.is_object(), "{name}: {v}");
        let err = r["isError"].as_bool().unwrap_or(false);
        let out = if r["structuredContent"].is_object() { r["structuredContent"].clone() } else { r["content"][0]["text"].clone() };
        (err, out)
    }
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn query_of(location: &str) -> HashMap<String, String> {
    url::Url::parse(location).unwrap().query_pairs().into_owned().collect()
}

/// Registers a client, authorizes it with PKCE, and approves it for `agent` with `scopes`: (client id, code, verifier).
async fn authorized(t: &T, agent: &str, ask: &str, grant: Option<&[&str]>) -> (String, String, String) {
    let redirect = "http://127.0.0.1:33418/callback";
    let (s, c) = t.call(M::POST, "/oauth/register", None, Some(json!({ "client_name": "Test client", "redirect_uris": [redirect] }))).await;
    assert_eq!(s, 201, "{c}");
    let client = c["client_id"].as_str().unwrap().to_string();
    assert!(client.starts_with("fbc_"), "{c}");
    let verifier = b64(&rand_bytes());
    let challenge = b64(&sha2::Sha256::digest(verifier.as_bytes()));
    let mut u = url::Url::parse(&format!("{}/oauth/authorize", t.base)).unwrap();
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client)
        .append_pair("redirect_uri", redirect)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("scope", ask)
        .append_pair("state", "xyz")
        .append_pair("resource", &format!("{}/mcp", t.base));
    let res = t.http.get(u.as_str()).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 303, "authorize redirects to the dashboard");
    let loc = res.headers()["location"].to_str().unwrap().to_string();
    assert!(loc.starts_with(&format!("{}/dashboard/oauth/?request=", t.base)), "{loc}");
    let request = query_of(&loc)["request"].clone();

    // the dashboard reads the request with the service key, never without
    assert_eq!(t.call(M::GET, &format!("/oauth/request?request={request}"), None, None).await.0, 401);
    let (s, p) = t.svc(M::GET, &format!("/oauth/request?request={}", urlencode(&request)), None).await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["client"]["name"], "Test client", "{p}");
    assert_eq!(p["returns_to"], "http://127.0.0.1", "{p}");
    assert!(p["agents"].as_array().unwrap().iter().any(|a| a["name"] == agent), "{p}");

    let mut body = json!({ "request": request, "approve": true, "agent": agent });
    if let Some(g) = grant {
        body["scopes"] = json!(g);
    }
    let (s, d) = t.svc(M::POST, "/oauth/consent", Some(body)).await;
    assert_eq!(s, 200, "{d}");
    let back = query_of(d["redirect"].as_str().unwrap());
    assert_eq!(back["state"], "xyz", "{d}");
    (client, back["code"].clone(), verifier)
}

fn rand_bytes() -> [u8; 32] {
    let mut b = [0u8; 32];
    let t = fb_core::token("x");
    for (i, c) in t.bytes().enumerate() {
        b[i % 32] ^= c;
    }
    b
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

async fn flow(mode: DbMode) {
    let pg = match mode {
        DbMode::Postgres => match PgDb::make().await {
            Some(db) => Some(db),
            None => return,
        },
        DbMode::Chronos => None,
    };
    if !engine_here() || !engine_at_least((0, 9, 2)) {
        return;
    }
    let data = temp_dir("mcp");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 5\nmax_deletes = 0\n").unwrap();
    let cfg = config(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()));
    let r = forkbase::start(cfg).await.unwrap();
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let t = T { base: format!("http://{}", r.addr), http, service: r.keys.service_role.clone() };
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create table public.notes (id int primary key, body text not null); \
         insert into public.notes values (1, 'one'), (2, 'two'), (3, 'three')",
    )
    .await
    .unwrap();
    let body_of = |id: i32| {
        let db = r.app.db.clone();
        async move {
            let c = db.conn().await.unwrap();
            c.query_opt("select body from public.notes where id = $1", &[&id]).await.unwrap().map(|r| r.get::<_, String>(0))
        }
    };
    let (s, ag) = t.svc(M::POST, "/agents/v1/agents", Some(json!({ "name": "writer", "policy": "careful" }))).await;
    assert_eq!(s, 201, "{ag}");
    let cba = ag["token"].as_str().unwrap().to_string();

    // discovery
    let (s, pr) = t.call(M::GET, "/.well-known/oauth-protected-resource/mcp", None, None).await;
    assert_eq!(s, 200, "{pr}");
    assert_eq!(pr["resource"], format!("{}/mcp", t.base), "{pr}");
    assert_eq!(pr["authorization_servers"], json!([t.base]), "{pr}");
    let (s, md) = t.call(M::GET, "/.well-known/oauth-authorization-server", None, None).await;
    assert_eq!(s, 200, "{md}");
    assert_eq!(md["issuer"], t.base, "{md}");
    assert_eq!(md["code_challenge_methods_supported"], json!(["S256"]), "{md}");
    assert!(md["registration_endpoint"].as_str().unwrap().ends_with("/oauth/register"), "{md}");
    let (s, skill) = t.call(M::GET, "/skill/SKILL.md", None, None).await;
    assert!(s == 200 && skill.as_str().unwrap().contains("propose_run"), "{s}");
    let (s, setup) = t.call(M::GET, "/skill/setup.md", None, None).await;
    assert!(s == 200 && setup.as_str().unwrap().contains("Ask one question at a time"), "{s}");
    let (s, llms) = t.call(M::GET, "/llms.txt", None, None).await;
    assert!(s == 200 && llms.as_str().unwrap().starts_with("# Forkbase"), "{s}");
    let (s, full) = t.call(M::GET, "/llms-full.txt", None, None).await;
    assert!(s == 200 && full.as_str().unwrap().contains("merge policy"), "{s}");
    let (s, index) = t.call(M::GET, "/skills/index.json", None, None).await;
    assert_eq!(s, 200, "{index}");
    let names: Vec<&str> = index["skills"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["forkbase", "forkbase-agent", "forkbase-setup"], "{index}");
    for sk in index["skills"].as_array().unwrap() {
        for f in sk["files"].as_array().unwrap() {
            let (s, body) = t.call(M::GET, &format!("/skills/{}/{}", sk["name"].as_str().unwrap(), f.as_str().unwrap()), None, None).await;
            assert!(s == 200 && !body.as_str().unwrap().is_empty(), "{sk} {f}: {s}");
        }
    }
    let (s, sh) = t.call(M::GET, "/skills/install.sh", None, None).await;
    let sh = sh.as_str().unwrap();
    assert!(s == 200 && sh.starts_with("#!/bin/sh") && sh.contains("forkbase/references/recipes.md"), "{s}");
    assert!(sh.contains(&format!("base='{}/skills'", t.base)), "the script fetches from this server");
    assert_eq!(t.call(M::GET, "/skills/forkbase/nope.md", None, None).await.0, 404);
    let res = t.http.post(format!("{}/mcp", t.base)).json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 401);
    let www = res.headers()["www-authenticate"].to_str().unwrap().to_string();
    assert!(www.contains(&format!("resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"", t.base)), "{www}");
    assert_eq!(t.rpc(&t.service.clone(), "ping", json!({})).await.0, 401, "an API key is not an MCP bearer");
    assert_eq!(t.http.get(format!("{}/mcp", t.base)).send().await.unwrap().status().as_u16(), 405);
    let pre = t.http.request(M::OPTIONS, format!("{}/oauth/token", t.base)).header("origin", "https://app.example").send().await.unwrap();
    assert_eq!(pre.headers()["access-control-allow-origin"], "*");

    // registration rules
    for bad in [json!({ "redirect_uris": ["http://evil.example/cb"] }), json!({ "redirect_uris": ["https://a.example/cb#x"] }), json!({})] {
        assert_eq!(t.call(M::POST, "/oauth/register", None, Some(bad.clone())).await.0, 400, "{bad}");
    }
    // authorize without PKCE goes back to the client with an error
    let (s, cl) = t.call(M::POST, "/oauth/register", None, Some(json!({ "redirect_uris": ["https://app.example/cb"] }))).await;
    assert_eq!(s, 201, "{cl}");
    let res = t
        .http
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&state=s1",
            t.base,
            cl["client_id"].as_str().unwrap(),
            urlencode("https://app.example/cb")
        ))
        .send()
        .await
        .unwrap();
    let back = query_of(res.headers()["location"].to_str().unwrap());
    assert_eq!((back["error"].as_str(), back["state"].as_str()), ("invalid_request", "s1"));
    // an unregistered redirect never leaves the server
    let res = t
        .http
        .get(format!("{}/oauth/authorize?client_id={}&redirect_uri={}", t.base, cl["client_id"].as_str().unwrap(), urlencode("https://evil.example/")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 400);

    // the operator approves: agent "writer", jobs asked but not granted
    let (client, code, verifier) = authorized(&t, "writer", "agent jobs offline_access", Some(&["offline_access"])).await;
    let redirect = "http://127.0.0.1:33418/callback";
    let (s, e) = t.form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", redirect), ("client_id", &client), ("code_verifier", "wrong-wrong-wrong-wrong-wrong-wrong-wrong-wrong")]).await;
    assert_eq!((s, e["error"].as_str()), (400, Some("invalid_grant")), "{e}");
    let (s, tok) = t.form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", redirect), ("client_id", &client), ("code_verifier", &verifier)]).await;
    assert_eq!(s, 200, "{tok}");
    assert_eq!(tok["scope"], "agent offline_access", "{tok}");
    let access = tok["access_token"].as_str().unwrap().to_string();
    let refresh = tok["refresh_token"].as_str().unwrap().to_string();
    assert!(access.starts_with("fbm_") && refresh.starts_with("fbmr_"), "{tok}");

    // MCP as the agent
    let (s, init) = t.rpc(&access, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } })).await;
    assert_eq!(s, 200, "{init}");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18", "{init}");
    assert!(init["result"]["instructions"].as_str().unwrap().contains("`writer`"), "{init}");
    let note = t.call(M::POST, "/mcp", Some(&access), Some(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))).await;
    assert_eq!(note.0, 202);
    let (_, tl) = t.rpc(&access, "tools/list", json!({})).await;
    let names: Vec<&str> = tl["result"]["tools"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"propose_run") && !names.contains(&"invoke_function"), "no jobs scope, no job tools: {names:?}");
    for no in ["approve_run", "undo_run", "reject_run"] {
        assert!(!names.contains(&no), "{names:?}");
    }
    let (err, schema) = t.tool(&access, "describe_schema", json!({})).await;
    assert!(!err && schema.to_string().contains("notes"), "{schema}");

    // a small change merges
    let (err, run) = t.tool(&access, "start_run", json!({ "intent": "fix note 1" })).await;
    assert!(!err, "{run}");
    assert!(run.get("token").is_none() && run["database_url"].is_string(), "{run}");
    let id = run["id"].as_str().unwrap().to_string();
    let (err, v) = t.tool(&access, "run_sql", json!({ "run": id, "sql": "update notes set body = $1 where id = 1", "params": ["ONE"] })).await;
    assert!(!err, "{v}");
    let (err, v) = t.tool(&access, "run_sql", json!({ "run": id, "sql": "select body from notes where id = 1" })).await;
    assert!(!err && v.to_string().contains("ONE"), "{v}");
    assert_eq!(body_of(1).await.as_deref(), Some("one"), "nothing merged yet");
    let (err, ch) = t.tool(&access, "run_changes", json!({ "run": id })).await;
    assert!(!err && ch.to_string().contains("ONE"), "{ch}");
    let (err, out) = t.tool(&access, "propose_run", json!({ "run": id })).await;
    assert!(!err && out["status"] == "merged", "{out}");
    assert_eq!(body_of(1).await.as_deref(), Some("ONE"));
    // proposed again: not a conflict, the run's real status
    let (err, out) = t.tool(&access, "propose_run", json!({ "run": id })).await;
    assert!(!err && out["status"] == "merged" && out["code"] == "not_open", "{out}");
    let (_, run_now) = t.svc(M::GET, &format!("/agents/v1/runs/{id}"), None).await;
    assert_eq!(run_now["agent_id"], ag["id"], "the run is the agent's: {run_now}");

    // a delete is held: the tool says so and the data stays
    let (_, run) = t.tool(&access, "start_run", json!({ "intent": "drop note 3" })).await;
    let id2 = run["id"].as_str().unwrap().to_string();
    t.tool(&access, "run_sql", json!({ "run": id2, "sql": "delete from notes where id = 3" })).await;
    let (err, out) = t.tool(&access, "propose_run", json!({ "run": id2 })).await;
    assert!(!err && out["status"] == "held", "{out}");
    let (err, out) = t.tool(&access, "propose_run", json!({ "run": id2 })).await;
    assert!(!err && out["status"] == "held" && out["code"] == "not_open", "{out}");
    assert_eq!(body_of(3).await.as_deref(), Some("three"));
    let (err, l) = t.tool(&access, "list_runs", json!({ "status": "held" })).await;
    assert!(!err && l.to_string().contains(&id2), "{l}");
    // a discarded run
    let (_, run) = t.tool(&access, "start_run", json!({ "intent": "nothing" })).await;
    let (err, d) = t.tool(&access, "discard_run", json!({ "run": run["id"] })).await;
    assert!(!err, "{d}");
    // a tool error is a result, not a protocol error
    let (err, msg) = t.tool(&access, "run_sql", json!({ "run": "run_nope", "sql": "select 1" })).await;
    assert!(err, "{msg}");
    let (_, v) = t.rpc(&access, "tools/call", json!({ "name": "invoke_function", "arguments": { "name": "x" } })).await;
    assert_eq!(v["error"]["code"], -32602, "{v}");

    // an agent's own token works as a bearer, as that agent
    let (_, tl) = t.rpc(&cba, "tools/list", json!({})).await;
    assert!(tl["result"]["tools"].as_array().unwrap().len() >= 8, "{tl}");
    let (err, l) = t.tool(&cba, "list_runs", json!({})).await;
    assert!(!err && l.to_string().contains(&id), "{l}");

    // refresh: rotated; the old one replayed after the grace ends the grant
    let (s, t2) = t.form("/oauth/token", &[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &client)]).await;
    assert_eq!(s, 200, "{t2}");
    let access2 = t2["access_token"].as_str().unwrap().to_string();
    assert_ne!(t2["refresh_token"], json!(refresh));
    assert_eq!(t.rpc(&access2, "ping", json!({})).await.0, 200);
    let (s, _) = t.form("/oauth/token", &[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", "fbc_other")]).await;
    assert_eq!(s, 400, "another client's refresh");
    r.app.db.conn().await.unwrap().execute("update mcp.tokens set used_at = used_at - 60000 where used_at is not null", &[]).await.unwrap();
    let (s, e) = t.form("/oauth/token", &[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &client)]).await;
    assert_eq!((s, e["error"].as_str()), (400, Some("invalid_grant")), "{e}");
    assert_eq!(t.rpc(&access2, "ping", json!({})).await.0, 401, "the grant ended");
    // a code used twice ends its grant too
    let (s, _) = t.form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", redirect), ("client_id", &client), ("code_verifier", &verifier)]).await;
    assert_eq!(s, 400);

    // the jobs scope adds the job tools; revoking a grant from the dashboard ends it
    let (client3, code3, verifier3) = authorized(&t, "writer", "jobs", None).await;
    let (s, tok3) = t.form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code3), ("redirect_uri", redirect), ("client_id", &client3), ("code_verifier", &verifier3)]).await;
    assert_eq!(s, 200, "{tok3}");
    assert!(tok3.get("refresh_token").is_none(), "no offline_access, no refresh token: {tok3}");
    let access3 = tok3["access_token"].as_str().unwrap().to_string();
    let (_, tl) = t.rpc(&access3, "tools/list", json!({})).await;
    assert!(tl.to_string().contains("invoke_function"), "{tl}");
    // a client works as its agent: only that agent's functions, never another's or an agent-less one
    for (name, agent) in [("mine", "writer"), ("theirs", "")] {
        let (s, v) = t.svc(M::POST, "/jobs/v1/functions", Some(json!({ "name": name, "source": "export default () => 1;\n", "agent": agent }))).await;
        assert!(s == 200 || s == 201, "{v}");
    }
    let (err, f) = t.tool(&access3, "list_functions", json!({})).await;
    let names: Vec<&str> = f["functions"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert!(!err && names == ["mine"], "{f}");
    let (err, v) = t.tool(&access3, "invoke_function", json!({ "name": "theirs" })).await;
    assert!(err, "another's function: {v}");
    let (s, j) = t.svc(M::POST, "/jobs/v1/functions/theirs/invoke", Some(json!({ "payload": null }))).await;
    assert!(s < 300, "{j}");
    let (err, v) = t.tool(&access3, "get_job", json!({ "id": j["id"] })).await;
    assert!(err, "another function's job: {v}");
    let (err, v) = t.tool(&access3, "list_jobs", json!({ "function": "theirs" })).await;
    assert!(err, "{v}");
    let (s, gs) = t.svc(M::GET, "/oauth/grants", None).await;
    assert_eq!(s, 200, "{gs}");
    let live: Vec<&Value> = gs["grants"].as_array().unwrap().iter().filter(|g| g["client_id"] == json!(client3)).collect();
    assert_eq!(live.len(), 1, "{gs}");
    let gid = live[0]["id"].as_str().unwrap().to_string();
    assert_ne!(t.call(M::DELETE, &format!("/oauth/grants/{gid}"), Some(&cba), None).await.0, 200, "an agent can't");
    assert_eq!(t.svc(M::DELETE, &format!("/oauth/grants/{gid}"), None).await.0, 200);
    assert_eq!(t.rpc(&access3, "ping", json!({})).await.0, 401);
    // a denied request goes back with access_denied
    let (s, c4) = t.call(M::POST, "/oauth/register", None, Some(json!({ "redirect_uris": [redirect] }))).await;
    assert_eq!(s, 201);
    let ch = b64(&sha2::Sha256::digest(b"verifier-verifier-verifier-verifier-verifier"));
    let res = t
        .http
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={ch}&code_challenge_method=S256",
            t.base,
            c4["client_id"].as_str().unwrap(),
            urlencode(redirect)
        ))
        .send()
        .await
        .unwrap();
    let req = query_of(res.headers()["location"].to_str().unwrap())["request"].clone();
    let (_, d) = t.svc(M::POST, "/oauth/consent", Some(json!({ "request": req, "approve": false }))).await;
    assert_eq!(query_of(d["redirect"].as_str().unwrap())["error"], "access_denied", "{d}");

    members(&t).await;
    sdks(&t, &cba).await;
    assert_eq!(body_of(2).await.as_deref(), Some("TWO"), "the SDKs' merge");

    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

/// Connects a client as the member with `key` ("as me"), with `extra` in the consent: the access token, or the
/// consent's refusal (status, body).
async fn as_member(t: &T, key: &str, extra: Value) -> Result<String, (u16, Value)> {
    let redirect = "http://127.0.0.1:33418/callback";
    let (_, c) = t.call(M::POST, "/oauth/register", None, Some(json!({ "client_name": "Member client", "redirect_uris": [redirect] }))).await;
    let client = c["client_id"].as_str().unwrap().to_string();
    let verifier = b64(&rand_bytes());
    let challenge = b64(&sha2::Sha256::digest(verifier.as_bytes()));
    let res = t
        .http
        .get(format!(
            "{}/oauth/authorize?response_type=code&client_id={client}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256",
            t.base,
            urlencode(redirect)
        ))
        .send()
        .await
        .unwrap();
    let request = query_of(res.headers()["location"].to_str().unwrap())["request"].clone();
    // a member of any role reads the request and answers it with their own sign-in
    let (s, p) = t.call(M::GET, &format!("/oauth/request?request={}", urlencode(&request)), Some(key), None).await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["me"]["kind"], if key.starts_with("fbtm_") { "member" } else { "service" }, "{p}");
    let mut body = json!({ "request": request, "approve": true });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let (s, d) = t.call(M::POST, "/oauth/consent", Some(key), Some(body)).await;
    if s != 200 {
        return Err((s, d));
    }
    let code = query_of(d["redirect"].as_str().unwrap())["code"].clone();
    let (s, tok) = t
        .form("/oauth/token", &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", redirect), ("client_id", &client), ("code_verifier", &verifier)])
        .await;
    assert_eq!(s, 200, "{tok}");
    Ok(tok["access_token"].as_str().unwrap().to_string())
}

/// The names of the tools `token` sees.
async fn tool_names(t: &T, token: &str) -> Vec<String> {
    let (s, v) = t.rpc(token, "tools/list", json!({})).await;
    assert_eq!(s, 200, "{v}");
    v["result"]["tools"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect()
}

/// Grants people make for themselves: the client works with their role (or less), checked on every call, through the
/// same gate and audit log as the dashboard.
async fn members(t: &T) {
    let add = |email: &str, role: &str| json!({ "email": email, "role": role });
    let (s, v) = t.svc(M::POST, "/platform/v1/members", Some(add("mv@example.com", "viewer"))).await;
    assert_eq!(s, 201, "{v}");
    let viewer = v["key"].as_str().unwrap().to_string();
    let (_, o) = t.svc(M::POST, "/platform/v1/members", Some(add("mo@example.com", "operator"))).await;
    let operator = o["key"].as_str().unwrap().to_string();
    let (_, a) = t.svc(M::POST, "/platform/v1/members", Some(add("ma@example.com", "admin"))).await;
    let admin = a["key"].as_str().unwrap().to_string();
    let admin_id = a["id"].as_str().unwrap().to_string();

    // a viewer may connect only as themself, never above their role, never as an agent
    assert_eq!(as_member(t, &viewer, json!({ "as": "member", "role": "admin" })).await.unwrap_err().0, 403);
    assert_eq!(as_member(t, &viewer, json!({ "agent": "writer" })).await.unwrap_err().0, 403);
    let vt = as_member(t, &viewer, json!({ "as": "member" })).await.unwrap();
    let names = tool_names(t, &vt).await;
    assert!(names.contains(&"api_request".into()) && !names.contains(&"execute_sql".into()) && !names.contains(&"start_run".into()), "{names:?}");
    let (err, me) = t.tool(&vt, "whoami", json!({})).await;
    assert!(!err && me["role"] == "viewer" && me["member"] == "mv@example.com", "{me}");
    let (err, v) = t.tool(&vt, "api_request", json!({ "method": "GET", "path": "/rest/v1/notes", "query": { "select": "id", "order": "id" } })).await;
    assert!(!err && v["status"] == 200 && v["body"].as_array().unwrap().len() == 3, "{v}");
    let (err, v) = t.tool(&vt, "api_request", json!({ "method": "POST", "path": "/rest/v1/notes", "body": { "id": 9, "body": "nine" } })).await;
    assert!(err && v.as_str().unwrap().contains("viewers only read"), "{v}");
    let (err, v) = t.tool(&vt, "api_request", json!({ "method": "GET", "path": "/platform/v1/members" })).await;
    assert!(err && v.as_str().unwrap().contains("for admins"), "{v}");
    let (err, v) = t.tool(&vt, "api_request", json!({ "method": "GET", "path": "/oauth/grants" })).await;
    assert!(err && v.as_str().unwrap().contains("isn't reachable"), "{v}");
    assert!(t.tool(&vt, "describe_schema", json!({})).await.1.to_string().contains("notes"));
    let (err, r) = t.tool(&vt, "api_reference", json!({})).await;
    assert!(!err && r["reference"].as_str().unwrap().contains("/rest/v1"), "{r}");

    // an operator: reads, but no table writes
    let ot = as_member(t, &operator, json!({ "as": "member" })).await.unwrap();
    let (err, v) = t.tool(&ot, "api_request", json!({ "method": "DELETE", "path": "/rest/v1/notes", "query": { "id": "eq.1" } })).await;
    assert!(err && v.as_str().unwrap().contains("for admins"), "{v}");

    // an admin: everything, with each change in the audit log under their name
    let at = as_member(t, &admin, json!({ "as": "member" })).await.unwrap();
    let names = tool_names(t, &at).await;
    assert!(names.contains(&"execute_sql".into()), "{names:?}");
    let (err, v) = t.tool(&at, "api_request", json!({ "method": "POST", "path": "/rest/v1/notes", "body": { "id": 9, "body": "nine" } })).await;
    assert!(!err && v["status"] == 201, "{v}");
    let (err, v) = t.tool(&at, "execute_sql", json!({ "sql": "select count(*)::int as n from public.notes" })).await;
    assert!(!err, "{v}");
    let (_, log) = t.svc(M::GET, "/platform/v1/audit", None).await;
    assert!(log.to_string().contains("ma@example.com") && log.to_string().contains("/rest/v1/notes"), "{log}");

    // the admin's read-only connection and a lower role they chose
    let ro = as_member(t, &admin, json!({ "as": "member", "read_only": true })).await.unwrap();
    assert!(!tool_names(t, &ro).await.contains(&"execute_sql".into()));
    let (err, v) = t.tool(&ro, "api_request", json!({ "method": "DELETE", "path": "/rest/v1/notes", "query": { "id": "eq.9" } })).await;
    assert!(err && v.as_str().unwrap().contains("only reads"), "{v}");
    let capped = as_member(t, &admin, json!({ "as": "member", "role": "viewer" })).await.unwrap();
    assert_eq!(t.tool(&capped, "whoami", json!({})).await.1["role"], "viewer");

    // a role taken down reaches the connection on its next call; a member turned off ends it
    assert_eq!(t.svc(M::PATCH, &format!("/platform/v1/members/{admin_id}"), Some(json!({ "role": "operator" }))).await.0, 200);
    assert_eq!(t.tool(&at, "whoami", json!({})).await.1["role"], "operator");
    assert!(!tool_names(t, &at).await.contains(&"execute_sql".into()));
    assert_eq!(t.svc(M::PATCH, &format!("/platform/v1/members/{admin_id}"), Some(json!({ "disabled": true }))).await.0, 200);
    let (err, v) = t.tool(&at, "whoami", json!({})).await;
    assert!(err && v.as_str().unwrap().contains("removed or turned off"), "{v}");

    // the owner (service key) connects as themself with the admin role
    let own = as_member(t, &t.service.clone(), json!({ "as": "member" })).await.unwrap();
    assert_eq!(t.tool(&own, "whoami", json!({})).await.1["member"], "owner");
    let (err, v) = t.tool(&own, "api_request", json!({ "method": "DELETE", "path": "/rest/v1/notes", "query": { "id": "eq.9" } })).await;
    assert!(!err, "{v}");

    // the dashboard's list shows who each connection works as
    let (_, g) = t.svc(M::GET, "/oauth/grants", None).await;
    assert!(g["grants"].as_array().unwrap().iter().any(|x| x["member"] == "mv@example.com" && x["role"] == "viewer"), "{g}");
}

fn have(bin: &str) -> bool {
    let ok = std::process::Command::new(bin).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok {
        skip(&format!("{bin} is not installed"));
    }
    ok
}

/// The TypeScript and Python SDKs against the server: a run merged with `withRun`, a held one, a failing block
/// discarded, jobs listed with the service key.
async fn sdks(t: &T, cba: &str) {
    let sdk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
    if have("node") {
        let js = format!(
            r#"
import {{ createClient, ForkbaseError }} from {index:?};
const fb = createClient(process.env.URL, process.env.AGENT);
const {{ run: run1, outcome }} = await fb.agents.withRun("ts: fix note 2", async (run) => {{
  await run.sql("update notes set body = $1 where id = 2", ["TWO"]);
}});
if (outcome.status !== "merged") throw new Error("merged? " + JSON.stringify(outcome));
const again = await run1.propose();
if (again.status !== "merged" || again.code !== "not_open") throw new Error("proposed again? " + JSON.stringify(again));
const held = await fb.agents.withRun("ts: drop note 3", (run) => run.sql("delete from notes where id = 3"));
if (held.outcome.status !== "held") throw new Error("held? " + JSON.stringify(held.outcome));
let thrown = false, runId;
try {{
  await fb.agents.withRun("ts: fails", async (run) => {{ runId = run.id; await run.sql("select nope from nowhere"); }});
}} catch (e) {{ thrown = e instanceof ForkbaseError && e.status >= 400; }}
if (!thrown) throw new Error("a failing statement throws ForkbaseError");
const after = await fb.agents.get(runId);
if (after.status !== "discarded") throw new Error("discarded? " + after.status);
const svc = createClient(process.env.URL, process.env.SERVICE);
const fns = await svc.jobs.functions();
if (!Array.isArray(fns.functions)) throw new Error("functions? " + JSON.stringify(fns));
console.log("ts ok");
"#,
            index = url::Url::from_file_path(sdk.join("typescript/index.mjs").canonicalize().unwrap()).unwrap().as_str()
        );
        let out = tokio::process::Command::new("node")
            .args(["--input-type=module", "-e", &js])
            .env("URL", &t.base)
            .env("AGENT", cba)
            .env("SERVICE", &t.service)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "node: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    if have("python3") {
        let py = r#"
import os
from forkbase import create_client, ForkbaseError
fb = create_client(os.environ["URL"], os.environ["AGENT"])
scope = fb.agents.with_run("py: note 2 again")
with scope as run:
    run.sql("update notes set body = $1 where id = 2", ["TWO"])
assert scope.outcome["status"] == "merged", scope.outcome
again = scope.run.propose()
assert again["status"] == "merged" and again["code"] == "not_open", again
scope = fb.agents.with_run("py: drop note 3")
with scope as run:
    run.sql("delete from notes where id = 3")
assert scope.outcome["status"] == "held", scope.outcome
scope = fb.agents.with_run("py: fails")
try:
    with scope as run:
        run.sql("select nope from nowhere")
    raise SystemExit("a failing statement raises")
except ForkbaseError as e:
    assert e.status >= 400
assert fb.agents.get(scope.run.id).status == "discarded"
svc = create_client(os.environ["URL"], os.environ["SERVICE"])
assert isinstance(svc.jobs.functions()["functions"], list)
print("py ok")
"#;
        let out = tokio::process::Command::new("python3")
            .args(["-c", py])
            .env("PYTHONPATH", sdk.join("python"))
            .env("URL", &t.base)
            .env("AGENT", cba)
            .env("SERVICE", &t.service)
            .output()
            .await
            .unwrap();
        assert!(out.status.success(), "python: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_postgres_mode() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_chronos_mode() {
    flow(DbMode::Chronos).await;
}
