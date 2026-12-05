//! Auth's Supabase extras end to end, the same flow in both database modes: anonymous sign-ins and making them
//! permanent, MFA with an authenticator app (enroll, challenge, verify to aal2, replay, limits, unenroll, admin, and
//! supabase-js's own enroll when node is there),
//! a captcha on sign-up, sign-in, links and recovery, and the three auth hooks. A small local server stands in for
//! the captcha service and the hooks.

use crate::common::*;
use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use fb_core::DbMode;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SITE: &str = "http://app.test:3000";
/// The hooks' signing secret: 32 bytes, as Supabase makes them.
const HOOK_KEY: &[u8] = b"0123456789abcdef0123456789abcdef";

fn hook_secret() -> String {
    format!("v1,whsec_{}", base64::engine::general_purpose::STANDARD.encode(HOOK_KEY))
}

/// What the stand-in server saw: each hook call's body, and whether its signature checked out.
#[derive(Default)]
struct Seen {
    calls: Vec<(String, Value, bool)>,
}

type Shared = Arc<Mutex<Seen>>;

fn signed(h: &HeaderMap, body: &str) -> bool {
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let ts: i64 = get("webhook-timestamp").parse().unwrap_or(0);
    let fresh = (fb_auth::keys::now() - ts).abs() < 300;
    fresh && fb_auth::hooks::signature(HOOK_KEY, &get("webhook-id"), ts, body) == get("webhook-signature")
}

fn record(s: &Shared, name: &str, h: &HeaderMap, body: &str) -> Value {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    s.lock().unwrap().calls.push((name.to_string(), v.clone(), signed(h, body)));
    v
}

/// The captcha service and the hooks.
async fn stand_in(seen: Shared) -> SocketAddr {
    let app = Router::new()
        .route(
            "/captcha",
            post(|Form(f): Form<HashMap<String, String>>| async move {
                let ok = f.get("secret").map(String::as_str) == Some("captcha-secret")
                    && f.get("response").map(String::as_str) == Some("good-token");
                Json(json!({"success": ok, "error-codes": if ok { json!([]) } else { json!(["invalid-input-response"]) }}))
            }),
        )
        .route(
            "/claims",
            post(|State(s): State<Shared>, h: HeaderMap, body: String| async move {
                let v = record(&s, "claims", &h, &body);
                let mut claims = v["claims"].clone();
                claims["plan"] = json!("pro");
                Json(json!({"claims": claims}))
            }),
        )
        .route(
            "/claims-bad",
            post(|State(s): State<Shared>, h: HeaderMap, body: String| async move {
                let v = record(&s, "claims-bad", &h, &body);
                let mut claims = v["claims"].clone();
                claims["sub"] = json!("someone-else");
                Json(json!({"claims": claims}))
            }),
        )
        .route(
            "/slow",
            post(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                Json(json!({}))
            }),
        )
        .route(
            "/email",
            post(|State(s): State<Shared>, h: HeaderMap, body: String| async move {
                record(&s, "email", &h, &body);
                Json(json!({}))
            }),
        )
        .route(
            "/before",
            post(|State(s): State<Shared>, h: HeaderMap, body: String| async move {
                let v = record(&s, "before", &h, &body);
                if v["user"]["email"].as_str().is_some_and(|e| e.ends_with("@blocked.test")) {
                    Json(json!({"error": {"http_code": 403, "message": "not here"}}))
                } else {
                    Json(json!({}))
                }
            }),
        )
        .with_state(seen);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
    mail: PathBuf,
    hooks: SocketAddr,
    seen: Shared,
}

impl T {
    async fn call(&self, method: reqwest::Method, p: &str, key: &str, bearer: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method, format!("{}/auth/v1{p}", self.base)).header("apikey", key);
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
        self.call(reqwest::Method::POST, p, &self.anon, None, Some(body)).await
    }

    async fn me(&self, m: reqwest::Method, p: &str, token: &str, body: Option<Value>) -> (u16, Value) {
        self.call(m, p, &self.anon, Some(token), body).await
    }

    async fn admin(&self, m: reqwest::Method, p: &str, body: Option<Value>) -> (u16, Value) {
        self.call(m, p, &self.service, None, body).await
    }

    async fn settings(&self, body: Value) {
        let (s, b) = self.admin(reqwest::Method::PATCH, "/admin/settings", Some(body)).await;
        assert_eq!(s, 200, "{b}");
    }

    async fn password(&self, email: &str, pw: &str) -> (u16, Value) {
        self.post("/token?grant_type=password", json!({"email": email, "password": pw})).await
    }

    fn calls(&self, name: &str) -> Vec<(Value, bool)> {
        self.seen.lock().unwrap().calls.iter().filter(|(n, _, _)| n == name).map(|(_, v, ok)| (v.clone(), *ok)).collect()
    }

    fn mails(&self, to: &str, kind: &str) -> usize {
        let text = std::fs::read_to_string(&self.mail).unwrap_or_default();
        text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|m| m["to"] == to && m["kind"] == kind).count()
    }
}

/// A JWT's claims, unchecked (the server checked them).
fn claims(jwt: &str) -> Value {
    let body = jwt.split('.').nth(1).unwrap();
    serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body).unwrap()).unwrap()
}

fn base32_decode(s: &str) -> Vec<u8> {
    let (mut buf, mut bits, mut out) = (0u32, 0u32, vec![]);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => panic!("not base32"),
        };
        buf = (buf << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

fn code_now(secret: &[u8]) -> String {
    format!("{:06}", fb_auth::mfa::hotp(secret, (fb_auth::keys::now() / 30) as u64, 6))
}

/// A code that is not right at any step near now.
fn wrong_code(secret: &[u8]) -> String {
    let t = fb_auth::keys::now() / 30;
    let near: Vec<String> = (t - 2..=t + 2).map(|s| format!("{:06}", fb_auth::mfa::hotp(secret, s as u64, 6))).collect();
    (0..1_000_000).map(|n| format!("{n:06}")).find(|c| !near.contains(c)).unwrap()
}

/// Waits into a fresh 30-second step when the current one is nearly over, so one code serves a few calls.
async fn early_in_step() {
    let into = fb_auth::keys::now() % 30;
    if into > 22 {
        tokio::time::sleep(std::time::Duration::from_secs((31 - into) as u64)).await;
    }
}

async fn start(mode: DbMode, url: Option<String>, data: &Path) -> (forkbase::Running, T) {
    let seen: Shared = Arc::default();
    let hooks = stand_in(seen.clone()).await;
    let toml = format!(
        "[auth]\nsite_url = \"{SITE}\"\n\n[auth.email]\nmode = \"file\"\nfile = \"mail.jsonl\"\n\n\
         [auth.captcha]\nverify_url = \"http://{hooks}/captcha\"\n"
    );
    let cfg = config_with(mode, data.to_path_buf(), url, Some(&toml), &[]);
    let r = forkbase::start(cfg).await.expect("started");
    let t = T {
        base: format!("http://{}", r.addr),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
        mail: data.join("mail.jsonl"),
        hooks,
        seen,
    };
    (r, t)
}

async fn anonymous(t: &T) -> String {
    use reqwest::Method as M;
    let (s, b) = t.post("/signup", json!({})).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("anonymous_provider_disabled")), "off by default: {b}");
    let (_, set) = t.call(M::GET, "/settings", &t.anon, None, None).await;
    assert_eq!(set["anonymous_users"], false);
    t.settings(json!({"anonymous_sign_ins": true})).await;
    let (_, set) = t.call(M::GET, "/settings", &t.anon, None, None).await;
    assert_eq!(set["anonymous_users"], true);

    // supabase-js signInAnonymously({ options: { data } })
    let (s, a) = t.post("/signup", json!({"data": {"theme": "dark"}, "gotrue_meta_security": {}})).await;
    assert_eq!(s, 200, "{a}");
    assert_eq!(a["user"]["is_anonymous"], true);
    assert_eq!(a["user"]["email"], "");
    assert_eq!(a["user"]["user_metadata"]["theme"], "dark");
    let id = a["user"]["id"].as_str().unwrap().to_string();
    let c = claims(a["access_token"].as_str().unwrap());
    assert_eq!((c["is_anonymous"].clone(), c["aal"].clone(), c["role"].clone()), (json!(true), json!("aal1"), json!("authenticated")));
    assert_eq!(c["amr"][0]["method"], "anonymous");
    let token = a["access_token"].as_str().unwrap();
    let (s, me) = t.me(M::GET, "/user", token, None).await;
    assert_eq!((s, me["id"].as_str()), (200, Some(id.as_str())), "{me}");
    assert_eq!(me["factors"], json!([]));

    // a password alone can't make it permanent; an email (with a password) can, keeping the id
    let (s, b) = t.me(M::PUT, "/user", token, Some(json!({"password": "correct horse"}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("email_needed")), "{b}");
    let (s, b) = t.me(M::POST, "/factors", token, Some(json!({"factor_type": "totp"}))).await;
    assert_eq!(s, 403, "an anonymous user adds an email before a factor: {b}");
    let (s, u) = t.me(M::PUT, "/user", token, Some(json!({"email": "Anna@Example.com", "password": "correct horse"}))).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!((u["id"].as_str(), u["is_anonymous"].clone(), u["email"].clone()), (Some(id.as_str()), json!(false), json!("anna@example.com")));
    assert_eq!(u["app_metadata"]["provider"], "email");
    let (s, b) = t.me(M::PUT, "/user", token, Some(json!({"email": "other@example.com"}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("email_change_not_supported")), "permanent now: {b}");
    for _ in 0..100 {
        if t.mails("anna@example.com", "verify") > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(t.mails("anna@example.com", "verify"), 1, "a verification email for the new address");
    let (s, i) = t.password("anna@example.com", "correct horse").await;
    assert_eq!(s, 200, "{i}");
    assert_eq!(i["user"]["id"].as_str(), Some(id.as_str()), "the same user");
    assert_eq!(claims(i["access_token"].as_str().unwrap())["is_anonymous"], false);

    // a second anonymous user, taken an address already in use: refused
    let (_, a2) = t.post("/signup", json!({})).await;
    let (s, b) = t.me(M::PUT, "/user", a2["access_token"].as_str().unwrap(), Some(json!({"email": "anna@example.com"}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("email_exists")), "{b}");
    let (s, list) = t.admin(M::GET, "/admin/users", None).await;
    assert_eq!(s, 200);
    assert!(list["users"].as_array().unwrap().iter().any(|u| u["is_anonymous"] == true), "admins see anonymous users");
    t.settings(json!({"anonymous_sign_ins": null})).await;
    let (s, _) = t.post("/signup", json!({})).await;
    assert_eq!(s, 422, "back to the file's: off");
    id
}

async fn mfa(t: &T, uid: &str) {
    use reqwest::Method as M;
    let (s, first) = t.password("anna@example.com", "correct horse").await;
    assert_eq!(s, 200);
    let (_, other) = t.password("anna@example.com", "correct horse").await;
    let tok = first["access_token"].as_str().unwrap().to_string();

    // enroll
    let (s, b) = t.me(M::POST, "/factors", &tok, Some(json!({"factor_type": "phone"}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("mfa_factor_type_not_supported")));
    let (s, f) = t.me(M::POST, "/factors", &tok, Some(json!({"factor_type": "totp", "friendly_name": "Phone", "issuer": "Acme"}))).await;
    assert_eq!(s, 200, "{f}");
    assert_eq!(f["type"], "totp");
    let fid = f["id"].as_str().unwrap().to_string();
    let secret_b32 = f["totp"]["secret"].as_str().unwrap();
    assert_eq!(secret_b32.len(), 32);
    assert!(f["totp"]["uri"].as_str().unwrap().starts_with("otpauth://totp/Acme:anna%40example.com?secret="), "{}", f["totp"]["uri"]);
    assert!(f["totp"]["qr_code"].as_str().unwrap().starts_with("<svg"), "the raw SVG, as GoTrue answers it: the client adds the data URL prefix");
    let secret = base32_decode(secret_b32);
    let (s, b) = t.me(M::POST, "/factors", &tok, Some(json!({"friendly_name": "Phone"}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("mfa_factor_name_conflict")));
    let (_, me) = t.me(M::GET, "/user", &tok, None).await;
    assert_eq!(me["factors"][0]["status"], "unverified");
    assert_eq!(me["factors"][0]["friendly_name"], "Phone");

    // challenge and verify: wrong, right, replayed
    early_in_step().await;
    let (s, ch) = t.me(M::POST, &format!("/factors/{fid}/challenge"), &tok, None).await;
    assert_eq!(s, 200, "{ch}");
    assert!(ch["expires_at"].as_i64().unwrap() > fb_auth::keys::now());
    let cid = ch["id"].as_str().unwrap().to_string();
    let (s, b) = t.me(M::POST, &format!("/factors/{fid}/verify"), &tok, Some(json!({"challenge_id": cid, "code": wrong_code(&secret)}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("mfa_verification_failed")), "{b}");
    let code = code_now(&secret);
    let (s, v) = t.me(M::POST, &format!("/factors/{fid}/verify"), &tok, Some(json!({"challenge_id": cid, "code": code}))).await;
    assert_eq!(s, 200, "{v}");
    let c = claims(v["access_token"].as_str().unwrap());
    assert_eq!(c["aal"], "aal2");
    assert_eq!(c["amr"][0]["method"], "totp");
    assert_eq!(c["amr"][1]["method"], "password");
    assert_eq!(c["session_id"], claims(&tok)["session_id"], "the same session, raised");
    assert_eq!(v["user"]["factors"][0]["status"], "verified");
    let aal2 = v["access_token"].as_str().unwrap().to_string();
    let (s, b) = t.me(M::POST, &format!("/factors/{fid}/verify"), &tok, Some(json!({"challenge_id": cid, "code": code}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("mfa_challenge_expired")), "a challenge is answered once: {b}");
    let (_, ch2) = t.me(M::POST, &format!("/factors/{fid}/challenge"), &aal2, None).await;
    let (s, b) = t.me(M::POST, &format!("/factors/{fid}/verify"), &aal2, Some(json!({"challenge_id": ch2["id"], "code": code}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("mfa_verification_failed")), "a code works once: {b}");

    // the first verified factor signed out the other aal1 session
    let (s, b) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": other["refresh_token"]})).await;
    assert_eq!(s, 400, "{b}");
    // the raised session refreshes at aal2
    let (s, r) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": v["refresh_token"]})).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(claims(r["access_token"].as_str().unwrap())["aal"], "aal2");
    let aal2 = r["access_token"].as_str().unwrap().to_string();
    let aal2_refresh = r["refresh_token"].as_str().unwrap().to_string();

    // a new sign-in is aal1 until it verifies: it can't add or remove verified factors
    let (_, fresh) = t.password("anna@example.com", "correct horse").await;
    let aal1 = fresh["access_token"].as_str().unwrap().to_string();
    assert_eq!(claims(&aal1)["aal"], "aal1");
    let (s, b) = t.me(M::POST, "/factors", &aal1, Some(json!({"friendly_name": "Tablet"}))).await;
    assert_eq!((s, b["error"].as_str()), (403, Some("insufficient_aal")), "{b}");
    let (s, b) = t.me(M::DELETE, &format!("/factors/{fid}"), &aal1, None).await;
    assert_eq!((s, b["error"].as_str()), (403, Some("insufficient_aal")), "{b}");
    let (s, f2) = t.me(M::POST, "/factors", &aal2, Some(json!({"friendly_name": "Tablet"}))).await;
    assert_eq!(s, 200, "{f2}");
    let f2id = f2["id"].as_str().unwrap().to_string();

    // wrong codes are limited per factor
    let secret2 = base32_decode(f2["totp"]["secret"].as_str().unwrap());
    let mut last = 0;
    for _ in 0..6 {
        let (_, ch) = t.me(M::POST, &format!("/factors/{f2id}/challenge"), &aal2, None).await;
        let (s, _) = t.me(M::POST, &format!("/factors/{f2id}/verify"), &aal2, Some(json!({"challenge_id": ch["id"], "code": wrong_code(&secret2)}))).await;
        last = s;
    }
    assert_eq!(last, 429, "the sixth wrong code in 15 minutes");
    let (s, b) = t.me(M::POST, &format!("/factors/{}/challenge", "fct_nope"), &aal2, None).await;
    assert_eq!((s, b["error"].as_str()), (404, Some("mfa_factor_not_found")));

    // the admin sees both and removes the first: the session it raised is aal1 again
    let (s, list) = t.admin(M::GET, &format!("/admin/users/{uid}/factors"), None).await;
    assert_eq!(s, 200, "{list}");
    assert_eq!(list.as_array().unwrap().len(), 2);
    let (s, one) = t.admin(M::GET, &format!("/admin/users/{uid}"), None).await;
    assert_eq!((s, one["factors"].as_array().map(Vec::len)), (200, Some(2)));
    let (s, gone) = t.admin(M::DELETE, &format!("/admin/users/{uid}/factors/{fid}"), None).await;
    assert_eq!((s, gone["id"].as_str()), (200, Some(fid.as_str())), "{gone}");
    let (s, r) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": aal2_refresh})).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(claims(r["access_token"].as_str().unwrap())["aal"], "aal1");
    // an unverified factor is removed by its owner at aal1
    let (s, b) = t.me(M::DELETE, &format!("/factors/{f2id}"), &aal1, None).await;
    assert_eq!((s, b["id"].as_str()), (200, Some(f2id.as_str())), "{b}");
    let (_, me) = t.me(M::GET, "/user", &aal1, None).await;
    assert_eq!(me["factors"], json!([]));

    // off: no enrolling
    t.settings(json!({"mfa.totp": false})).await;
    let (s, b) = t.me(M::POST, "/factors", &aal1, Some(json!({"factor_type": "totp"}))).await;
    assert_eq!((s, b["error"].as_str()), (422, Some("mfa_totp_enroll_not_enabled")));
    t.settings(json!({"mfa.totp": null})).await;
}

/// supabase-js, pinned, installed once per machine under the temp folder (each test runs in its own process, so a
/// fresh install goes to a folder of its own and is renamed into place). None, after saying why, without node or npm.
async fn supabase_js() -> Option<PathBuf> {
    const PKG: &str = include_str!("fixtures/supabase-js/package.json");
    let ok = |c: &str| std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success());
    if !ok("node") || !ok("npm") {
        skip("node or npm is not installed: supabase-js's enroll isn't checked");
        return None;
    }
    let dir = std::env::temp_dir().join("forkbase-e2e-supabase-js-2.86.0");
    let installed = |d: &Path| d.join("node_modules/@supabase/supabase-js/package.json").exists();
    if !installed(&dir) {
        let fresh = temp_dir("supabase-js");
        std::fs::write(fresh.join("package.json"), PKG).unwrap();
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(180),
            tokio::process::Command::new("npm").args(["install", "--no-audit", "--no-fund", "--loglevel=error"]).current_dir(&fresh).output(),
        )
        .await;
        match out {
            Ok(Ok(o)) if o.status.success() && installed(&fresh) => {
                if std::fs::rename(&fresh, &dir).is_err() {
                    let _ = std::fs::remove_dir_all(&fresh); // another test put it there first
                }
            }
            other => {
                let _ = std::fs::remove_dir_all(&fresh);
                skip(&format!("npm couldn't install supabase-js: {other:?}"));
                return None;
            }
        }
    }
    installed(&dir).then_some(dir)
}

/// supabase-js's `auth.mfa.enroll()` hands the app a QR code that is one SVG data URL, ready for `<img src>`: the
/// server answers the raw SVG, as GoTrue does, and supabase-js adds the prefix.
async fn supabase_js_enroll(t: &T) {
    use reqwest::Method as M;
    let (s, u) = t.admin(M::POST, "/admin/users", Some(json!({"email": "js@example.com", "password": "js pass 123", "email_confirm": true}))).await;
    assert_eq!(s, 201, "{u}");
    let Some(dir) = supabase_js().await else { return };
    let script = dir.join(format!("{}.mjs", fb_core::id("enroll-")));
    std::fs::write(&script, include_str!("fixtures/supabase-js/enroll.mjs")).unwrap();
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        tokio::process::Command::new("node").arg(&script).args([&t.base, &t.anon, "js@example.com", "js pass 123"]).current_dir(&dir).output(),
    )
    .await
    .expect("supabase-js took over a minute")
    .unwrap();
    let _ = std::fs::remove_file(&script);
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "supabase-js enroll:\n{stdout}\n{stderr}");
    let totp: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    let qr = totp["qr_code"].as_str().unwrap();
    const PREFIX: &str = "data:image/svg+xml;utf-8,";
    let svg = qr.strip_prefix(PREFIX).unwrap_or_else(|| panic!("a data URL: {qr}"));
    assert!(!svg.contains("data:"), "prefixed once, as with GoTrue: {qr}");
    assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"), "the SVG itself after the prefix: {svg}");
    assert!(!svg.contains('#') && !svg.contains('%'), "nothing that would cut or garble an unencoded data URL in <img src>");
    assert!(totp["uri"].as_str().unwrap().starts_with("otpauth://totp/"), "{totp}");
}

async fn captcha(t: &T) {
    let (s, b) = t.admin(reqwest::Method::PATCH, "/admin/settings", Some(json!({"captcha.provider": "hcaptcha"}))).await;
    assert_eq!(s, 400, "a provider needs its secret: {b}");
    t.settings(json!({"captcha.provider": "hcaptcha", "captcha.secret": "captcha-secret"})).await;
    let (_, b) = t.admin(reqwest::Method::GET, "/admin/settings", None).await;
    assert_eq!(b["settings"]["captcha.secret"]["has"], true);
    assert!(b["settings"]["captcha.secret"].get("value").is_none(), "secrets never come back");
    let (_, set) = t.call(reqwest::Method::GET, "/settings", &t.anon, None, None).await;
    assert_eq!(set["captcha"], "hcaptcha");
    let good = json!({"captcha_token": "good-token"});

    let up = |extra: Value| {
        let mut b = json!({"email": "cap@example.com", "password": "correct horse"});
        if !extra.is_null() {
            b["gotrue_meta_security"] = extra;
        }
        b
    };
    let (s, b) = t.post("/signup", up(Value::Null)).await;
    assert_eq!((s, b["error"].as_str()), (400, Some("captcha_failed")), "{b}");
    let (s, b) = t.post("/signup", up(json!({"captcha_token": "bad-token"}))).await;
    assert_eq!((s, b["error"].as_str()), (400, Some("captcha_failed")), "{b}");
    let (s, b) = t.post("/signup", up(good.clone())).await;
    assert_eq!(s, 201, "{b}");
    let (s, b) = t.password("cap@example.com", "correct horse").await;
    assert_eq!((s, b["error"].as_str()), (400, Some("captcha_failed")));
    let (s, b) = t
        .post("/token?grant_type=password", json!({"email": "cap@example.com", "password": "correct horse", "gotrue_meta_security": good}))
        .await;
    assert_eq!(s, 200, "{b}");
    let ch = fb_auth::keys::s256("a-verifier-that-is-long-enough-for-pkce-0123456789");
    let (s, b) = t.post("/otp", json!({"email": "cap@example.com", "code_challenge": ch})).await;
    assert_eq!((s, b["error"].as_str()), (400, Some("captcha_failed")));
    let (s, _) = t.post("/otp", json!({"email": "cap@example.com", "code_challenge": ch, "gotrue_meta_security": good})).await;
    assert_eq!(s, 202);
    let (s, b) = t.post("/recover", json!({"email": "cap@example.com"})).await;
    assert_eq!((s, b["error"].as_str()), (400, Some("captcha_failed")));
    let (s, _) = t.post("/recover", json!({"email": "cap@example.com", "gotrue_meta_security": good})).await;
    assert_eq!(s, 202);
    t.settings(json!({"captcha.provider": null, "captcha.secret": null})).await;
    let (s, _) = t.password("cap@example.com", "correct horse").await;
    assert_eq!(s, 200, "no captcha once it is off");
}

async fn hooks(t: &T) {
    use reqwest::Method as M;
    let h = t.hooks;
    let (s, b) = t.admin(M::PATCH, "/admin/settings", Some(json!({"hooks.custom_access_token.url": format!("http://{h}/claims")}))).await;
    assert_eq!(s, 400, "a hook needs its secret: {b}");

    // custom access token: claims added before signing, on sign-in and on refresh
    t.settings(json!({"hooks.custom_access_token.url": format!("http://{h}/claims"), "hooks.custom_access_token.secret": hook_secret()})).await;
    let (s, i) = t.password("anna@example.com", "correct horse").await;
    assert_eq!(s, 200, "{i}");
    let c = claims(i["access_token"].as_str().unwrap());
    assert_eq!(c["plan"], "pro");
    assert_eq!(c["sub"], i["user"]["id"]);
    let (s, r) = t.post("/token?grant_type=refresh_token", json!({"refresh_token": i["refresh_token"]})).await;
    assert_eq!(s, 200);
    assert_eq!(claims(r["access_token"].as_str().unwrap())["plan"], "pro");
    let calls = t.calls("claims");
    assert!(calls.len() >= 2 && calls.iter().all(|(_, ok)| *ok), "every call signed");
    assert_eq!(calls[0].0["authentication_method"], "password");
    assert_eq!(calls[1].0["authentication_method"], "token_refresh");
    let (s, me) = t.me(M::GET, "/user", r["access_token"].as_str().unwrap(), None).await;
    assert_eq!(s, 200, "a hooked token is accepted: {me}");
    // a hook that changes who the token is, or doesn't answer in time, fails the sign-in
    t.settings(json!({"hooks.custom_access_token.url": format!("http://{h}/claims-bad")})).await;
    let (s, b) = t.password("anna@example.com", "correct horse").await;
    assert_eq!((s, b["error"].as_str()), (500, Some("hook_failed")), "{b}");
    assert!(b["message"].as_str().unwrap().contains("sub"), "{b}");
    t.settings(json!({"hooks.custom_access_token.url": format!("http://{h}/slow"), "hooks.custom_access_token.timeout_ms": 300})).await;
    let (s, b) = t.password("anna@example.com", "correct horse").await;
    assert_eq!((s, b["error"].as_str()), (500, Some("hook_failed")), "{b}");
    assert!(b["message"].as_str().unwrap().contains("300 ms"), "{b}");
    t.settings(json!({"hooks.custom_access_token.url": null, "hooks.custom_access_token.secret": null, "hooks.custom_access_token.timeout_ms": null})).await;
    let (s, _) = t.password("anna@example.com", "correct horse").await;
    assert_eq!(s, 200);

    // send email: the hook gets the email instead of the mailer
    t.settings(json!({"hooks.send_email.url": format!("http://{h}/email"), "hooks.send_email.secret": hook_secret()})).await;
    let before = t.mails("anna@example.com", "reset");
    let (s, _) = t.post("/recover", json!({"email": "anna@example.com"})).await;
    assert_eq!(s, 202);
    let mut got = vec![];
    for _ in 0..100 {
        got = t.calls("email");
        if !got.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (v, ok) = got.first().cloned().expect("the send-email hook was called");
    assert!(ok, "signed");
    assert_eq!(v["user"]["email"], "anna@example.com");
    assert_eq!(v["email_data"]["email_action_type"], "recovery");
    assert!(v["email_data"]["link"].as_str().unwrap().starts_with(SITE));
    assert!(!v["email_data"]["token_hash"].as_str().unwrap().is_empty());
    assert_eq!(t.mails("anna@example.com", "reset"), before, "the mailer sent nothing");
    let token = v["email_data"]["token_hash"].as_str().unwrap();
    let (s, b) = t.post("/reset", json!({"token": token, "password": "a new horse"})).await;
    assert_eq!(s, 200, "the hook's link works: {b}");
    t.settings(json!({"hooks.send_email.url": null, "hooks.send_email.secret": null})).await;

    // before user created: may refuse an account; anonymous ones are asked about too
    t.settings(json!({
        "hooks.before_user_created.url": format!("http://{h}/before"),
        "hooks.before_user_created.secret": hook_secret(),
        "anonymous_sign_ins": true,
    }))
    .await;
    let (s, b) = t.post("/signup", json!({"email": "x@blocked.test", "password": "correct horse"})).await;
    assert_eq!((s, b["message"].as_str()), (403, Some("not here")), "{b}");
    let (s, b) = t.admin(M::GET, "/admin/users?q=blocked.test", None).await;
    assert_eq!((s, b["total"].as_i64()), (200, Some(0)), "nothing made");
    let (s, b) = t.post("/signup", json!({"email": "fine@example.com", "password": "correct horse"})).await;
    assert_eq!(s, 201, "{b}");
    let (s, a) = t.post("/signup", json!({})).await;
    assert_eq!(s, 200, "{a}");
    let calls = t.calls("before");
    assert!(calls.iter().all(|(_, ok)| *ok));
    let fine = calls.iter().find(|(v, _)| v["user"]["email"] == "fine@example.com").expect("asked about fine@");
    assert_eq!(fine.0["user"]["id"], b["user"]["id"], "told the id the account gets");
    assert_eq!(fine.0["metadata"]["name"], "before-user-created");
    assert!(calls.iter().any(|(v, _)| v["user"]["is_anonymous"] == true && v["user"]["id"] == a["user"]["id"]));
    t.settings(json!({"hooks.before_user_created.url": null, "hooks.before_user_created.secret": null, "anonymous_sign_ins": null})).await;
}

async fn flow(t: &T) {
    let uid = anonymous(t).await;
    mfa(t, &uid).await;
    supabase_js_enroll(t).await;
    captcha(t).await;
    hooks(t).await;
}

#[tokio::test]
async fn auth_mfa_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("auth-mfa-pg");
    let (r, t) = start(DbMode::Postgres, Some(pg.url.clone()), &data).await;
    flow(&t).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn auth_mfa_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("auth-mfa-chronos");
    let (r, t) = start(DbMode::Chronos, None, &data).await;
    flow(&t).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
