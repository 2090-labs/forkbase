//! Agents (`/agents/v1`) end to end, the same flow in both database modes: a policy file applied at start; an agent
//! and its runs; a run writing through its own `database_url` and merging on its own; a run held by its policy,
//! announced by a signed webhook and an emailed approval link, approved on the approval page, then undone; a run
//! rejected; who may do what; events. Chronos mode: agents read Forkbase's own tables masked, and a change to them
//! is never approved. Postgres mode: a table made later is taken by attaching again.


use axum::body::Bytes;
use axum::http::HeaderMap;
use fb_core::DbMode;
use crate::common::*;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, bearer: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}/agents/v1{path}", self.base));
        match bearer {
            Some(b) => r = r.bearer_auth(b),
            None => r = r.header("apikey", &self.service).bearer_auth(&self.service),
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
        self.call(m, path, None, body).await
    }
}

/// A webhook receiver: every request's headers and body.
async fn receiver() -> (String, Arc<Mutex<Vec<(HeaderMap, String)>>>) {
    let got: Arc<Mutex<Vec<(HeaderMap, String)>>> = Arc::default();
    let g = got.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |h: HeaderMap, b: Bytes| {
            let g = g.clone();
            async move {
                g.lock().unwrap().push((h, String::from_utf8_lossy(&b).into()));
                "ok"
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}/hook"), got)
}

async fn wait_for<F: Fn() -> bool>(what: &str, f: F) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("waited 10 s for {what}");
}

/// Takes any certificate: what libpq's `sslmode=require` does (TLS, the server not checked).
#[derive(Debug)]
struct AnyCert(rustls::crypto::CryptoProvider);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// A connection to a run's world through its `database_url`, as a Postgres driver with `sslmode=require` makes it.
async fn world(url: &str) -> fb_db::tokio_postgres::Client {
    let provider = rustls::crypto::ring::default_provider();
    let cfg = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(provider.clone()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    let tls = tokio_postgres_rustls::MakeRustlsConnect::new(cfg);
    let (c, conn) = fb_db::tokio_postgres::connect(url, tls).await.unwrap();
    tokio::spawn(conn);
    c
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
    let data = temp_dir("agents");
    std::fs::create_dir_all(data.join("policies")).unwrap();
    std::fs::write(data.join("policies/careful.toml"), "max_rows = 2\nmax_deletes = 0\n").unwrap();
    let mail = data.join("mail.jsonl");
    let mail_s = mail.display().to_string();
    let cfg = config_with(
        mode,
        data.clone(),
        pg.as_ref().map(|p| p.url.clone()),
        None,
        &[("FORKBASE_MAIL", "file"), ("FORKBASE_MAIL_FILE", &mail_s), ("FORKBASE_APPROVER_EMAILS", "boss@example.com"),
          ("FORKBASE_REFRESH_EVERY_S", "1")],
    );
    let r = forkbase::start(cfg).await.unwrap();
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let db = r.app.db.clone();
    let c = db.conn().await.unwrap();
    c.batch_execute(
        "create table public.orders (id int primary key, status text not null, total int not null); \
         insert into public.orders values (1, 'new', 10), (2, 'new', 20), (3, 'paid', 30)",
    )
    .await
    .unwrap();
    let main = |id: i32| {
        let db = db.clone();
        async move {
            let c = db.conn().await.unwrap();
            c.query_opt("select status from public.orders where id = $1", &[&id]).await.unwrap().map(|r| r.get::<_, String>(0))
        }
    };

    // a webhook for every run event
    let (hook, got) = receiver().await;
    let (s, wh) = t.svc(M::POST, "/webhooks", Some(json!({"url": hook, "events": ["run.*"]}))).await;
    assert_eq!(s, 201, "{wh}");
    let secret = wh["secret"].as_str().unwrap().to_string();

    // the policy file was applied
    let (s, p) = t.svc(M::GET, "/policies", None).await;
    assert_eq!(s, 200, "{p}");
    let careful = p["policies"].as_array().unwrap().iter().find(|x| x["name"] == "careful").cloned().unwrap();
    assert_eq!((careful["max_rows"].as_i64(), careful["max_deletes"].as_i64()), (Some(2), Some(0)));

    // an agent, keeping to it
    let (s, ag) = t.svc(M::POST, "/agents", Some(json!({"name": "fixer", "policy": "careful"}))).await;
    assert_eq!(s, 201, "{ag}");
    let cba = ag["token"].as_str().unwrap().to_string();
    assert_eq!(t.svc(M::POST, "/agents", Some(json!({"name": "fixer"}))).await.0, 409);
    // an agent can't claim to be someone: a role and claims of its own choosing need the service key
    let forged = json!({"act_as": {"role": "authenticated", "settings": {"request.jwt.claims": "{\"sub\": \"someone\"}"}}});
    assert_eq!(t.call(M::POST, "/runs", Some(&cba), Some(forged)).await.0, 403);
    assert_eq!(t.call(M::POST, "/runs", Some(&cba), Some(json!({"act_as": {"user_token": "nope"}}))).await.0, 400);

    // 1. a small fix merges on its own, written through the run's own database URL
    let (s, run1) = t.call(M::POST, "/runs", Some(&cba), Some(json!({"intent": "mark order 1 paid"}))).await;
    assert_eq!(s, 201, "{run1}");
    let id1 = run1["id"].as_str().unwrap().to_string();
    let url = run1["database_url"].as_str().unwrap();
    assert!(url.starts_with(&format!("postgres://{id1}:chronos_")), "{url}");
    let w = world(url).await;
    w.execute("update orders set status = 'paid' where id = 1", &[]).await.unwrap();
    assert_eq!(main(1).await.as_deref(), Some("new"), "the world isn't main");
    drop(w);
    let (s, ch) = t.call(M::GET, &format!("/runs/{id1}/changes"), Some(&cba), None).await;
    assert_eq!((s, ch["changes"].as_array().unwrap().len()), (200, 1), "{ch}");
    let (s, pr) = t.call(M::POST, &format!("/runs/{id1}/propose"), Some(&cba), None).await;
    assert_eq!((s, pr["status"].as_str()), (200, Some("merged")), "{pr}");
    assert_eq!(main(1).await.as_deref(), Some("paid"));

    // 2. a delete is held for a person, announced, approved from the emailed link, then undone
    let (s, run2) = t.call(M::POST, "/runs", Some(&cba), Some(json!({"intent": "remove order 3"}))).await;
    assert_eq!(s, 201, "{run2}");
    let id2 = run2["id"].as_str().unwrap().to_string();
    let cbr2 = run2["token"].as_str().unwrap().to_string();
    let (s, q) = t.call(M::POST, &format!("/runs/{id2}/sql"), Some(&cbr2), Some(json!({"sql": "delete from orders where id = $1", "params": [3]}))).await;
    assert_eq!(s, 200, "{q}");
    let (s, pr) = t.call(M::POST, &format!("/runs/{id2}/propose"), Some(&cbr2), None).await;
    assert_eq!((s, pr["status"].as_str()), (202, Some("held")), "{pr}");
    assert!(pr["reasons"].as_str().unwrap_or_default().contains("delete"), "{pr}");
    assert_eq!(main(3).await.as_deref(), Some("paid"), "held: nothing merged");
    // a run can't approve itself, nor an agent
    assert_eq!(t.call(M::POST, &format!("/runs/{id2}/approve"), Some(&cbr2), None).await.0, 403);
    assert_eq!(t.call(M::POST, &format!("/runs/{id2}/approve"), Some(&cba), None).await.0, 403);
    // the webhook heard it, signed
    wait_for("run.held at the webhook", || got.lock().unwrap().iter().any(|(_, b)| b.contains("\"run.held\""))).await;
    let (h, b) = got.lock().unwrap().iter().find(|(_, b)| b.contains("\"run.held\"")).cloned().unwrap();
    let sig = h.get("forkbase-signature").unwrap().to_str().unwrap().to_string();
    let ts: i64 = sig.split(',').next().unwrap().trim_start_matches("t=").parse().unwrap();
    assert_eq!(sig, fb_agents::signature(&secret, ts, &b));
    // the approver's email holds the link
    let line = std::fs::read_to_string(&mail).unwrap();
    let sent: Value = serde_json::from_str(line.lines().last().unwrap()).unwrap();
    assert_eq!((sent["to"].as_str(), sent["kind"].as_str()), (Some("boss@example.com"), Some("approval")));
    let link = sent["link"].as_str().unwrap().to_string();
    let page = t.http.get(&link).send().await.unwrap();
    assert_eq!(page.status().as_u16(), 200);
    let html = page.text().await.unwrap();
    assert!(html.contains("Approve and merge") && html.contains("orders/3") && html.contains("remove order 3"), "{html}");
    let done = t.http.post(&link).form(&[("action", "approve")]).send().await.unwrap();
    assert_eq!(done.status().as_u16(), 200);
    assert!(done.text().await.unwrap().contains("Approved"));
    assert_eq!(main(3).await, None, "approved: the delete merged");
    let (_, g) = t.svc(M::GET, &format!("/runs/{id2}"), None).await;
    assert_eq!((g["status"].as_str(), g["decided_by"].as_str()), (Some("merged"), Some("link:boss@example.com")), "{g}");
    // the link is spent: nothing left to decide
    assert_eq!(t.http.post(&link).form(&[("action", "reject")]).send().await.unwrap().status().as_u16(), 409);
    assert_eq!(t.http.get(format!("{}/agents/v1/approvals/not.a.token", t.base)).send().await.unwrap().status().as_u16(), 403);
    // undone: the row is back
    let (s, u) = t.svc(M::POST, &format!("/runs/{id2}/undo"), None).await;
    assert_eq!((s, u["status"].as_str()), (200, Some("undone")), "{u}");
    assert_eq!(main(3).await.as_deref(), Some("paid"));

    // 3. a bulk change is held, then rejected: nothing changes
    let (s, run3) = t.call(M::POST, "/runs", Some(&cba), None).await;
    assert_eq!(s, 201, "{run3}");
    let id3 = run3["id"].as_str().unwrap().to_string();
    let w = world(run3["database_url"].as_str().unwrap()).await;
    assert_eq!(w.execute("update orders set total = total + 1", &[]).await.unwrap(), 3);
    drop(w);
    let (s, _) = t.call(M::POST, &format!("/runs/{id3}/propose"), Some(&cba), None).await;
    assert_eq!(s, 202);
    let (s, rj) = t.svc(M::POST, &format!("/runs/{id3}/reject"), Some(json!({"reason": "too broad"}))).await;
    assert_eq!((s, rj["status"].as_str()), (200, Some("rejected")), "{rj}");
    let c = db.conn().await.unwrap();
    let total: i64 = c.query_one("select sum(total)::bigint from public.orders", &[]).await.unwrap().get(0);
    assert_eq!(total, 60);
    assert_eq!(t.svc(M::POST, &format!("/runs/{id3}/approve"), None).await.0, 409);

    // who may see what: another agent sees none of fixer's runs; a run only itself
    let (_, other) = t.svc(M::POST, "/agents", Some(json!({"name": "other"}))).await;
    let other = other["token"].as_str().unwrap().to_string();
    assert_eq!(t.call(M::GET, &format!("/runs/{id1}"), Some(&other), None).await.0, 404);
    assert_eq!(t.call(M::GET, &format!("/runs/{id1}"), Some(&cbr2), None).await.0, 404);
    assert_eq!(t.call(M::POST, "/runs", Some(&cbr2), None).await.0, 403);
    assert_eq!(t.call(M::GET, "/runs", Some("fba_nope"), None).await.0, 401);
    let (_, mine) = t.call(M::GET, "/runs", Some(&cba), None).await;
    assert_eq!(mine["runs"].as_array().unwrap().len(), 3);
    let (_, theirs) = t.call(M::GET, "/runs", Some(&other), None).await;
    assert_eq!(theirs["runs"].as_array().unwrap().len(), 0);
    // its policy is the default one: a delete is held
    let (_, run4) = t.call(M::POST, "/runs", Some(&other), None).await;
    let id4 = run4["id"].as_str().unwrap().to_string();
    assert_eq!(run4["policy"], "forkbase_default");

    if mode == DbMode::Chronos {
        // Forkbase's own tables read masked, and a change to them is never approved
        let person = t
            .http
            .post(format!("{}/auth/v1/signup", t.base))
            .header("apikey", &r.keys.anon)
            .json(&json!({"email": "pat@example.com", "password": "correct horse"}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16();
        assert_eq!(person, 201);
        // a world forked once the person is there
        assert_eq!(t.call(M::POST, &format!("/runs/{id4}/discard"), Some(&other), None).await.0, 200);
        let (s, run4) = t.call(M::POST, "/runs", Some(&other), None).await;
        assert_eq!(s, 201, "{run4}");
        let id4 = run4["id"].as_str().unwrap().to_string();
        let w = world(run4["database_url"].as_str().unwrap()).await;
        let emails = w.query("select email from auth.users", &[]).await.unwrap();
        assert!(!emails.is_empty() && emails.iter().all(|r| r.get::<_, Option<String>>(0).is_none()), "masked");
        w.batch_execute("update auth.users set app_metadata = '{\"admin\": true}'").await.unwrap();
        drop(w);
        // the engine refuses the agent's merge outright: it changed rows it reads masked
        let (s, pr) = t.call(M::POST, &format!("/runs/{id4}/propose"), Some(&other), None).await;
        assert_eq!(s, 403, "{pr}");
        assert!(pr["message"].as_str().unwrap().contains("auth.users"), "{pr}");
        let (_, g) = t.svc(M::GET, &format!("/runs/{id4}"), None).await;
        assert_eq!(g["status"], "open", "{g}");
        assert_eq!(t.svc(M::POST, &format!("/runs/{id4}/reject"), None).await.0, 200);
        let meta: String = c.query_one("select app_metadata from auth.users", &[]).await.unwrap().get(0);
        assert!(!meta.contains("admin"), "{meta}");
    } else {
        let (s, d) = t.call(M::POST, &format!("/runs/{id4}/discard"), Some(&other), None).await;
        assert_eq!((s, d["status"].as_str()), (200, Some("discarded")), "{d}");
        // a table made later: the next run attaches again and works on it
        c.batch_execute("create table public.notes (id int primary key, body text); insert into public.notes values (1, 'hi')")
            .await
            .unwrap();
        let (s, run5) = t.call(M::POST, "/runs", Some(&other), None).await;
        assert_eq!(s, 201, "{run5}");
        let id5 = run5["id"].as_str().unwrap().to_string();
        let cbr5 = run5["token"].as_str().unwrap();
        let (s, q) = t.call(M::POST, &format!("/runs/{id5}/sql"), Some(cbr5), Some(json!({"sql": "update notes set body = 'hello'"}))).await;
        assert_eq!(s, 200, "{q}");
        let (s, pr) = t.call(M::POST, &format!("/runs/{id5}/propose"), Some(cbr5), None).await;
        assert_eq!((s, pr["status"].as_str()), (200, Some("merged")), "{pr}");
        let body: String = c.query_one("select body from public.notes where id = 1", &[]).await.unwrap().get(0);
        assert_eq!(body, "hello");
        // a merge from before the attach can't be undone now
        let (s, u) = t.svc(M::POST, &format!("/runs/{id1}/undo"), None).await;
        assert_eq!((s, u["code"].as_str()), (409, Some("reattached")), "{u}");
    }

    // the events, in order
    let (s, ev) = t.svc(M::GET, &format!("/events?run={id2}"), None).await;
    assert_eq!(s, 200);
    let kinds: Vec<&str> = ev["events"].as_array().unwrap().iter().filter_map(|e| e["type"].as_str()).collect();
    assert_eq!(kinds, ["run.created", "run.held", "run.merged", "run.undone"]);

    // events made in one millisecond: paged by (created_at, id), none skipped or repeated
    let c = db.conn().await.unwrap();
    for i in 0..5 {
        c.execute(
            "insert into agents.events (id, type, run_id, payload, created_at) values ($1, 'test.tie', 'run_tie', '{}', 1000)",
            &[&format!("evt_tie_{i}")],
        )
        .await
        .unwrap();
    }
    let (mut seen, mut after) = (vec![], String::new());
    for _ in 0..10 {
        let (s, ev) = t.svc(M::GET, &format!("/events?run=run_tie&limit=2&after={after}"), None).await;
        assert_eq!(s, 200, "{ev}");
        let page = ev["events"].as_array().unwrap().clone();
        if page.is_empty() {
            assert_eq!(ev["next"].as_str(), Some(after.as_str()), "an empty page keeps the cursor: {ev}");
            break;
        }
        seen.extend(page.iter().map(|e| e["id"].as_str().unwrap().to_string()));
        after = ev["next"].as_str().unwrap().to_string();
    }
    assert_eq!(seen, (0..5).map(|i| format!("evt_tie_{i}")).collect::<Vec<_>>());
    // a bare time, as older clients send: after that whole millisecond
    let (_, ev) = t.svc(M::GET, "/events?run=run_tie&after=999", None).await;
    assert_eq!(ev["events"].as_array().unwrap().len(), 5, "{ev}");
    let (_, ev) = t.svc(M::GET, "/events?run=run_tie&after=1000", None).await;
    assert_eq!(ev["events"].as_array().unwrap().len(), 0, "{ev}");
    let (s, _) = t.svc(M::GET, "/events?after=soon", None).await;
    assert_eq!(s, 400);
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_on_chronos() {
    flow(DbMode::Chronos).await;
}
