//! The console through the real router (accounts, sessions, CSRF, ownership, limits, resets, restore, delete), and
//! the email hook projects send their auth emails through.

use crate::common::*;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::HeaderMap;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioExecutor;

const CONSOLE: &str = "app.test.local";
// mail that can't be read by the test's account holders: accounts start unverified
pub const SMTP: &str = "[mail]\nkind = \"smtp\"\nurl = \"smtp://unused\"\nuser = \"u\"\npassword_file = \"/nonexistent\"\nfrom = \"F <f@test.local>\"";

pub struct Browser {
    router: u16,
    pub cookie: Option<String>,
    pub project: Option<String>,
    referer: Option<String>,
}

pub struct Page {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Page {
    pub fn launch(&self) -> (String, String) {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "expected 303 dashboard redirect, got {}: {}", self.status, self.body);
        let r = self
            .headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|c| c.strip_prefix("fbc_project="))
            .and_then(|c| c.split(';').next())
            .expect("fbc_project cookie on launch");
        // the address names the project, whatever else it carries
        let location = self.location();
        assert!(location.contains(&format!("?project={r}")), "{location}");
        (r.into(), location.split('?').next().unwrap().into())
    }

    pub fn location(&self) -> &str {
        self.headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or("")
    }

    pub fn csrf(&self) -> String {
        let at = self.body.find("name=csrf value=\"").expect("a form with a CSRF token") + 17;
        self.body[at..].split('"').next().unwrap().to_string()
    }
}

impl Browser {
    pub fn new(router: u16) -> Browser {
        Browser {
            router,
            cookie: None,
            project: None,
            referer: None,
        }
    }

    async fn go(&mut self, method: Method, path: &str, form: Option<&str>, origin: Option<&str>) -> Page {
        let client: hyper_util::client::legacy::Client<_, Full<Bytes>> =
            hyper_util::client::legacy::Client::builder(TokioExecutor::new()).build_http();
        let mut req = Request::builder()
            .method(method)
            .uri(format!("http://127.0.0.1:{}{path}", self.router))
            .header("host", CONSOLE)
            .header("x-real-ip", "203.0.113.7");
        let mut cookies = Vec::new();
        if let Some(c) = &self.cookie {
            cookies.push(format!("fbc_session={c}"));
        }
        if let Some(p) = &self.project {
            cookies.push(format!("fbc_project={p}"));
        }
        if !cookies.is_empty() {
            req = req.header("cookie", cookies.join("; "));
        }
        if let Some(o) = origin {
            req = req.header("origin", o);
        }
        if let Some(r) = &self.referer {
            req = req.header("referer", r);
        }
        if form.is_some() {
            req = req.header("content-type", "application/x-www-form-urlencoded");
        }
        let resp = client
            .request(req.body(Full::new(Bytes::from(form.unwrap_or("").to_string()))).unwrap())
            .await
            .unwrap();
        let (status, headers) = (resp.status(), resp.headers().clone());
        for raw in headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()) {
            if let Some(rest) = raw.strip_prefix("fbc_session=") {
                let v = rest.split(';').next().unwrap();
                self.cookie = (!v.is_empty()).then(|| v.to_string());
            } else if let Some(rest) = raw.strip_prefix("fbc_project=") {
                let v = rest.split(';').next().unwrap();
                self.project = (!v.is_empty()).then(|| v.to_string());
            }
        }
        let body = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned();
        Page { status, headers, body }
    }

    /// GET, as a link or file on the page `from`.
    pub async fn get_from(&mut self, path: &str, from: &str) -> Page {
        self.referer = Some(from.to_string());
        let page = self.get(path).await;
        self.referer = None;
        page
    }

    pub async fn get(&mut self, path: &str) -> Page {
        self.go(Method::GET, path, None, None).await
    }

    pub async fn post(&mut self, path: &str, form: &str) -> Page {
        self.go(Method::POST, path, Some(form), Some("http://app.test.local")).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dashboard_signout_ends_the_launch_session_and_its_sibling_grants() {
    let w = world_with("logout", 41750, "url_scheme = \"http\"\nconsole_url = \"http://app.test.local\"", "").await;
    let mut a = Browser::new(w.router);
    a.post("/signup", "email=demo%40example.test&password=password123").await;
    let csrf = a.get("/projects").await.csrf();
    a.post("/organizations/new", &format!("csrf={csrf}&name=Studio")).await;
    let mut refs = vec![];
    for name in ["Atlas", "Studio"] {
        let (r, loc) = a.post("/projects", &format!("csrf={csrf}&org=1&name={name}")).await.launch();
        assert_eq!(loc, "/dashboard/");
        assert_eq!(a.get(&format!("/_p/{r}/platform/v1/me")).await.status, StatusCode::OK);
        refs.push(r);
    }
    let mut other = Browser::new(w.router);
    other.post("/signin", "email=demo%40example.test&password=password123").await;
    let r = &refs[0];
    // Signing out from inside the unified dashboard ends `a`'s session for both console and all project APIs,
    // while keeping `other`'s independent browser session intact.
    assert_eq!(a.post("/_cloud/logout", "").await.status, StatusCode::NO_CONTENT);
    for pr in &refs {
        assert_eq!(a.get(&format!("/_p/{pr}/platform/v1/me")).await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(a.get("/_cloud/signin").await.location(), "/signin");
    assert_eq!(a.get("/projects").await.location(), "/signin");
    assert_eq!(a.get("/signin").await.status, StatusCode::OK);
    assert!(a.cookie.is_none());
    assert!(a.project.is_none());
    assert_eq!(other.get("/projects").await.status, StatusCode::OK);
    assert_eq!(other.get(&format!("/_p/{r}/platform/v1/me")).await.status, StatusCode::OK);
    w.cloud.delete(&refs[0]).await.unwrap();
    w.cloud.delete(&refs[1]).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn organization_roles_and_revocation() {
    let w = world_with(
        "organizations",
        41550,
        "url_scheme = \"http\"\nconsole_url = \"http://app.test.local\"",
        "",
    )
    .await;
    let mut a = Browser::new(w.router);
    let mut b = Browser::new(w.router);
    a.post("/signup", "email=a%40x.io&password=password123").await;
    b.post("/signup", "email=b%40x.io&password=password123").await;
    let owner = a.get("/projects").await.csrf();
    let member = b.get("/projects").await.csrf();
    a.post("/organizations/new", &format!("csrf={owner}&name=Studio")).await;
    let (r, _) = a.post("/projects", &format!("csrf={owner}&org=1&name=Shop")).await.launch();
    let path = format!("/projects/{r}");
    let org = "/projects?org=1";
    assert_eq!(b.get(org).await.status, StatusCode::NOT_FOUND);
    assert!(b.get(&path).await.body.contains("HTTP 404"));
    let add = format!("csrf={owner}&org=1&email=b%40x.io&role=");
    let remove = format!("csrf={owner}&org=1&member=2");
    a.post("/organizations/members", &format!("{add}viewer")).await;
    assert!(b.get(org).await.body.contains("Shop"));
    assert!(!b.get(&path).await.body.contains("class=\"credential\""));
    let form = format!("csrf={member}&org=1&kind=service&name=Shop");
    for op in ["open", "key", "restore", "delete"] {
        assert_eq!(b.post(&format!("{path}/{op}"), &form).await.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(b.post("/organizations/rename", &form).await.status, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/account/mcp", &form).await.status, StatusCode::NOT_FOUND);
    a.post("/organizations/remove", &remove).await;
    assert_eq!(b.get(org).await.status, StatusCode::NOT_FOUND);
    a.post("/organizations/members", &format!("{add}admin")).await;
    assert_eq!(b.post(&format!("{path}/key"), &form).await.status, StatusCode::OK);
    assert_eq!(b.post(&format!("{path}/delete"), &form).await.status, StatusCode::NOT_FOUND);
    assert_eq!(b.post("/projects", &form).await.status, StatusCode::NOT_FOUND);
    let issued = b.post("/account/mcp", &form).await;
    assert_eq!(issued.status, StatusCode::OK);
    assert_eq!(issued.headers["cache-control"], "no-store");
    let credential = issued.body.split("data-copy-value=\"").nth(1).unwrap().split('"').next().unwrap();
    let account = b.get("/account?org=1").await;
    assert!(!account.body.contains(credential));
    let check_mcp = || reqwest::Client::new().post(format!("http://127.0.0.1:{}/mcp", w.router))
        .header("host",CONSOLE).bearer_auth(credential)
        .json(&serde_json::json!({"jsonrpc":"2.0","method":"tools/list","id":1})).send();
    assert_eq!(check_mcp().await.unwrap().status(), StatusCode::OK);
    let (opened_ref, loc) = b.post(&format!("{path}/open"), &form).await.launch();
    assert_eq!(opened_ref, r);
    assert_eq!(loc, "/dashboard/");
    assert_eq!(
        b.get(&format!("/_p/{r}/platform/v1/me")).await.status,
        StatusCode::OK
    );
    a.post("/organizations/new", &format!("csrf={owner}&name=Private")).await;
    assert!(!a.get("/projects?org=2").await.body.contains("Shop"));
    assert_eq!(b.get("/projects?org=2").await.status, StatusCode::NOT_FOUND);
    a.post("/projects", &format!("csrf={owner}&org=2&name=Personal"))
        .await
        .launch();
    assert!(
        a.post("/projects", &format!("csrf={owner}&org=1&name=Extra"))
            .await
            .body
            .contains("at most 2 projects")
    );
    a.post("/organizations/remove", &remove).await;
    assert_eq!(
        b.get(&format!("/_p/{r}/platform/v1/me")).await.status,
        StatusCode::FORBIDDEN
    );
    a.post("/organizations/members", &format!("{add}admin")).await;
    assert_eq!(check_mcp().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        b.get(&format!("/_p/{r}/platform/v1/me")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        a.post(&format!("{path}/rename"), &format!("csrf={owner}&org=1&name=Garden"))
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    assert!(a.get(&path).await.body.contains("Garden"));
    assert_eq!(b.post(&format!("{path}/rename"), &form).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        a.post("/organizations/role", &format!("{remove}&role=viewer")).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(b.post(&format!("{path}/key"), &form).await.status, StatusCode::NOT_FOUND);
    assert!(a.get("/usage?org=1").await.body.contains("Last 24 hours"));
    assert!(a.get("/account").await.body.contains("This session"));
    let (status, html) = w.get("missing.test.local", "/dashboard/", "text/html").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("HTTP 404") && html.contains("http://app.test.local/projects"));
}

#[test]
fn legacy_projects_move_once_and_cli_projects_remain_private() {
    use forkbase::saas::store::{NewProject, Store};
    let root = std::env::temp_dir().join(format!("fbcloud-migrate-{}", std::process::id()));
    let db = root.join("registry.db");
    {
        let s = Store::open(&db).unwrap();
        let account = s.create_account("a@x.io", "fixture", 1, true).unwrap().unwrap();
        for (port, reference, owner_account) in [(4000, "legacy", Some(account)), (4001, "cli", None)] {
            s.insert(&NewProject {
                reference,
                name: "App",
                owner_email: "a@x.io",
                plan: "free",
                port,
                image: "test",
                now: 1,
                owner_account,
                org_id: None,
                hook_secret: "fixture",
            })
            .unwrap();
        }
    }
    // Reproduce the schema before organizations existed.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "drop index projects_by_org; alter table projects drop column org_id;
         drop table organizations; drop table org_members; drop table profiles;",
        )
        .unwrap();
    for _ in 0..2 {
        let s = Store::open(&db).unwrap();
        let orgs = s.organizations(1).unwrap();
        assert_eq!(orgs.len(), 1);
        assert_eq!(orgs[0].name, "Personal");
        assert_eq!(s.org_projects(1, orgs[0].id).unwrap().len(), 1);
        assert!(s.accessible_project(1, "legacy", true).unwrap().is_some());
        assert!(s.accessible_project(1, "cli", false).unwrap().is_none());
    }
    std::fs::remove_file(db).unwrap();
    std::fs::remove_dir(root).unwrap();
}

fn enc(s: &str) -> String {
    forkbase::saas::util::encode(s)
}

/// The link in the last email to `to` whose subject has `about`.
pub fn link_in_mail(w: &World, to: &str, about: &str) -> String {
    let mails = w.mails.0.lock().unwrap();
    let (_, _, body) = mails
        .iter()
        .rev()
        .find(|(t, s, _)| t == to && s.contains(about))
        .expect("the email");
    let at = body.find("http://app.test.local").unwrap();
    let link = body[at..].split_whitespace().next().unwrap();
    link.trim_start_matches("http://app.test.local").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_console_signs_up_makes_projects_and_keeps_them_apart() {
    let w = world_with(
        "console",
        41400,
        "url_scheme = \"http\"\nconsole_url = \"http://app.test.local\"",
        SMTP,
    )
    .await;
    let mut a = Browser::new(w.router);

    // signed out: the sign-in page; projects need a session
    let p = a.get("/").await;
    assert_eq!(p.status, StatusCode::OK);
    assert!(p.body.contains("Sign in"));
    assert!(p.body.contains("autocomplete=username") && p.body.contains("autocomplete=current-password"));
    assert!(p.body.contains("aria-label=\"Show password\""));
    let nonce = p.body.split("<script nonce=\"").nth(1).unwrap().split('"').next().unwrap();
    assert!(
        p.headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains(&format!("script-src 'nonce-{nonce}'"))
    );
    assert!(p.headers.get("content-security-policy").is_some());
    assert_eq!(a.get("/projects").await.location(), "/signin");

    // sign up: bad input refused; then an account, signed in, not yet verified
    assert!(
        a.post("/signup", "email=nope&password=password123")
            .await
            .body
            .contains("isn&#39;t an email")
    );
    assert!(
        a.post("/signup", "email=a%40x.io&password=short")
            .await
            .body
            .contains("8 characters")
    );
    let p = a.post("/signup", "email=A%40x.io&password=password123").await;
    assert_eq!((p.status, p.location()), (StatusCode::SEE_OTHER, "/projects?m=welcome"));
    assert!(p.headers["set-cookie"].to_str().unwrap().contains("HttpOnly; SameSite=Lax"));
    let p = a.get("/projects").await;
    assert!(
        p.body.contains("a@x.io") && p.body.contains("Confirm your email"),
        "{}",
        p.body
    );
    // the page asks this until the link is opened, then moves on by itself
    assert!(p.body.contains("data-await-email"));
    assert_eq!(a.get("/verify/state").await.body, "waiting");
    let csrf = p.csrf();
    let made = a
        .post("/projects", &format!("csrf={csrf}&name=Shop&password=dashpass123"))
        .await;
    assert!(made.body.contains("Confirm your email first"), "{}", made.body);
    // the same address can't have two accounts
    let mut dup = Browser::new(w.router);
    assert!(
        dup.post("/signup", "email=a%40x.io&password=password123")
            .await
            .body
            .contains("has this email already")
    );

    // the emailed link verifies; then a project is made, and its page shows its URL and keys
    let verify = link_in_mail(&w, "a@x.io", "Confirm your email");
    assert_eq!(a.get(&verify).await.location(), "/projects?m=verified");
    assert!(a.get(&verify).await.body.contains("expired"), "a link works once");
    let setup = a.get("/projects").await;
    assert!(setup.body.contains("<h1>Create your first project</h1>"));
    assert_eq!(a.get("/verify/state").await.body, "confirmed");
    assert!(a.get("/organizations/new").await.body.contains(r#"<label for=orgname>Organization name</label>"#));
    assert_eq!(
        a.post("/organizations/new", &format!("csrf={csrf}&name=Studio"))
            .await
            .location(),
        "/projects?org=1"
    );
    let additional = a.get("/organizations/new?org=1").await;
    assert!(additional.body.contains(r#"href="/organizations?org=1">Cancel</a>"#));
    // the pages these names used to open
    assert_eq!(a.get("/settings?org=1").await.location(), "/projects?org=1");
    assert_eq!(a.get("/billing?org=1").await.location(), "/usage?org=1#plan");
    let onboarding = a.get("/projects").await;
    assert!(onboarding.body.contains("Create your first project") && !onboarding.body.contains("name=password"));
    let (r, loc) = a.post("/projects", &format!("csrf={csrf}&name=Shop")).await.launch();
    assert_eq!(loc, "/dashboard/");
    let dash = a.get("/dashboard/").await;
    assert_eq!(dash.status, StatusCode::OK);
    assert!(dash.body.contains(&format!(r#"src="/_cloud/switch.js" data-ref="{r}""#)));
    assert_eq!(a.get(&format!("/_p/{r}/platform/v1/me")).await.status, StatusCode::OK);
    let open = format!("/projects/{r}/open");
    assert_eq!(a.post(&open, &format!("csrf={csrf}")).await.launch(), (r.clone(), "/dashboard/".into()));
    let page = a.get(&format!("/projects/{r}?m=made")).await;
    assert!(page.body.contains("Your project is ready") && page.body.contains(&format!("http://{r}.test.local")));
    assert!(!page.body.contains(&format!("anon-{r}")) && !page.body.contains("svc"));
    assert_eq!(
        a.post(&format!("/projects/{r}/key"), &format!("csrf={csrf}&kind=anon"))
            .await
            .body,
        format!("anon-{r}")
    );
    assert_eq!(w.cloud.get(&r).unwrap().unwrap().owner_email, "a@x.io");
    let first = w.fake.specs.lock().unwrap().last().unwrap().env.clone();
    assert!(first.iter().any(|(k, v)| k == "FORKBASE_OWNER_EMAIL" && v == "a@x.io"));
    assert!(
        first
            .iter()
            .any(|(k, v)| k == "FORKBASE_HOOK_SEND_EMAIL_URL" && v.ends_with(&format!("/v1/hooks/send-email/{r}")))
    );

    // forms without the session's token, or from another site, change nothing
    assert_eq!(
        a.post("/projects", "name=X&password=dashpass123").await.status,
        StatusCode::FORBIDDEN
    );
    let other = a
        .go(
            Method::POST,
            "/projects",
            Some(&format!("csrf={csrf}&name=X&password=dashpass123")),
            Some("https://evil.example"),
        )
        .await;
    assert_eq!(other.status, StatusCode::FORBIDDEN);
    assert_eq!(w.cloud.list(None).unwrap().len(), 1);

    // another account sees nothing of it, by its ref or otherwise
    let mut b = Browser::new(w.router);
    b.post("/signup", "email=b%40x.io&password=password123").await;
    let bcsrf = b.get("/projects").await.csrf();
    assert_eq!(b.post(&open, &format!("csrf={bcsrf}")).await.status, StatusCode::NOT_FOUND);
    assert!(!b.get("/projects").await.body.contains(&r));
    assert_eq!(b.get(&format!("/projects/{r}")).await.status, StatusCode::NOT_FOUND);
    let del = b
        .post(&format!("/projects/{r}/delete"), &format!("csrf={bcsrf}&confirm=Shop"))
        .await;
    assert_eq!(del.status, StatusCode::NOT_FOUND);
    assert_eq!(w.state(&r), "awake");

    // two projects at most
    let (r2, loc2) = a.post("/projects", &format!("csrf={csrf}&name=Blog")).await.launch();
    assert_eq!(loc2, "/dashboard/");
    let host = format!("{r}.test.local");
    // Tenant host (<ref>.test.local) redirects all /dashboard/* requests into unified console UI
    assert_eq!(w.get(&host, "/dashboard/", "text/html").await.0, StatusCode::SEE_OTHER);
    assert!(a.get("/_cloud/switch.js").await.body.contains("Switch project"));
    assert_eq!(w.get(&host, "/_cloud/projects", "text/html").await.0, StatusCode::SEE_OTHER);
    for path in ["/dashboard/settings/projects", "/dashboard/settings/projects/"] {
        let response = a.get(path).await;
        assert_eq!(response.status, StatusCode::SEE_OTHER);
        assert_eq!(response.location(), format!("/projects?from={r2}"));
    }
    let chooser = a.get(&format!("/projects?from={r}")).await.body;
    assert!(chooser.contains(">Shop</button></h2><span class=current>Current") && chooser.contains(&format!("/projects/{r2}/open")));
    assert!(!b.get(&format!("/projects?from={r}")).await.body.contains("Shop"));
    assert_eq!(b.get(&format!("/_p/{r2}/platform/v1/me")).await.status, StatusCode::FORBIDDEN);
    assert_eq!(a.get(&format!("/_p/{r2}/platform/v1/me")).await.status, StatusCode::OK);
    assert!(a.get("/projects").await.body.contains("Free plan limit reached"));
    let third = a
        .post("/projects", &format!("csrf={csrf}&name=Third&password=dashpass123"))
        .await;
    assert!(third.body.contains("at most 2 projects"), "{}", third.body);

    // paused, it says so and is restored from here
    w.cloud.pause(&r).await.unwrap();
    let denied = b.post(&format!("/projects/{r}/restore"), &format!("csrf={bcsrf}")).await;
    assert_eq!(denied.status, StatusCode::NOT_FOUND);
    let paused = a.get("/projects").await.body;
    assert!(paused.contains("data-deadline") && paused.contains("name=next value=dashboard"));
    assert_eq!(w.state(&r), "paused");
    // A full account doesn't consume B's allowance, even for the same project name.
    let verify_b = link_in_mail(&w, "b@x.io", "Confirm your email");
    assert_eq!(b.get(&verify_b).await.location(), "/projects?m=verified");
    assert_eq!(
        b.post("/organizations/new", &format!("csrf={bcsrf}&name=Other"))
            .await
            .location(),
        "/projects?org=2"
    );
    let (rb, _) = b.post("/projects", &format!("csrf={bcsrf}&name=Shop")).await.launch();
    assert_eq!(
        a.get(&format!("/_p/{rb}/platform/v1/me")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_ne!(r, rb);
    assert!(b.get(&format!("/projects/{rb}")).await.body.contains("API keys"));
    assert_eq!(a.get(&format!("/projects/{rb}")).await.status, StatusCode::NOT_FOUND);
    assert!(!a.get("/projects").await.body.contains(&rb));
    let page = a.get(&format!("/projects/{r}")).await;
    assert!(page.body.contains("Restore project") && page.body.contains("Restore the project to see its keys"));
    let back = a.post(&format!("/projects/{r}/restore"), &format!("csrf={csrf}")).await;
    assert_eq!(back.location(), format!("/projects/{r}?m=restored"));
    assert_eq!(w.state(&r), "awake");
    assert!(w.cloud.pause(&r).await.unwrap());
    let restored = a
        .post(&format!("/projects/{r}/restore"), &format!("csrf={csrf}&next=dashboard"))
        .await;
    assert_eq!(restored.launch().0, r);
    assert_eq!(w.state(&r), "awake");

    // Another session can end independently without affecting `a`'s active session.
    let mut a2 = Browser::new(w.router);
    a2.post("/signin", "email=a%40x.io&password=password123").await;
    assert_eq!(a2.post(&format!("/_p/{r}/platform/v1/logout"), "").await.status, StatusCode::NO_CONTENT);
    assert_eq!(a2.get(&format!("/_p/{r}/platform/v1/me")).await.status, StatusCode::UNAUTHORIZED);
    // deleted only with its name typed
    let wrong = a
        .post(&format!("/projects/{r}/delete"), &format!("csrf={csrf}&confirm=shop"))
        .await;
    assert!(wrong.body.contains("Type the project"), "{}", wrong.body);
    let gone = a
        .post(&format!("/projects/{r}/delete"), &format!("csrf={csrf}&confirm=Shop"))
        .await;
    assert_eq!(gone.location(), "/projects?org=1&m=deleted");
    assert_eq!(a.get(&format!("/projects/{r}")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.state(&rb), "awake");
    assert!(w.cloud.get(&r).unwrap().unwrap().state == forkbase::saas::store::State::Deleted);

    // sign out; a wrong password; too many tries
    assert_eq!(a.post("/signout", &format!("csrf={csrf}")).await.location(), "/signin");
    assert!(a.cookie.is_none());
    assert_eq!(
        a.get(&format!("/_p/{r2}/platform/v1/me")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(a.get("/projects").await.location(), "/signin");
    let bad = a.post("/signin", "email=a%40x.io&password=wrongwrong").await;
    assert!(bad.body.contains("email or the password is wrong"));
    assert!(bad.body.contains("role=\"alert\"") && bad.body.contains("value=\"a@x.io\""));
    assert!(!bad.body.contains("wrongwrong"));
    for _ in 0..9 {
        a.post("/signin", "email=a%40x.io&password=wrongwrong").await;
    }
    assert!(
        a.post("/signin", "email=a%40x.io&password=password123")
            .await
            .body
            .contains("Too many tries")
    );
    w.clock.advance(16 * MIN);

    // forgot: a link by email (the same answer for an address with no account), a new password, old sessions ended
    let mut c = Browser::new(w.router);
    c.post("/signin", "email=a%40x.io&password=password123").await;
    let c_cookie = c.cookie.clone().unwrap();
    // (signed in, a form needs the session's token: asked for signed out)
    let mut d = Browser::new(w.router);
    assert!(
        d.post("/forgot", "email=nobody%40x.io")
            .await
            .body
            .contains("If an account has this email")
    );
    assert!(
        a.post("/forgot", "email=a%40x.io")
            .await
            .body
            .contains("If an account has this email")
    );
    let reset = link_in_mail(&w, "a@x.io", "Reset your");
    let token = reset.split("token=").nth(1).unwrap().to_string();
    assert!(a.get(&reset).await.body.contains("Set a new password"));
    let p = a
        .post("/reset", &format!("token={token}&password={}", enc("a new password")))
        .await;
    assert_eq!(p.location(), "/signin?m=reset");
    assert_eq!(
        a.post("/reset", &format!("token={token}&password={}", enc("another one!")))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    let mut old = Browser::new(w.router);
    old.cookie = Some(c_cookie);
    assert_eq!(
        old.get("/projects").await.location(),
        "/signin",
        "a new password ends every session"
    );
    assert!(
        a.post("/signin", "email=a%40x.io&password=password123")
            .await
            .body
            .contains("wrong")
    );
    let p = a
        .post("/signin", &format!("email=a%40x.io&password={}", enc("a new password")))
        .await;
    assert_eq!(p.location(), "/projects");
    let _ = std::fs::remove_dir_all(&w.root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn projects_send_auth_emails_through_the_signed_hook() {
    let w = world("hooks", 41500).await;
    let r = w
        .cloud
        .create("Shop", "o@x.io", "password123", None)
        .await
        .unwrap()
        .project
        .reference;
    let secret = w.cloud.get(&r).unwrap().unwrap().hook_secret.unwrap();
    assert!(secret.starts_with("v1,whsec_"));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(forkbase::saas::hooks::serve(l, w.cloud.clone()));
    let now = w.cloud.now().to_string();
    let send = |reference: String, to: &str, ts: String, sig: Option<String>| {
        let body = serde_json::json!({
            "user": { "email": to },
            "email_data": { "email_action_type": "signup", "link": "https://x/verify?token=abc", "token": "123456" }
        })
        .to_string();
        let sig = sig.unwrap_or_else(|| forkbase::saas::hooks::signature(&secret, "msg_1", &ts, body.as_bytes()).unwrap());
        async move {
            let client: hyper_util::client::legacy::Client<_, Full<Bytes>> =
                hyper_util::client::legacy::Client::builder(TokioExecutor::new()).build_http();
            let req = Request::post(format!("http://127.0.0.1:{port}/v1/hooks/send-email/{reference}"))
                .header("content-type", "application/json")
                .header("webhook-id", "msg_1")
                .header("webhook-timestamp", ts)
                .header("webhook-signature", format!("v1,{sig}"))
                .body(Full::new(Bytes::from(body)))
                .unwrap();
            let resp = client.request(req).await.unwrap();
            let s = resp.status();
            (
                s,
                String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).into_owned(),
            )
        }
    };
    // signed: sent, with the project's name and the link
    let (s, body) = send(r.clone(), "User@Y.io", now.clone(), None).await;
    assert_eq!((s, body.as_str()), (StatusCode::OK, "{}"));
    let (to, subject, text) = w.mails.0.lock().unwrap().last().unwrap().clone();
    assert_eq!((to.as_str(), subject.as_str()), ("user@y.io", "[Shop] Confirm your email"));
    assert!(text.contains("https://x/verify?token=abc") && text.contains("123456"));

    // a wrong signature, an old one, another project's name: refused, nothing sent
    let sent = w.mails.0.lock().unwrap().len();
    assert_eq!(
        send(r.clone(), "u@y.io", now.clone(), Some("AAAA".into())).await.0,
        StatusCode::UNAUTHORIZED
    );
    let old = (w.cloud.now() - 600).to_string();
    assert_eq!(send(r.clone(), "u@y.io", old, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        send("abcdefghijklmnopqrst".into(), "u@y.io", now.clone(), None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(w.mails.0.lock().unwrap().len(), sent);

    // five an hour to one address, then 429 (Forkbase passes it on to the app)
    for _ in 0..4 {
        assert_eq!(send(r.clone(), "user@y.io", now.clone(), None).await.0, StatusCode::OK);
    }
    let (s, body) = send(r.clone(), "user@y.io", now.clone(), None).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert!(body.contains("\"http_code\":429"), "{body}");
    let _ = std::fs::remove_dir_all(&w.root);
}

#[tokio::test]
async fn oauth_consent_limits_the_issued_mcp_token() {
    use base64::Engine;
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    let w = world_with(
        "consent",
        41850,
        "url_scheme = \"http\"\nconsole_url = \"http://app.test.local\"",
        "",
    )
    .await;
    let mut browser = Browser::new(w.router);
    browser
        .post("/signup", "email=owner%40example.test&password=password123")
        .await;
    let csrf = browser.get("/projects").await.csrf();
    browser
        .post("/organizations/new", &format!("csrf={csrf}&name=Studio"))
        .await;
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{}", w.router);
    let redirect = "http://127.0.0.1:5678/callback";
    let registration: Value = client
        .post(format!("{base}/oauth/register"))
        .header("host", CONSOLE)
        .json(&serde_json::json!({"redirect_uris":[redirect],"client_name":"Test client"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = registration["client_id"].as_str().unwrap();
    let verifier = "v".repeat(50);
    let challenge =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let params =
        format!("client_id={id}&redirect_uri={redirect}&code_challenge={challenge}&state=testing");

    for (scope, choice, granted) in [
        ("mcp:read", "read", "mcp:read"),
        ("", "read", "mcp:read"),
        ("mcp:admin", "read", "mcp:read"),
        (
            "mcp:admin+offline_access",
            "admin",
            "mcp:admin offline_access",
        ),
    ] {
        let page = browser.get(&format!(
            "/oauth/authorize?{params}&response_type=code&code_challenge_method=S256&scope={scope}"
        )).await;
        assert_eq!(page.status, StatusCode::OK);
        assert_eq!(
            page.body.contains("id=oauth-access"),
            scope.contains("mcp:admin")
        );
        let tag = page
            .body
            .split("name=consent value=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let form = format!(
            "{params}&csrf={}&consent={tag}&org_id=1&decision=approve&scope={scope}",
            page.csrf()
        );
        if scope == "mcp:read" {
            for changed in [form.clone(), form.replace("mcp:read", "mcp:admin")] {
                let denied = browser
                    .post("/oauth/authorize", &format!("{changed}&access=admin"))
                    .await;
                assert_eq!(denied.status, StatusCode::BAD_REQUEST);
                assert!(denied.location().is_empty());
            }
        }
        let approved = browser
            .post("/oauth/authorize", &format!("{form}&access={choice}"))
            .await;
        assert_eq!(approved.status, StatusCode::SEE_OTHER);
        let callback = url::Url::parse(approved.location()).unwrap();
        let code = callback.query_pairs().find(|(k, _)| k == "code").unwrap().1;
        let exchange = browser.post("/oauth/token", &format!(
            "grant_type=authorization_code&code={code}&client_id={id}&redirect_uri={redirect}&code_verifier={verifier}"
        )).await;
        assert_eq!(exchange.status, StatusCode::OK);
        let tokens: Value = serde_json::from_str(&exchange.body).unwrap();
        assert_eq!(tokens["scope"], granted);
        assert_eq!(
            tokens["refresh_token"].is_string(),
            granted.contains("offline_access")
        );
        let tools: Value = client
            .post(format!("{base}/mcp"))
            .header("host", CONSOLE)
            .bearer_auth(tokens["access_token"].as_str().unwrap())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tools = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(
            tools.iter().any(|t| t["name"] == "execute_sql"),
            choice == "admin"
        );
    }
}

#[tokio::test]
async fn usage_excludes_errors_from_success_count() {
    let w = world_with(
        "usage",
        41950,
        "url_scheme = \"http\"\nconsole_url = \"http://app.test.local\"",
        "",
    )
    .await;
    let mut browser = Browser::new(w.router);
    browser
        .post("/signup", "email=owner%40example.test&password=password123")
        .await;
    let csrf = browser.get("/projects").await.csrf();
    browser
        .post("/organizations/new", &format!("csrf={csrf}&name=Studio"))
        .await;
    let (r, _) = browser
        .post("/projects", &format!("csrf={csrf}&org=1&name=Usage"))
        .await
        .launch();
    let now = w.cloud.now();
    let store = forkbase::saas::store::Store::open(&w.cloud.config.state_db).unwrap();
    store
        .save_hours(&[((r.clone(), now / 3600), (10, 3))].into(), now)
        .unwrap();
    let page = browser.get("/usage?org=1").await;
    assert!(page.body.contains("OK (7)") && page.body.contains("4xx / 5xx errors (3)"));
    w.cloud.delete(&r).await.unwrap();
}
