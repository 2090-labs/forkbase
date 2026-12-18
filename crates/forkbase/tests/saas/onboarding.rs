//! From sign-up to a working project: the first project with no set-up before it, what a project starts with,
//! teammates asked by email, two projects open at once, and text that says only what this server does.

use crate::common::*;
use crate::console::{Browser, SMTP, link_in_mail};
use forkbase::saas::{
    archive, mail, router,
    runtime::Native,
    service::{Cloud, SystemClock},
    store::Store,
    templates,
};
use hyper::StatusCode;
use serde_json::{Value, json};
use std::sync::Arc;

/// The console's registry, opened beside the server's own connection.
fn db(w: &World) -> Store {
    Store::open(&w.root.join("state.db")).unwrap()
}

const TOP: &str = "url_scheme = \"http\"\nconsole_url = \"http://app.test.local\"";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_first_project_needs_no_organization_first() {
    let w = world_with("first", 42100, TOP, "").await;
    let mut a = Browser::new(w.router);
    a.post("/signup", "email=maya.o%40example.test&password=password123").await;
    let page = a.get("/projects").await;
    assert!(page.body.contains("<h1>Create your first project</h1>"), "{}", page.body);
    for t in &templates::TEMPLATES {
        assert!(page.body.contains(&format!("value=\"{}\"", t.key)), "{}", t.key);
    }
    // the address is the server's to pick: the page doesn't make one up from the name
    assert!(page.body.contains("://&lt;project&nbsp;id&gt;.test.local"));
    // looking makes nothing
    let id = db(&w).account_by_email("maya.o@example.test").unwrap().unwrap().id;
    assert!(db(&w).organizations(id).unwrap().is_empty());

    let csrf = page.csrf();
    // what was typed comes back with the reason
    let bad = a.post("/projects", &format!("csrf={csrf}&name=Shop&template=nope")).await;
    assert!(bad.body.contains("Pick one of the starting points") && bad.body.contains("value=\"Shop\""), "{}", bad.body);
    let bad = a.post("/projects", &format!("csrf={csrf}&name=&template=rag")).await;
    assert!(bad.body.contains("value=\"rag\" checked"), "{}", bad.body);
    assert!(db(&w).organizations(id).unwrap().is_empty());

    let (r, _) = a.post("/projects", &format!("csrf={csrf}&name=Shop&template=agent")).await.launch();
    let orgs = db(&w).organizations(id).unwrap();
    assert_eq!(orgs.len(), 1);
    assert_eq!(orgs[0].name, "maya.o's workspace");
    assert_eq!(w.cloud.get(&r).unwrap().unwrap().org_id, Some(orgs[0].id));
    // the next one goes in the same organization
    a.post("/projects", &format!("csrf={csrf}&org={}&name=Blog", orgs[0].id)).await.launch();
    assert_eq!(db(&w).organizations(id).unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn teammates_are_asked_by_email_and_join_once_it_is_confirmed() {
    let w = world_with("invites", 42120, TOP, SMTP).await;
    let mut a = Browser::new(w.router);
    a.post("/signup", "email=owner%40x.io&password=password123").await;
    let link = link_in_mail(&w, "owner@x.io", "Confirm your email");
    a.get(&link).await;
    let csrf = a.get("/projects").await.csrf();
    let (r, _) = a.post("/projects", &format!("csrf={csrf}&name=Shop")).await.launch();
    let id = db(&w).account_by_email("owner@x.io").unwrap().unwrap().id;
    let org = db(&w).organizations(id).unwrap()[0].id;
    let ask = |email: &str, role: &str| format!("csrf={csrf}&org={org}&email={}&role={role}", email.replace('@', "%40"));
    let to = |m: &str| format!("/organizations?org={org}&m={m}");

    assert_eq!(a.post("/organizations/members", &ask("nonsense", "admin")).await.location(), to("missing"));
    assert_eq!(a.post("/organizations/members", &ask("owner@x.io", "admin")).await.location(), to("member"));
    assert_eq!(a.post("/organizations/members", &ask("New@x.io", "admin")).await.location(), to("invited"));
    let sent = w.mails.0.lock().unwrap().last().unwrap().clone();
    assert_eq!((sent.0.as_str(), sent.1.as_str()), ("new@x.io", "owner@x.io invited you to Forkbase Cloud"));
    assert!(sent.2.contains("http://app.test.local/signup") && sent.2.contains("new@x.io"), "{}", sent.2);
    let listed = a.get(&format!("/organizations?org={org}")).await.body;
    assert!(listed.contains("Waiting to join") && listed.contains("new@x.io"));

    // signing up isn't enough: whoever asks for the address must hold it
    let mut b = Browser::new(w.router);
    b.post("/signup", "email=new%40x.io&password=password123").await;
    assert!(!b.get("/projects").await.body.contains("Shop"));
    assert!(db(&w).organizations(db(&w).account_by_email("new@x.io").unwrap().unwrap().id).unwrap().is_empty());
    let link = link_in_mail(&w, "new@x.io", "Confirm your email");
    b.get(&link).await;
    let joined = b.get("/projects").await;
    assert!(joined.body.contains("Shop"), "{}", joined.body);
    let bcsrf = joined.csrf();
    b.post(&format!("/projects/{r}/open"), &format!("csrf={bcsrf}")).await.launch();
    let listed = a.get(&format!("/organizations?org={org}")).await.body;
    assert!(!listed.contains("Waiting to join") && listed.contains("new@x.io"));
    // in someone else's organization only, a member still can't make projects there or invite
    assert_eq!(b.post("/projects", &format!("csrf={bcsrf}&org={org}&name=Mine")).await.status, StatusCode::NOT_FOUND);
    let steal = format!("csrf={bcsrf}&org={org}&email=c%40x.io&role=admin");
    assert_eq!(b.post("/organizations/members", &steal).await.status, StatusCode::NOT_FOUND);

    // canceled, or past its time, an invite lets nobody in
    for (email, expire) in [("gone@x.io", false), ("late@x.io", true)] {
        a.post("/organizations/members", &ask(email, "viewer")).await;
        if expire {
            w.clock.advance(14 * DAY + 1);
            a.post("/signin", "email=owner%40x.io&password=password123").await;
            let page = a.get(&format!("/organizations?org={org}")).await;
            assert!(page.body.contains("Invite expired"), "{}", page.body);
        } else {
            let invite = db(&w).invites(org).unwrap()[0].id;
            let cancel = format!("org={org}&invite={invite}");
            assert_eq!(
                b.post("/organizations/uninvite", &format!("csrf={bcsrf}&{cancel}")).await.status,
                StatusCode::NOT_FOUND
            );
            let done = a.post("/organizations/uninvite", &format!("csrf={csrf}&{cancel}")).await;
            assert_eq!(done.location(), to("canceled"));
        }
        let mut c = Browser::new(w.router);
        let enc = email.replace('@', "%40");
        c.post("/signup", &format!("email={enc}&password=password123")).await;
        let link = link_in_mail(&w, email, "Confirm your email");
        c.get(&link).await;
        assert!(!c.get("/projects").await.body.contains("Shop"), "{email}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_projects_open_at_once_keep_apart() {
    let w = world_with("tabs", 42140, TOP, "").await;
    let mut a = Browser::new(w.router);
    a.post("/signup", "email=demo%40example.test&password=password123").await;
    let csrf = a.get("/projects").await.csrf();
    let (one, _) = a.post("/projects", &format!("csrf={csrf}&name=One")).await.launch();
    let (two, _) = a.post("/projects", &format!("csrf={csrf}&org=1&name=Two")).await.launch();
    // the address decides, not the project opened last
    for r in [&one, &two, &one] {
        let page = a.get(&format!("/dashboard/?project={r}")).await;
        assert!(page.body.contains(&format!("data-ref=\"{r}\"")), "{}", page.body);
        assert_eq!(page.headers["referrer-policy"], "same-origin");
    }
    // a link that lost the address still belongs to the page it was on
    let from = |r: &str| format!("http://app.test.local/dashboard/sql/?project={r}");
    a.project = Some(one.clone());
    let page = a.get_from("/dashboard/tables/", &from(&two)).await;
    assert!(!page.body.contains(&one), "{}", page.body);
    assert_eq!(a.get_from("/_cloud/projects", &from(&one)).await.location(), format!("/projects?from={one}"));
    assert_eq!(a.get_from("/_cloud/team", &from(&two)).await.location(), format!("/organizations?from={two}"));
    // another site's page names nothing
    let outside = a.get_from("/_cloud/projects", &format!("http://evil.example/dashboard/?project={one}")).await;
    assert_ne!(outside.location(), format!("/projects?from={one}"));
    let (host, path) = (format!("{one}.test.local"), "/_cloud/team");
    assert_eq!(w.get(&host, path, "text/html").await.0, StatusCode::SEE_OTHER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn help_says_what_this_server_does_with_idle_projects() {
    let sleeps = world_with("idle", 42160, TOP, "").await;
    let stays = world_with("resident", 42180, TOP, "[plans.free]\nmemory_mb = 512\ncpus = 0.5\nsleeps = false").await;
    for (w, awake) in [(&sleeps, false), (&stays, true)] {
        let mut a = Browser::new(w.router);
        a.post("/signup", "email=demo%40example.test&password=password123").await;
        let csrf = a.get("/projects").await.csrf();
        a.post("/projects", &format!("csrf={csrf}&name=One")).await.launch();
        let help = a.get("/help").await.body;
        assert_eq!(help.contains("Projects stay awake without traffic"), awake);
        assert_eq!(help.contains("it is paused and archived"), !awake);
        assert!(help.contains("Run the sample agent"));
    }
}

/// The projects page asks each running project what waits for a person. Being looked at is not being used.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_projects_page_keeps_no_project_awake() {
    let w = world_with("glance", 42190, &format!("{TOP}\nsleep_after_s = 900"), "").await;
    let mut a = Browser::new(w.router);
    a.post("/signup", "email=demo%40example.test&password=password123").await;
    let csrf = a.get("/projects").await.csrf();
    let (r, _) = a.post("/projects", &format!("csrf={csrf}&name=One")).await.launch();
    let glance = || async {
        let res = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{}/_p/{r}/platform/v1/project", w.router))
            .header("host", "app.test.local")
            .header("cookie", format!("fbc_session={}", a.cookie.as_ref().unwrap()))
            .header("x-forkbase-glance", "1")
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        res.bytes().await.unwrap(); // the request holds the project until its answer is read
        status
    };
    w.clock.advance(10 * MIN);
    assert_eq!(glance().await, 200);
    w.clock.advance(6 * MIN);
    w.cloud.sweep().await;
    assert_eq!(w.state(&r), "asleep");
    assert_eq!(glance().await, 204);
    assert_eq!(w.state(&r), "asleep");
}

/// Each starting point's SQL, and the sample the dashboard's Overview page runs, on the engine projects run on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn starting_points_and_the_sample_run_work_on_the_engine() {
    if fb_engine::find_bin(None).is_err() {
        assert!(std::env::var_os("FORKBASE_E2E_REQUIRED").is_none(), "Chronos required");
        return;
    }
    let root = std::env::temp_dir().join(fb_core::id("forkbase-saas-"));
    std::fs::create_dir_all(root.join("data")).unwrap();
    let mut cfg = config(&root, 42200, "", "");
    cfg.local_development = true;
    cfg.base_domain = "localhost".into();
    cfg.listen = "127.0.0.1:8080".into();
    let env = &mut cfg.plans.get_mut("free").unwrap().env;
    env.insert("FORKBASE_BIN".into(), env!("CARGO_BIN_EXE_forkbase").into());
    let store = Store::open(&cfg.state_db).unwrap();
    let owner = store.create_account("one@example.test", "test", 1, true).unwrap().unwrap();
    let org = store.new_org(owner, "First").unwrap().unwrap();
    let cloud = Cloud::new(
        cfg.clone(),
        store,
        Arc::new(Native::new(&cfg).unwrap()),
        Arc::from(archive::from_config(&cfg.archive)),
        Arc::new(mail::Log),
        Arc::new(SystemClock),
    );
    cloud.reconcile().await.unwrap();
    let listen = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = tokio::spawn(router::serve(listen, cloud.clone()));
    let made = cloud.create("One", "one@example.test", "password123", Some((owner, org))).await.unwrap();
    let key = made.keys["service_role"].as_str().unwrap().to_string();
    let base = format!("http://127.0.0.1:{}", made.project.port);
    let client = reqwest::Client::new();
    let call = |method: reqwest::Method, path: &str, body: Value| {
        let req = client.request(method, format!("{base}{path}")).header("apikey", &key).bearer_auth(&key).json(&body);
        async move {
            let res = req.send().await.unwrap();
            let status = res.status();
            let text = res.text().await.unwrap();
            assert!(status.is_success(), "{status}: {text}");
            (status.as_u16(), serde_json::from_str::<Value>(&text).unwrap_or_default())
        }
    };
    let (post, put, get, delete) = (reqwest::Method::POST, reqwest::Method::PUT, reqwest::Method::GET, reqwest::Method::DELETE);

    // the first the way the console adds it; the rest beside it, as later migrations
    let first = templates::find("agent").unwrap();
    templates::apply(made.project.port, &key, first).await.unwrap();
    let again = templates::apply(made.project.port, &key, templates::find("rag").unwrap()).await;
    assert!(again.is_err(), "a version is applied once");
    for (n, sql) in [
        include_str!("../../assets/saas/templates/support.sql"),
        include_str!("../../assets/saas/templates/rag.sql"),
        include_str!("../../assets/saas/templates/saas.sql"),
    ]
    .into_iter()
    .enumerate()
    {
        let body = json!({ "version": format!("000{}", n + 2), "name": "more", "sql": sql });
        call(post.clone(), "/platform/v1/migrations", body).await;
    }
    for (table, rows) in [("tasks", 3), ("customers", 2), ("tickets", 2), ("ticket_messages", 2), ("document_chunks", 0), ("projects", 0)] {
        let (_, got) = call(get.clone(), &format!("/rest/v1/{table}?select=id"), Value::Null).await;
        assert_eq!(got.as_array().unwrap().len(), rows, "{table}");
    }
    // the knowledge base answers by nearness
    let near = |x: f32| json!((0..1536).map(|i| if i == 0 { x } else { 1.0 - x }).collect::<Vec<f32>>()).to_string();
    let sql = format!(
        "insert into documents (title) values ('Notes');
         insert into document_chunks (document_id, content, embedding) select id, 'near', '{}' from documents;
         insert into document_chunks (document_id, content, embedding) select id, 'far', '{}' from documents;",
        near(1.0),
        near(0.0)
    );
    call(post.clone(), "/platform/v1/sql", json!({ "query": sql })).await;
    let (_, hits) = call(post.clone(), "/rest/v1/rpc/match_chunks", json!({ "query": near(1.0), "k": 1 })).await;
    assert_eq!(hits[0]["content"], "near", "{hits}");

    // people see their own teams and nobody else's
    let anon = made.keys["anon"].as_str().unwrap();
    let mut people = vec![];
    for who in ["ana", "ben"] {
        let body = json!({ "email": format!("{who}@example.test"), "password": "password123", "email_confirm": true });
        call(post.clone(), "/auth/v1/admin/users", body).await;
        let signed: Value = client
            .post(format!("{base}/auth/v1/token?grant_type=password"))
            .header("apikey", anon)
            .json(&json!({ "email": format!("{who}@example.test"), "password": "password123" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        people.push((signed["access_token"].as_str().unwrap().to_string(), signed["user"]["id"].as_str().unwrap().to_string()));
    }
    let as_person = |n: usize, method: reqwest::Method, path: &str, body: Value| {
        let req = client
            .request(method, format!("{base}{path}"))
            .header("apikey", anon)
            .header("prefer", "return=representation")
            .bearer_auth(&people[n].0)
            .json(&body);
        async move {
            let res = req.send().await.unwrap();
            (res.status().as_u16(), res.json::<Value>().await.unwrap_or_default())
        }
    };
    let (code, team) = as_person(0, post.clone(), "/rest/v1/teams", json!({ "name": "Ana's" })).await;
    assert_eq!(code, 201, "{team}");
    let team = team[0]["id"].as_str().unwrap().to_string();
    let join = |user: &str| json!({ "team_id": team, "user_id": user, "role": "member" });
    let (code, e) = as_person(1, post.clone(), "/rest/v1/team_members", join(&people[1].1)).await;
    assert!(code >= 400, "nobody lets themself in: {code} {e}");
    let (code, e) = as_person(0, post.clone(), "/rest/v1/team_members", join(&people[0].1)).await;
    assert_eq!(code, 201, "{e}");
    let (code, e) = as_person(0, post.clone(), "/rest/v1/projects", json!({ "team_id": team, "name": "Site" })).await;
    assert_eq!(code, 201, "{e}");
    for (n, seen) in [(0, 1), (1, 0)] {
        for table in ["teams", "projects"] {
            let (code, rows) = as_person(n, get.clone(), &format!("/rest/v1/{table}?select=name"), Value::Null).await;
            assert_eq!((code, rows.as_array().map(Vec::len)), (200, Some(seen)), "{n} {table}: {rows}");
        }
    }

    // the sample: the same calls as dashboard/components/first-run.tsx, with its own SQL
    let page = include_str!("../../../../dashboard/components/first-run.tsx");
    let make = page.split("const MAKE = `").nth(1).unwrap().split('`').next().unwrap().replace("${TABLE}", "sample_tickets");
    for _ in 0..2 {
        call(post.clone(), "/platform/v1/sql", json!({ "query": make })).await;
    }
    let policy = json!({ "toml": "# the sample\nreview_tables = [\"sample_tickets\"]\n" });
    call(put.clone(), "/agents/v1/policies/sample_review", policy).await;
    let agent = json!({ "name": "sample_agent", "policy": "sample_review" });
    call(post.clone(), "/agents/v1/agents", agent).await;
    let status = |id: &str| {
        let req = call(get.clone(), &format!("/agents/v1/runs/{id}"), Value::Null);
        async move { req.await.1["status"].as_str().unwrap().to_string() }
    };
    let mut runs = vec![];
    for _ in 0..2 {
        let (_, run) = call(post.clone(), "/agents/v1/runs", json!({ "agent": "sample_agent", "intent": "Close them" })).await;
        let id = run["id"].as_str().unwrap().to_string();
        let sql = "update sample_tickets set status = 'closed' where status = 'answered'";
        call(post.clone(), &format!("/agents/v1/runs/{id}/sql"), json!({ "sql": sql })).await;
        call(post.clone(), &format!("/agents/v1/runs/{id}/propose"), json!({})).await;
        assert_eq!(status(&id).await, "held");
        runs.push(id);
    }
    let closed = "/rest/v1/sample_tickets?status=eq.closed&select=id";
    assert_eq!(call(get.clone(), closed, Value::Null).await.1.as_array().unwrap().len(), 0);
    call(post.clone(), &format!("/agents/v1/runs/{}/approve", runs[0]), json!({})).await;
    assert_eq!(status(&runs[0]).await, "merged");
    assert_eq!(call(get.clone(), closed, Value::Null).await.1.as_array().unwrap().len(), 2);
    // and taken away again
    call(post.clone(), &format!("/agents/v1/runs/{}/reject", runs[1]), json!({ "reason": "The sample was removed" })).await;
    call(delete.clone(), "/agents/v1/agents/sample_agent", Value::Null).await;
    call(delete.clone(), "/agents/v1/policies/sample_review", Value::Null).await;
    call(post.clone(), "/platform/v1/sql", json!({ "query": "drop table if exists sample_tickets" })).await;

    server.abort();
    cloud.delete(&made.project.reference).await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
