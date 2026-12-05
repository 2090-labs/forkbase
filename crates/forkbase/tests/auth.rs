//! Auth (`/auth/v1`) end to end, the same flow in both database modes: sign-up, sign-in, refresh rotation and reuse,
//! emailed verification, sign-in links and codes (PKCE), password reset, admin, sign-out, key rotation, throttling,
//! CORS, and Google sign-in against a stand-in provider.


use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use fb_core::DbMode;
use crate::common::*;
use reqwest::header::LOCATION;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

const SITE: &str = "http://app.test:3000";

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
    mail: PathBuf,
}

impl T {
    fn url(&self, p: &str) -> String {
        format!("{}/auth/v1{p}", self.base)
    }

    async fn call(&self, method: reqwest::Method, p: &str, key: Option<&str>, bearer: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method, self.url(p));
        if let Some(k) = key {
            r = r.header("apikey", k);
        }
        if let Some(b) = bearer {
            r = r.bearer_auth(b);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn post(&self, p: &str, body: Value) -> (u16, Value) {
        self.call(reqwest::Method::POST, p, Some(&self.anon), None, Some(body)).await
    }

    async fn admin(&self, method: reqwest::Method, p: &str, body: Option<Value>) -> (u16, Value) {
        self.call(method, p, Some(&self.service), None, body).await
    }

    async fn password(&self, email: &str, pw: &str) -> (u16, Value) {
        self.post("/token?grant_type=password", json!({"email": email, "password": pw})).await
    }

    /// The newest email of `kind` to `to`, waiting for it (some are sent after the answer).
    async fn mail(&self, to: &str, kind: &str, after: usize) -> Value {
        for _ in 0..100 {
            let text = std::fs::read_to_string(&self.mail).unwrap_or_default();
            let found: Vec<Value> = text
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter(|m| m["to"] == to && m["kind"] == kind)
                .collect();
            if found.len() > after {
                return found.last().unwrap().clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("no {kind} email to {to}");
    }

    fn mails(&self, to: &str, kind: &str) -> usize {
        let text = std::fs::read_to_string(&self.mail).unwrap_or_default();
        text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|m| m["to"] == to && m["kind"] == kind).count()
    }

    /// Presses the button of an emailed link's page: where it sends the browser.
    async fn press(&self, link: &str) -> String {
        let page = self.http.get(link).send().await.unwrap();
        assert_eq!(page.status().as_u16(), 200);
        let html = page.text().await.unwrap();
        assert!(html.contains("<form method=post"), "a page with a button, nothing spent: {html}");
        let token = url::Url::parse(link).unwrap().query_pairs().find(|(k, _)| k == "token").unwrap().1.to_string();
        let res = self.http.post(self.url("/verify")).form(&[("token", token.as_str())]).send().await.unwrap();
        if res.status().as_u16() != 303 {
            panic!("{}: {}", res.status(), res.text().await.unwrap());
        }
        res.headers()[LOCATION].to_str().unwrap().to_string()
    }
}

fn param(u: &str, k: &str) -> Option<String> {
    url::Url::parse(u).ok()?.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.to_string())
}

fn pkce() -> (String, String) {
    let verifier = fb_core::token("v");
    let challenge = fb_auth::keys::s256(&verifier);
    (verifier, challenge)
}

/// A stand-in for Google: `/token` takes any code, `/userinfo` says who it is.
async fn fake_google(email: &'static str) -> SocketAddr {
    let app = Router::new()
        .route("/token", post(|| async { Json(json!({"access_token": "g-token", "token_type": "Bearer"})) }))
        .route(
            "/userinfo",
            get(move || async move { Json(json!({"sub": "g-123", "email": email, "email_verified": true, "name": "Gail"})) }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn toml(google: SocketAddr) -> String {
    format!(
        "[auth]\nsite_url = \"{SITE}\"\nredirect_urls = [\"http://app.test:3000/callback\"]\n\n\
         [auth.email]\nmode = \"file\"\nfile = \"mail.jsonl\"\n\n\
         [auth.google]\nclient_id = \"gid\"\nclient_secret = \"gsecret\"\nauth_url = \"http://{google}/auth\"\n\
         token_url = \"http://{google}/token\"\napi_url = \"http://{google}/userinfo\"\n"
    )
}

async fn start(mode: DbMode, url: Option<String>, data: &Path) -> (forkbase::Running, T) {
    let google = fake_google("gail@example.com").await;
    let cfg = config_with(mode, data.to_path_buf(), url, Some(&toml(google)), &[]);
    let r = forkbase::start(cfg).await.expect("started");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(forkbase::api_keys_path(data)).unwrap()).unwrap();
    assert_eq!(written["anon"].as_str(), Some(r.keys.anon.as_str()), "api-keys.json holds the keys");
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let t = T {
        base: format!("http://{}", r.addr),
        http,
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
        mail: data.join("mail.jsonl"),
    };
    (r, t)
}

async fn flow(t: &T) {
    use reqwest::Method as M;

    // ---- keys ----
    let (s, _) = t.call(M::GET, "/settings", None, None, None).await;
    assert_eq!(s, 401, "every call carries an API key");
    let (s, _) = t.call(M::GET, "/settings", Some("not-a-key"), None, None).await;
    assert_eq!(s, 401);
    let (s, set) = t.call(M::GET, "/settings", Some(&t.anon), None, None).await;
    assert_eq!(s, 200, "{set}");
    assert_eq!(set["providers"], json!(["google"]));
    let (s, jwks) = t.call(M::GET, "/.well-known/jwks.json", None, None, None).await;
    assert_eq!(s, 200);
    assert_eq!(jwks["keys"].as_array().unwrap().len(), 1);
    let head: Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(t.anon.split('.').next().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(head["kid"], jwks["keys"][0]["kid"], "the anon key is signed by the published key");

    // ---- sign-up and sign-in ----
    let (s, b) = t.post("/signup", json!({"email": "Ann@Example.com", "password": "short"})).await;
    assert_eq!(s, 400, "{b}");
    let (s, up) = t.post("/signup", json!({"email": "Ann@Example.com", "password": "correct horse", "name": "Ann", "data": {"plan": "free"}})).await;
    assert_eq!(s, 201, "{up}");
    assert_eq!(up["user"]["email"], "ann@example.com");
    assert_eq!(up["user"]["user_metadata"]["plan"], "free");
    assert_eq!(up["verification_sent"], true);
    let ann = up["user"]["id"].as_str().unwrap().to_string();
    let (s, _) = t.post("/signup", json!({"email": "ann@example.com", "password": "another one"})).await;
    assert_eq!(s, 409, "one account per address");

    let access = up["access_token"].as_str().unwrap();
    let (s, me) = t.call(M::GET, "/user", Some(&t.anon), Some(access), None).await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["id"], ann.as_str());
    assert_eq!(me["email_verified"], false);
    let (s, _) = t.call(M::GET, "/user", Some(&t.anon), None, None).await;
    assert_eq!(s, 401, "the anon key alone is no one");

    let (s, b) = t.password("ann@example.com", "wrong horse").await;
    assert_eq!((s, b["error"].as_str()), (400, Some("invalid_credentials")));
    let (s, b) = t.password("nobody@example.com", "wrong horse").await;
    assert_eq!((s, b["error"].as_str()), (400, Some("invalid_credentials")), "no account: the same answer");
    let (s, signin) = t.password("ann@example.com", "correct horse").await;
    assert_eq!(s, 200, "{signin}");

    // ---- refresh: rotation, and a copied token ends the session ----
    let rt1 = signin["refresh_token"].as_str().unwrap().to_string();
    let (s, r2) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": rt1})).await;
    assert_eq!(s, 200, "{r2}");
    let rt2 = r2["refresh_token"].as_str().unwrap().to_string();
    assert_ne!(rt1, rt2);
    let (s, _) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": rt1})).await;
    assert_eq!(s, 400, "a spent refresh token is refused");
    let (s, _) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": rt2})).await;
    assert_eq!(s, 400, "and its session ended: the newer one is dead too");
    let (s, _) = t.call(M::GET, "/user", Some(&t.anon), Some(r2["access_token"].as_str().unwrap()), None).await;
    assert_eq!(s, 401, "the ended session's access token no longer reads /user");

    // ---- verify the address by the emailed link ----
    let v = t.mail("ann@example.com", "verify", 0).await;
    let to = t.press(v["link"].as_str().unwrap()).await;
    assert!(to.starts_with(SITE), "{to}");
    assert_eq!(param(&to, "verified").as_deref(), Some("true"));
    let again = t.http.post(t.url("/verify")).form(&[("token", param(v["link"].as_str().unwrap(), "token").unwrap().as_str())]).send().await.unwrap();
    assert!(again.text().await.unwrap().contains("used already"), "a link works once");
    let (_, u) = t.admin(M::GET, &format!("/admin/users/{ann}"), None).await;
    assert!(u["email_verified_at"].is_string(), "{u}");

    // ---- an emailed six-digit code signs in (and makes the account) ----
    let (_, ch) = pkce();
    let (s, b) = t.post("/otp", json!({"email": "bob@example.com"})).await;
    assert_eq!(s, 400, "a sign-in email needs a code_challenge: {b}");
    let (s, _) = t.post("/otp", json!({"email": "bob@example.com", "code_challenge": ch})).await;
    assert_eq!(s, 202);
    let m = t.mail("bob@example.com", "magic", 0).await;
    let code = m["code"].as_str().unwrap();
    let wrong = if code == "000000" { "111111" } else { "000000" };
    let (s, _) = t.post("/token?grant_type=email_code", json!({"email": "bob@example.com", "code": wrong})).await;
    assert_eq!(s, 400);
    let (s, bob) = t.post("/token?grant_type=email_code", json!({"email": "bob@example.com", "code": code})).await;
    assert_eq!(s, 200, "{bob}");
    assert_eq!(bob["user"]["email_verified"], true, "reading the email proves the address");
    let (s, _) = t.post("/token?grant_type=email_code", json!({"email": "bob@example.com", "code": code})).await;
    assert_eq!(s, 400, "a code works once");

    // ---- an emailed link signs in on the page that asked, by PKCE ----
    let (verifier, ch) = pkce();
    let (s, _) = t.post("/otp", json!({"email": "bob@example.com", "code_challenge": ch, "redirect_to": "http://app.test:3000/callback"})).await;
    assert_eq!(s, 202);
    let m = t.mail("bob@example.com", "magic", 1).await;
    let to = t.press(m["link"].as_str().unwrap()).await;
    assert!(to.starts_with("http://app.test:3000/callback?"), "{to}");
    let code = param(&to, "code").unwrap();
    let (s, _) = t.post("/token?grant_type=pkce", json!({"auth_code": code, "code_verifier": "someone else's"})).await;
    assert_eq!(s, 400, "a code without its verifier is useless");
    let (verifier2, ch2) = pkce();
    let (_, _) = t.post("/otp", json!({"email": "bob@example.com", "code_challenge": ch2})).await;
    let m2 = t.mail("bob@example.com", "magic", 2).await;
    let code2 = param(&t.press(m2["link"].as_str().unwrap()).await, "code").unwrap();
    let (s, b) = t.post("/token?grant_type=pkce", json!({"auth_code": code2, "code_verifier": verifier2})).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["user"]["email"], "bob@example.com");
    let _ = verifier;
    let (s, _) = t.post("/otp", json!({"email": "bob@example.com", "code_challenge": ch, "redirect_to": "http://evil.test/"})).await;
    assert_eq!(s, 400, "only allowed pages");

    // ---- forgotten password ----
    let (s, _) = t.post("/recover", json!({"email": "ann@example.com"})).await;
    assert_eq!(s, 202);
    let (s, _) = t.post("/recover", json!({"email": "nobody@example.com"})).await;
    assert_eq!(s, 202, "the same answer for an address with no account");
    let r = t.mail("ann@example.com", "reset", 0).await;
    let link = r["link"].as_str().unwrap();
    assert!(link.starts_with(SITE) && link.contains("type=recovery"), "{link}");
    let token = param(link, "token").unwrap();
    let (s, b) = t.post("/reset", json!({"token": token, "password": "battery staple"})).await;
    assert_eq!(s, 200, "{b}");
    let (s, _) = t.post("/reset", json!({"token": token, "password": "another staple"})).await;
    assert_eq!(s, 401, "a reset link works once");
    assert_eq!(t.password("ann@example.com", "correct horse").await.0, 400);
    let (s, signin) = t.password("ann@example.com", "battery staple").await;
    assert_eq!(s, 200);

    // ---- the person changes their own details ----
    let access = signin["access_token"].as_str().unwrap();
    let (s, me) = t.call(M::PUT, "/user", Some(&t.anon), Some(access), Some(json!({"name": "Ann B", "data": {"plan": null, "theme": "dark"}}))).await;
    assert_eq!(s, 200, "{me}");
    assert_eq!(me["name"], "Ann B");
    assert_eq!(me["user_metadata"], json!({"theme": "dark"}));

    // ---- sign-out everywhere ----
    let (_, other) = t.password("ann@example.com", "battery staple").await;
    let (s, _) = t.call(M::POST, "/logout?scope=global", Some(&t.anon), Some(access), None).await;
    assert_eq!(s, 204);
    let (s, _) = t.call(M::GET, "/user", Some(&t.anon), Some(other["access_token"].as_str().unwrap()), None).await;
    assert_eq!(s, 401, "every session ended");
    let (s, _) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": other["refresh_token"]})).await;
    assert_eq!(s, 400);

    // ---- admin ----
    let (s, _) = t.call(M::GET, "/admin/users", Some(&t.anon), None, None).await;
    assert_eq!(s, 403, "the anon key can't administer");
    let (s, _) = t.call(M::GET, "/admin/users", Some(&t.anon), Some(access), None).await;
    assert!(s == 401 || s == 403, "nor can a person");
    let (s, list) = t.admin(M::GET, "/admin/users?q=example", None).await;
    assert_eq!(s, 200, "{list}");
    assert_eq!(list["total"], 2);
    let (s, carol) = t.admin(M::POST, "/admin/users", Some(json!({"email": "carol@example.com", "password": "carol's pass", "email_confirm": true, "app_metadata": {"team": "red"}}))).await;
    assert_eq!(s, 201, "{carol}");
    assert_eq!(carol["app_metadata"]["team"], "red");
    let cid = carol["id"].as_str().unwrap().to_string();
    let (s, cs) = t.password("carol@example.com", "carol's pass").await;
    assert_eq!(s, 200);
    let claims: Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(cs["access_token"].as_str().unwrap().split('.').nth(1).unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!((claims["role"].as_str(), claims["app_metadata"]["team"].as_str()), (Some("authenticated"), Some("red")));
    // a new address voids the links mailed to the old one
    assert_eq!(t.post("/recover", json!({"email": "carol@example.com"})).await.0, 202);
    let old_link = t.mail("carol@example.com", "reset", 0).await;
    let old_token = param(old_link["link"].as_str().unwrap(), "token").unwrap();
    let (s, b) = t.admin(M::PUT, &format!("/admin/users/{cid}"), Some(json!({"email": "carol2@example.com", "email_confirm": true}))).await;
    assert_eq!(s, 200, "{b}");
    let (s, _) = t.post("/reset", json!({"token": old_token, "password": "the old mailbox's"})).await;
    assert_eq!(s, 401, "a reset link sent to the old address is void");
    assert_eq!(t.password("carol2@example.com", "carol's pass").await.0, 200);
    let (s, _) = t.admin(M::PUT, &format!("/admin/users/{cid}"), Some(json!({"disabled": true}))).await;
    assert_eq!(s, 200);
    assert_eq!(t.password("carol2@example.com", "carol's pass").await.0, 403, "disabled");
    let (s, _) = t.call(M::GET, "/user", Some(&t.anon), Some(cs["access_token"].as_str().unwrap()), None).await;
    assert_eq!(s, 401, "disabling ended their sessions");
    let (s, ev) = t.admin(M::GET, &format!("/admin/events?user_id={cid}"), None).await;
    assert_eq!(s, 200);
    assert!(ev["events"].as_array().unwrap().iter().any(|e| e["kind"] == "admin_updated"), "{ev}");
    let (s, _) = t.admin(M::DELETE, &format!("/admin/users/{cid}"), None).await;
    assert_eq!(s, 204);
    assert_eq!(t.admin(M::GET, &format!("/admin/users/{cid}"), None).await.0, 404);

    // ---- an invitation sets a password ----
    let (s, dan) = t.admin(M::POST, "/admin/invite", Some(json!({"email": "dan@example.com"}))).await;
    assert_eq!(s, 201, "{dan}");
    let inv = t.mail("dan@example.com", "invite", 0).await;
    let token = param(inv["link"].as_str().unwrap(), "token").unwrap();
    assert_eq!(t.post("/reset", json!({"token": token, "password": "dan's own pass"})).await.0, 200);
    assert_eq!(t.password("dan@example.com", "dan's own pass").await.0, 200);

    // ---- Google ----
    // someone signs up with Gail's address first, without proving it
    let (s, squat) = t.post("/signup", json!({"email": "gail@example.com", "password": "squatter pass"})).await;
    assert_eq!(s, 201, "{squat}");
    let squat_rt = squat["refresh_token"].as_str().expect("a session").to_string();
    let (_, ch) = pkce();
    let res = t.http.get(t.url(&format!("/authorize?provider=google&code_challenge={ch}"))).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 303);
    let to = res.headers()[LOCATION].to_str().unwrap().to_string();
    assert!(to.contains("/auth?") && to.contains("client_id=gid"), "{to}");
    let state = param(&to, "state").unwrap();
    let (gv, gch) = pkce();
    let _ = gch;
    let back = t.http.get(t.url(&format!("/callback/google?state={state}&code=anything"))).send().await.unwrap();
    assert_eq!(back.status().as_u16(), 303);
    let to = back.headers()[LOCATION].to_str().unwrap().to_string();
    assert!(to.starts_with(SITE), "{to}");
    let code = param(&to, "code").expect(&to);
    let (s, _) = t.post("/token?grant_type=pkce", json!({"auth_code": code, "code_verifier": gv})).await;
    assert_eq!(s, 400, "not the verifier this sign-in began with");
    // the real one: start again and keep the verifier
    let (v3, ch3) = pkce();
    let res = t.http.get(t.url(&format!("/authorize?provider=google&code_challenge={ch3}"))).send().await.unwrap();
    let state = param(res.headers()[LOCATION].to_str().unwrap(), "state").unwrap();
    let back = t.http.get(t.url(&format!("/callback/google?state={state}&code=anything"))).send().await.unwrap();
    let code = param(back.headers()[LOCATION].to_str().unwrap(), "code").unwrap();
    let (s, g) = t.post("/token?grant_type=pkce", json!({"auth_code": code, "code_verifier": v3})).await;
    assert_eq!(s, 200, "{g}");
    assert_eq!(g["user"]["email"], "gail@example.com");
    assert_eq!(g["user"]["email_verified"], true);
    assert_eq!(g["user"]["id"], squat["user"]["id"], "Google proved the address: the account is Gail's");
    assert_eq!(t.password("gail@example.com", "squatter pass").await.0, 400, "the unproven password is gone");
    let (s, _) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": squat_rt})).await;
    assert_eq!(s, 400, "and so are the squatter's sessions");
    let back = t.http.get(t.url(&format!("/callback/google?state={state}&code=anything"))).send().await.unwrap();
    assert!(back.text().await.unwrap().contains("expired"), "a sign-in's state works once");

    // ---- CORS ----
    let pre = t
        .http
        .request(reqwest::Method::OPTIONS, t.url("/token"))
        .header("origin", SITE)
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(pre.status().as_u16(), 204);
    assert_eq!(pre.headers()["access-control-allow-origin"], SITE);
    let pre = t
        .http
        .request(reqwest::Method::OPTIONS, t.url("/token"))
        .header("origin", "http://evil.test")
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(pre.status().as_u16(), 403);

    // ---- emails to one address are capped ----
    let before = t.mails("erin@example.com", "magic");
    for _ in 0..7 {
        let (_, ch) = pkce();
        t.post("/otp", json!({"email": "erin@example.com", "code_challenge": ch})).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert_eq!(t.mails("erin@example.com", "magic") - before, 5, "at most 5 an hour");

    // ---- guessing is throttled ----
    let mut last = 0;
    for _ in 0..11 {
        last = t.password("frank@example.com", "guess guess").await.0;
    }
    assert_eq!(last, 429);

    // ---- key rotation: the old key verifies until retired ----
    let (s, keys) = t.admin(M::GET, "/admin/keys", None).await;
    assert_eq!(s, 200);
    let old = keys["keys"][0]["kid"].as_str().unwrap().to_string();
    let (s, rot) = t.admin(M::POST, "/admin/keys/rotate", None).await;
    assert_eq!(s, 200, "{rot}");
    assert_ne!(rot["anon"].as_str(), Some(t.anon.as_str()));
    assert_eq!(t.call(M::GET, "/settings", Some(&t.anon), None, None).await.0, 200, "the old anon key still works");
    assert_eq!(t.call(M::GET, "/settings", Some(rot["anon"].as_str().unwrap()), None, None).await.0, 200);
    let new_service = rot["service_role"].as_str().unwrap();
    let (s, _) = t.call(M::POST, &format!("/admin/keys/{}/retire", rot["kid"].as_str().unwrap()), Some(new_service), None, None).await;
    assert_eq!(s, 400, "the signing key can't be retired");
    let (s, _) = t.call(M::POST, &format!("/admin/keys/{old}/retire"), Some(new_service), None, None).await;
    assert_eq!(s, 204);
    assert_eq!(t.call(M::GET, "/settings", Some(&t.anon), None, None).await.0, 401, "the old anon key is dead");
}

/// Session lifetimes, changed from the dashboard's settings and taking effect on sessions already open: by default a
/// session never expires; a lifetime ends it (and caps its access tokens) however often it is refreshed; an inactivity
/// timeout ends one left unrefreshed; and going back to "never" lifts the limit from open sessions.
async fn sessions(t: &T) {
    use reqwest::Method as M;
    use std::time::Duration;
    let sleep = |ms| tokio::time::sleep(Duration::from_millis(ms));
    let refresh = |rt: String| async move { t.post("/token?grant_type=refresh_token", json!({"refresh_token": rt})).await };

    let (s, set) = t.admin(M::GET, "/admin/settings", None).await;
    assert_eq!(s, 200, "{set}");
    assert_eq!(set["settings"]["session_ttl_s"]["value"], 0, "sessions never expire by default");
    assert_eq!(set["settings"]["inactivity_ttl_s"]["value"], 0);
    assert_eq!(set["settings"]["access_ttl_s"]["value"], 3600);
    let (s, _) = t.admin(M::PATCH, "/admin/settings", Some(json!({"session_ttl_s": "soon"}))).await;
    assert_eq!(s, 400);

    let (s, up) = t.post("/signup", json!({"email": "sam@example.com", "password": "correct horse"})).await;
    assert_eq!(s, 201, "{up}");
    assert_eq!(up["expires_in"], 3600);
    let mut rt = up["refresh_token"].as_str().unwrap().to_string();
    // a never-expiring session refreshes as often as the app likes
    for _ in 0..3 {
        let (s, r) = refresh(rt).await;
        assert_eq!(s, 200, "{r}");
        rt = r["refresh_token"].as_str().unwrap().to_string();
    }

    // ---- a lifetime: the session ends on time, however recently refreshed ----
    let (s, b) = t.admin(M::PATCH, "/admin/settings", Some(json!({"session_ttl_s": 3}))).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["settings"]["session_ttl_s"]["value"], 3);
    let (s, a) = t.password("sam@example.com", "correct horse").await;
    assert_eq!(s, 200, "{a}");
    assert!(a["expires_in"].as_i64().unwrap() <= 3, "the access token ends with the session: {a}");
    let (s, a2) = refresh(a["refresh_token"].as_str().unwrap().to_string()).await;
    assert_eq!(s, 200, "within its lifetime: {a2}");
    let (s, kept) = t.password("sam@example.com", "correct horse").await;
    assert_eq!(s, 200);
    sleep(3200).await;
    let (s, b) = refresh(a2["refresh_token"].as_str().unwrap().to_string()).await;
    assert_eq!((s, b["error"].as_str()), (400, Some("session_expired")), "{b}");
    let (s, _) = refresh(rt.clone()).await;
    assert_eq!(s, 400, "older sessions are held to the lifetime in force too");

    // ---- back to never: an open session older than the old lifetime refreshes again ----
    let (s, b) = t.admin(M::PATCH, "/admin/settings", Some(json!({"session_ttl_s": "never"}))).await;
    assert_eq!((s, &b["settings"]["session_ttl_s"]["value"]), (200, &json!(0)), "{b}");
    let (s, r) = refresh(kept["refresh_token"].as_str().unwrap().to_string()).await;
    assert_eq!(s, 200, "never: the refresh token works until sign-out: {r}");
    assert_eq!(r["expires_in"], 3600);
    let (s, _) = t.call(M::POST, "/logout", Some(&t.anon), Some(r["access_token"].as_str().unwrap()), None).await;
    assert_eq!(s, 204);
    let (s, _) = refresh(r["refresh_token"].as_str().unwrap().to_string()).await;
    assert_eq!(s, 400, "until sign-out");

    // ---- an inactivity timeout: refreshing keeps a session alive, sitting idle ends it ----
    let (s, b) = t.admin(M::PATCH, "/admin/settings", Some(json!({"inactivity_ttl_s": 3}))).await;
    assert_eq!(s, 200, "{b}");
    let (s, i) = t.password("sam@example.com", "correct horse").await;
    assert_eq!(s, 200);
    let mut rt = i["refresh_token"].as_str().unwrap().to_string();
    for _ in 0..3 {
        sleep(1500).await;
        let (s, r) = refresh(rt).await;
        assert_eq!(s, 200, "used within the timeout: {r}");
        rt = r["refresh_token"].as_str().unwrap().to_string();
    }
    sleep(3200).await;
    let (s, b) = refresh(rt).await;
    assert_eq!((s, b["error"].as_str()), (400, Some("session_expired")), "{b}");

    // ---- back to the file's settings ----
    let (s, b) = t.admin(M::PATCH, "/admin/settings", Some(json!({"session_ttl_s": null, "inactivity_ttl_s": null}))).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["settings"]["inactivity_ttl_s"]["set"], false);
    let sam = up["user"]["id"].as_str().unwrap();
    let (s, _) = t.admin(M::DELETE, &format!("/admin/users/{sam}"), None).await;
    assert!(s == 200 || s == 204, "the next flow counts its own users");
}

#[tokio::test]
async fn auth_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("auth-pg");
    let (r, t) = start(DbMode::Postgres, Some(pg.url.clone()), &data).await;
    sessions(&t).await;
    flow(&t).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn auth_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("auth-chronos");
    let (r, t) = start(DbMode::Chronos, None, &data).await;
    sessions(&t).await;
    flow(&t).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
