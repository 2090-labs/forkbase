//! People's own accounts (`/gateway/v1/accounts`) end to end in both database modes, against a stand-in OAuth 2
//! server (authorize, token, refresh, userinfo, revoke): a link's consent URL with PKCE and a sealed state; the
//! callback keeps the account with the scopes the provider granted and sends the person back; a state works once and a
//! changed one is refused; scopes beyond the app's and redirects off the allowlist are refused; a person sees and
//! manages only their own accounts; a token that expires is refreshed once by many callers at the same time; a refused
//! refresh marks the account `needs_relink` (with its event), and linking again fixes it; unlink revokes at the
//! provider; deleting a person deletes their accounts; no response ever holds a token or the app's secret.

use crate::common::*;
use axum::body::Bytes;
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CLIENT_SECRET: &str = "stub-client-SECRET-7777";
const SITE: &str = "http://app.test";
const BACK: &str = "http://app.test/settings/accounts";

/// The stand-in OAuth server's state.
#[derive(Default)]
struct Stub {
    /// code: (code_challenge, scope asked, redirect_uri)
    codes: HashMap<String, (String, String, String)>,
    /// access token: its expiry (Unix s)
    access: HashMap<String, i64>,
    refresh: Vec<String>,
    revoked: Vec<String>,
    n: u64,
    refreshes: u32,
    refuse_refresh: bool,
    /// the expires_in of a token a code gets (refreshed ones get an hour)
    code_expires_in: i64,
    /// every token handed out: none may show up in Forkbase's answers
    issued: Vec<String>,
}

fn now_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

fn form(b: &Bytes) -> HashMap<String, String> {
    url::form_urlencoded::parse(b).into_owned().collect()
}

async fn stub() -> (String, Arc<Mutex<Stub>>) {
    let state: Arc<Mutex<Stub>> = Arc::new(Mutex::new(Stub { code_expires_in: 3600, ..Default::default() }));
    let (s1, s2, s3, s4) = (state.clone(), state.clone(), state.clone(), state.clone());
    let app = axum::Router::new()
        .route(
            "/authorize",
            axum::routing::get(move |Query(q): Query<HashMap<String, String>>| {
                let st = s1.clone();
                async move {
                    assert_eq!(q.get("response_type").map(String::as_str), Some("code"));
                    assert_eq!(q.get("client_id").map(String::as_str), Some("stub-client"));
                    assert_eq!(q.get("code_challenge_method").map(String::as_str), Some("S256"));
                    let mut s = st.lock().unwrap();
                    s.n += 1;
                    let code = format!("code-{}", s.n);
                    let redirect = q["redirect_uri"].clone();
                    s.codes.insert(code.clone(), (q["code_challenge"].clone(), q.get("scope").cloned().unwrap_or_default(), redirect.clone()));
                    let mut to = url::Url::parse(&redirect).unwrap();
                    to.query_pairs_mut().append_pair("code", &code).append_pair("state", &q["state"]);
                    (StatusCode::FOUND, [(axum::http::header::LOCATION, to.to_string())]).into_response()
                }
            }),
        )
        .route(
            "/token",
            axum::routing::post(move |b: Bytes| {
                let st = s2.clone();
                async move {
                    let f = form(&b);
                    if f.get("client_id").map(String::as_str) != Some("stub-client") || f.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET) {
                        return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "invalid_client" }))).into_response();
                    }
                    match f.get("grant_type").map(String::as_str) {
                        Some("authorization_code") => {
                            let mut s = st.lock().unwrap();
                            let Some((challenge, scope, redirect)) = s.codes.remove(f.get("code").map(String::as_str).unwrap_or_default()) else {
                                return (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant" }))).into_response();
                            };
                            let verifier = f.get("code_verifier").cloned().unwrap_or_default();
                            if fb_auth::keys::s256(&verifier) != challenge || f.get("redirect_uri") != Some(&redirect) {
                                return (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant" }))).into_response();
                            }
                            s.n += 1;
                            let (at, rt) = (format!("stubtok-at-{}", s.n), format!("stubtok-rt-{}", s.n));
                            let exp = s.code_expires_in;
                            s.access.insert(at.clone(), now_s() + exp);
                            s.refresh.push(rt.clone());
                            s.issued.extend([at.clone(), rt.clone()]);
                            // the server grants less than it was asked: never mail.send
                            let granted: Vec<&str> = scope.split(' ').filter(|w| *w != "mail.send").collect();
                            axum::Json(json!({ "access_token": at, "refresh_token": rt, "expires_in": exp, "token_type": "Bearer", "scope": granted.join(" ") }))
                                .into_response()
                        }
                        Some("refresh_token") => {
                            // slow, so callers at the same time overlap
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            let mut s = st.lock().unwrap();
                            let rt = f.get("refresh_token").cloned().unwrap_or_default();
                            if s.refuse_refresh || !s.refresh.contains(&rt) {
                                return (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "invalid_grant" }))).into_response();
                            }
                            s.refreshes += 1;
                            s.n += 1;
                            let at = format!("stubtok-at-{}", s.n);
                            s.access.insert(at.clone(), now_s() + 3600);
                            s.issued.push(at.clone());
                            axum::Json(json!({ "access_token": at, "expires_in": 3600, "token_type": "Bearer" })).into_response()
                        }
                        _ => (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "unsupported_grant_type" }))).into_response(),
                    }
                }
            }),
        )
        .route(
            "/userinfo",
            axum::routing::get(move |h: HeaderMap| {
                let st = s3.clone();
                async move {
                    let tok = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").to_string();
                    let s = st.lock().unwrap();
                    match s.access.get(&tok) {
                        Some(exp) if *exp > now_s() && !s.revoked.contains(&tok) => {
                            axum::Json(json!({ "sub": "acme-user-1", "email": "alice@acme.test" })).into_response()
                        }
                        _ => (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "invalid_token" }))).into_response(),
                    }
                }
            }),
        )
        .route(
            "/revoke",
            axum::routing::post(move |b: Bytes| {
                let st = s4.clone();
                async move {
                    let f = form(&b);
                    st.lock().unwrap().revoked.push(f.get("token").cloned().unwrap_or_default());
                    StatusCode::OK
                }
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), state)
}

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
    /// every answer Forkbase gave, for the redaction check
    seen: Mutex<Vec<String>>,
}

impl T {
    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", &self.anon).bearer_auth(key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        self.seen.lock().unwrap().push(t.clone());
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call(m, path, &self.service.clone(), body).await
    }
    async fn person(&self, email: &str) -> (String, String) {
        let res = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({ "email": email, "password": "correct horse" }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        let v: Value = res.json().await.unwrap();
        (v["access_token"].as_str().unwrap().to_string(), v["user"]["id"].as_str().unwrap().to_string())
    }
    /// A GET that isn't followed: its status and Location.
    async fn hop(&self, url: &str) -> (u16, String) {
        let res = self.http.get(url).send().await.unwrap();
        let s = res.status().as_u16();
        let loc = res.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        self.seen.lock().unwrap().push(format!("{loc} {}", res.text().await.unwrap_or_default()));
        (s, loc)
    }
    /// The whole link: the consent URL from Forkbase, the stand-in's redirect, the callback. Where the person lands.
    async fn link(&self, key: &str, body: Value) -> String {
        let (s, v) = self.call(M::POST, "/gateway/v1/accounts/link", key, Some(body)).await;
        assert_eq!(s, 200, "{v}");
        let (s, to_callback) = self.hop(v["url"].as_str().unwrap()).await;
        assert_eq!(s, 302);
        let (s, landing) = self.hop(&to_callback).await;
        assert_eq!(s, 303, "{landing}");
        landing
    }
    async fn events(&self, kind: &str) -> Vec<Value> {
        let (s, v) = self.svc(M::GET, "/agents/v1/events?limit=1000", None).await;
        assert_eq!(s, 200, "{v}");
        v["events"].as_array().unwrap().iter().filter(|e| e["type"] == kind).cloned().collect()
    }
}

fn query_of(u: &str) -> HashMap<String, String> {
    url::Url::parse(u).unwrap().query_pairs().into_owned().collect()
}

async fn flow(mode: DbMode) {
    let pg = match mode {
        DbMode::Postgres => match PgDb::make().await {
            Some(db) => Some(db),
            None => return,
        },
        DbMode::Chronos => None,
    };
    if !engine_here() {
        return;
    }
    let (oauth, st) = stub().await;
    let data = temp_dir("accounts");
    let toml = format!("[auth]\nsite_url = \"{SITE}\"\nredirect_urls = [\"{BACK}\"]\n");
    let cfg = config_with(mode, data.clone(), pg.as_ref().map(|p| p.url.clone()), Some(&toml), &[]);
    let r = forkbase::start(cfg).await.unwrap();
    let base = format!("http://{}", r.addr);
    let t = T {
        base: base.clone(),
        http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
        seen: Mutex::default(),
    };

    // the OAuth app: its fields checked, its secret never shown
    let (s, v) = t
        .svc(M::POST, "/gateway/v1/connections", Some(json!({ "name": "acme", "kind": "oauth2", "secret": { "client_secret": CLIENT_SECRET },
            "meta": { "client_id": "stub-client", "auth_url": format!("{oauth}/authorize"), "token_url": format!("{oauth}/token"),
                      "api_base_url": format!("{oauth}/api"), "userinfo_url": format!("{oauth}/userinfo"), "revoke_url": format!("{oauth}/revoke"),
                      "scopes": ["calendar", "mail.send"], "allow_private": true } })))
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["meta"]["scopes"], json!(["calendar", "mail.send"]));
    let (s, v) = t
        .svc(M::POST, "/gateway/v1/connections", Some(json!({ "name": "g", "kind": "oauth_google", "secret": { "client_secret": "x" },
            "meta": { "client_id": "c", "scopes": ["two words"] } })))
        .await;
    assert_eq!(s, 400, "a scope with a space: {v}");
    let (s, v) = t.svc(M::POST, "/gateway/v1/connections/acme/test", None).await;
    assert_eq!((s, v["ok"].as_bool()), (200, Some(true)), "{v}");
    let (s, v) = t.svc(M::GET, "/gateway/v1/connections", None).await;
    assert!(s == 200 && v["kinds"].as_array().unwrap().iter().any(|k| k == "oauth_github"), "{v}");

    let (alice, alice_id) = t.person("alice@acme.test").await;
    let (bob, bob_id) = t.person("bob@acme.test").await;

    // refusals before anything is linked
    let link = |scopes: Value| json!({ "provider": "acme", "scopes": scopes, "redirect_to": BACK });
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &alice, Some(link(json!(["calendar", "admin"])))).await;
    assert_eq!((s, v["allowed"].clone()), (400, json!(["calendar", "mail.send"])), "a scope beyond the app's: {v}");
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &alice, Some(json!({ "provider": "acme", "redirect_to": "http://evil.test/x" }))).await;
    assert_eq!(s, 400, "a redirect off the allowlist: {v}");
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &alice, Some(json!({ "provider": "acme", "user_id": bob_id }))).await;
    assert_eq!(s, 403, "a person links only for themselves: {v}");
    let (s, v) = t.svc(M::POST, "/gateway/v1/accounts/link", Some(json!({ "provider": "acme" }))).await;
    assert_eq!(s, 400, "the service key names the person: {v}");
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &t.anon.clone(), Some(json!({ "provider": "acme" }))).await;
    assert_eq!(s, 401, "the anon key isn't a person: {v}");
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &alice, Some(json!({ "provider": "nope" }))).await;
    assert_eq!(s, 404, "{v}");

    // the consent URL: PKCE, a sealed state, the callback on this server
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &alice, Some(link(json!(["calendar", "mail.send"])))).await;
    assert_eq!(s, 200, "{v}");
    let q = query_of(v["url"].as_str().unwrap());
    assert_eq!(q["redirect_uri"], format!("{base}/gateway/v1/accounts/callback"));
    assert_eq!(q["scope"], "calendar mail.send");
    assert!(q["state"].len() > 100 && !q["state"].contains("alice"), "the state is sealed: {}", q["state"]);
    let (s, to_callback) = t.hop(v["url"].as_str().unwrap()).await;
    assert_eq!(s, 302);
    // a changed state is refused outright
    let mut bad = url::Url::parse(&to_callback).unwrap();
    let pairs: Vec<(String, String)> = bad.query_pairs().into_owned().collect();
    bad.query_pairs_mut().clear();
    for (k, v) in &pairs {
        bad.query_pairs_mut().append_pair(k, &if k == "state" { format!("x{v}") } else { v.clone() });
    }
    assert_eq!(t.hop(bad.as_str()).await.0, 400);
    let (s, landing) = t.hop(&to_callback).await;
    assert_eq!(s, 303);
    let back = query_of(&landing);
    assert!(landing.starts_with(BACK) && back.contains_key("account") && back["provider"] == "acme", "{landing}");
    let account = back["account"].clone();
    // the same state again: refused, back on the app's page
    let (s, again) = t.hop(&to_callback).await;
    assert_eq!((s, query_of(&again).get("error").cloned()), (303, Some("state_used".to_string())), "{again}");

    // what the person and the service key see: the granted scopes, never a token
    let (s, v) = t.call(M::GET, "/gateway/v1/accounts", &alice, None).await;
    assert_eq!(s, 200, "{v}");
    let list = v["accounts"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{v}");
    let a = &list[0];
    assert_eq!((a["id"].as_str(), a["account"].as_str(), a["status"].as_str()), (Some(account.as_str()), Some("alice@acme.test"), Some("ok")));
    assert_eq!((a["scopes"].clone(), a["kind"].as_str(), a["user_id"].as_str()), (json!(["calendar"]), Some("oauth2"), Some(alice_id.as_str())), "granted, not asked: {a}");
    let linked = t.events("account.linked").await;
    assert_eq!((linked.len(), linked[0]["data"]["id"].as_str()), (1, Some(account.as_str())), "{linked:?}");
    let (s, v) = t.svc(M::GET, &format!("/gateway/v1/accounts?user_id={alice_id}"), None).await;
    assert_eq!((s, v["accounts"].as_array().map(Vec::len)), (200, Some(1)), "{v}");
    // bob can't see, test or unlink alice's account
    let (s, v) = t.call(M::GET, "/gateway/v1/accounts", &bob, None).await;
    assert_eq!((s, v["accounts"].as_array().map(Vec::len)), (200, Some(0)), "{v}");
    assert_eq!(t.call(M::GET, &format!("/gateway/v1/accounts?user_id={alice_id}"), &bob, None).await.0, 403);
    for (m, p) in [(M::GET, format!("/gateway/v1/accounts/{account}")), (M::POST, format!("/gateway/v1/accounts/{account}/test")), (M::DELETE, format!("/gateway/v1/accounts/{account}"))] {
        let (s, v) = t.call(m, &p, &bob, None).await;
        assert_eq!(s, 404, "{p}: {v}");
    }

    // a token good now: no refresh
    let (s, v) = t.call(M::POST, &format!("/gateway/v1/accounts/{account}/test"), &alice, None).await;
    assert_eq!((s, v["ok"].as_bool(), v["account"].as_str()), (200, Some(true), Some("alice@acme.test")), "{v}");
    assert_eq!(st.lock().unwrap().refreshes, 0);

    // a token about to expire: five callers at once, one refresh
    st.lock().unwrap().code_expires_in = 30;
    let landing = t.link(&alice, link(json!(["calendar"]))).await;
    assert_eq!(query_of(&landing)["account"], account, "the same account linked again keeps its id");
    let test_path = format!("/gateway/v1/accounts/{account}/test");
    let calls = (0..5).map(|_| t.call(M::POST, &test_path, &alice, None));
    for (s, v) in futures_util::future::join_all(calls).await {
        assert_eq!((s, v["ok"].as_bool()), (200, Some(true)), "{v}");
    }
    assert_eq!(st.lock().unwrap().refreshes, 1, "one caller refreshed, the others used its token");
    let (_, v) = t.call(M::POST, &format!("/gateway/v1/accounts/{account}/test"), &alice, None).await;
    assert_eq!((v["ok"].as_bool(), st.lock().unwrap().refreshes), (Some(true), 1), "the refreshed token is good for an hour: {v}");

    // a refused refresh: needs_relink, once, with its event; linking again fixes it
    let landing = t.link(&alice, link(json!(["calendar"]))).await;
    assert_eq!(query_of(&landing)["account"], account);
    st.lock().unwrap().refuse_refresh = true;
    for _ in 0..2 {
        let (s, v) = t.call(M::POST, &format!("/gateway/v1/accounts/{account}/test"), &alice, None).await;
        assert_eq!((s, v["ok"].as_bool(), v["code"].as_str()), (200, Some(false), Some("needs_relink")), "{v}");
    }
    let (_, v) = t.call(M::GET, &format!("/gateway/v1/accounts/{account}"), &alice, None).await;
    assert_eq!(v["status"], "needs_relink", "{v}");
    let relink = t.events("account.needs_relink").await;
    assert_eq!(relink.len(), 1, "{relink:?}");
    assert_eq!((relink[0]["data"]["user_id"].as_str(), relink[0]["data"]["provider"].as_str()), (Some(alice_id.as_str()), Some("acme")));
    {
        let mut s = st.lock().unwrap();
        s.refuse_refresh = false;
        s.code_expires_in = 3600;
    }
    t.link(&alice, link(json!(["calendar"]))).await;
    let (_, v) = t.call(M::POST, &format!("/gateway/v1/accounts/{account}/test"), &alice, None).await;
    assert_eq!(v["ok"], true, "linked again: {v}");

    // the provider said no at consent: back on the app's page with its error, nothing kept
    let (s, v) = t.call(M::POST, "/gateway/v1/accounts/link", &bob, Some(link(json!(["calendar"])))).await;
    assert_eq!(s, 200);
    let state = query_of(v["url"].as_str().unwrap())["state"].clone();
    let mut denied = url::Url::parse(&format!("{base}/gateway/v1/accounts/callback")).unwrap();
    denied.query_pairs_mut().append_pair("error", "access_denied").append_pair("state", &state);
    let (s, to) = t.hop(denied.as_str()).await;
    assert_eq!((s, query_of(&to).get("error").map(String::as_str)), (303, Some("access_denied")), "{to}");
    assert_eq!(t.call(M::GET, "/gateway/v1/accounts", &bob, None).await.1["accounts"], json!([]));

    // unlink revokes the refresh token at the provider, then deletes
    let (s, v) = t.call(M::DELETE, &format!("/gateway/v1/accounts/{account}"), &alice, None).await;
    assert_eq!((s, v["revoked"].as_bool()), (200, Some(true)), "{v}");
    assert!(st.lock().unwrap().revoked.iter().any(|x| x.starts_with("stubtok-rt-")), "the refresh token was revoked");
    assert_eq!(t.call(M::GET, "/gateway/v1/accounts", &alice, None).await.1["accounts"], json!([]));
    assert_eq!(t.events("account.unlinked").await.len(), 1);

    // deleting a person deletes their accounts
    let (s, v) = t.svc(M::POST, "/gateway/v1/accounts/link", Some(json!({ "provider": "acme", "user_id": bob_id, "redirect_to": BACK }))).await;
    assert_eq!(s, 200, "{v}");
    let (_, to_callback) = t.hop(v["url"].as_str().unwrap()).await;
    assert_eq!(t.hop(&to_callback).await.0, 303);
    assert_eq!(t.svc(M::GET, &format!("/gateway/v1/accounts?user_id={bob_id}"), None).await.1["accounts"].as_array().map(Vec::len), Some(1));
    let (s, v) = t.svc(M::DELETE, &format!("/auth/v1/admin/users/{bob_id}"), None).await;
    assert!(s == 200 || s == 204, "{s} {v}");
    assert_eq!(t.svc(M::GET, &format!("/gateway/v1/accounts?user_id={bob_id}"), None).await.1["accounts"], json!([]));

    // no answer held a token or the app's secret
    let issued = st.lock().unwrap().issued.clone();
    assert!(issued.len() >= 6, "{issued:?}");
    for text in t.seen.lock().unwrap().iter() {
        assert!(!text.contains(CLIENT_SECRET), "the app's secret in an answer: {text}");
        for tok in &issued {
            assert!(!text.contains(tok.as_str()), "a token in an answer: {text}");
        }
    }
    r.stop().await;
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accounts_on_postgres() {
    flow(DbMode::Postgres).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accounts_on_chronos() {
    flow(DbMode::Chronos).await;
}
