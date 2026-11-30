//! The REST API (`/rest/v1`) and realtime (`/realtime/v1`) end to end, the same flow in both database modes: two
//! people and the anon and service keys against tables with grants and row-level security; filters, order, paging,
//! counts, embedding, single objects, upserts, updates and deletes; then changes over a WebSocket, checked against
//! each subscriber's policies, and broadcasts between sockets.

mod common;

use cb_core::DbMode;
use common::*;
use futures_util::{SinkExt, StreamExt};
use reqwest::Method as M;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

struct Res {
    status: u16,
    range: Option<String>,
    body: Value,
}

impl T {
    async fn call(&self, method: M, path: &str, key: &str, bearer: Option<&str>, headers: &[(&str, &str)], body: Option<Value>) -> Res {
        let mut r = self.http.request(method, format!("{}{path}", self.base)).header("apikey", key);
        if let Some(b) = bearer {
            r = r.bearer_auth(b);
        }
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let status = res.status().as_u16();
        let range = res.headers().get("content-range").map(|v| v.to_str().unwrap().to_string());
        let text = res.text().await.unwrap();
        let body = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
        Res { status, range, body }
    }

    /// GET `/rest/v1/<path>` as `who` (a person's token, or None for the key alone).
    async fn get(&self, path: &str, key: &str, who: Option<&str>) -> Res {
        self.call(M::GET, &format!("/rest/v1/{path}"), key, who, &[], None).await
    }

    async fn ids(&self, path: &str, key: &str, who: Option<&str>) -> Vec<String> {
        let r = self.get(path, key, who).await;
        assert_eq!(r.status, 200, "{path}: {}", r.body);
        r.body.as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect()
    }

    async fn person(&self, email: &str) -> (String, String) {
        let r = self
            .call(M::POST, "/auth/v1/signup", &self.anon, None, &[], Some(json!({"email": email, "password": "correct horse"})))
            .await;
        assert_eq!(r.status, 201, "{}", r.body);
        (r.body["access_token"].as_str().unwrap().to_string(), r.body["user"]["id"].as_str().unwrap().to_string())
    }
}

const REP: (&str, &str) = ("prefer", "return=representation");

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws(addr: std::net::SocketAddr, key: &str) -> Ws {
    let (s, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/realtime/v1/websocket?apikey={key}&vsn=1.0.0"))
        .await
        .expect("websocket");
    s
}

async fn send(s: &mut Ws, v: Value) {
    s.send(Message::Text(v.to_string().into())).await.unwrap();
}

/// The next message for which `want` holds (others are skipped), within 10 s.
async fn wait(s: &mut Ws, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let m = tokio::time::timeout_at(deadline, s.next()).await.unwrap_or_else(|_| panic!("no {what} within 10 s"));
        let Some(Ok(Message::Text(t))) = m else { continue };
        let v: Value = serde_json::from_str(&t).unwrap();
        if want(&v) {
            return v;
        }
    }
}

/// No message for which `want` holds arrives within `ms`.
async fn quiet(s: &mut Ws, ms: u64, want: impl Fn(&Value) -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(ms);
    while let Ok(m) = tokio::time::timeout_at(deadline, s.next()).await {
        if let Some(Ok(Message::Text(t))) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            assert!(!want(&v), "unexpected: {v}");
        }
    }
}

async fn join(s: &mut Ws, topic: &str, config: Value, token: Option<&str>) -> Value {
    let mut p = json!({"config": config});
    if let Some(t) = token {
        p["access_token"] = json!(t);
    }
    send(s, json!({"topic": topic, "event": "phx_join", "payload": p, "ref": "1", "join_ref": "1"})).await;
    let t = topic.to_string();
    wait(s, "join reply", move |v| v["event"] == "phx_reply" && v["topic"] == t.as_str()).await
}

fn change(v: &Value) -> bool {
    v["event"] == "postgres_changes"
}

async fn flow(r: &chronobase::Running) {
    let t = T {
        base: format!("http://{}", r.addr),
        http: reqwest::Client::new(),
        anon: r.keys.anon.clone(),
        service: r.keys.service_role.clone(),
    };
    let (anon, service) = (t.anon.clone(), t.service.clone());
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, bob_id) = t.person("bob@example.com").await;

    // ---- the app's tables, closed until granted ----
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(
        "create table public.notes (id text primary key, owner text not null, body text, n integer, created bigint not null default 0);
         create table public.tags (id text primary key, note_id text not null references public.notes(id), name text not null);
         grant select on public.notes, public.tags to anon;
         grant select, insert, update, delete on public.notes, public.tags to authenticated;
         alter table public.notes enable row level security;
         create policy readable on public.notes for select to anon using (body not like 'secret%');
         create policy own on public.notes for all to authenticated using (owner = auth.uid()) with check (owner = auth.uid());",
    )
    .await
    .unwrap();
    drop(c);

    let res = t.get("", &anon, None).await;
    assert_eq!(res.status, 200, "{}", res.body);
    assert!(res.body["tables"].as_array().unwrap().iter().any(|x| x["name"] == "notes"), "{}", res.body);
    let res = t.http.get(format!("{}/rest/v1/notes", t.base)).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 401, "every call carries an API key");

    // ---- inserts, under each caller's policies ----
    let res = t.call(M::POST, "/rest/v1/notes", &anon, Some(&ann), &[REP], Some(json!({"id": "n1", "owner": ann_id, "body": "hello", "n": 1}))).await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(res.body[0]["id"], "n1");
    assert_eq!(res.body[0]["created"], 0, "the default filled in");
    let res = t.call(M::POST, "/rest/v1/notes", &anon, Some(&ann), &[], Some(json!({"id": "x", "owner": bob_id, "body": "forged"}))).await;
    assert_eq!((res.status, res.body["code"].as_str()), (403, Some("42501")), "a row for someone else: {}", res.body);
    let res = t.call(M::POST, "/rest/v1/notes", &anon, None, &[], Some(json!({"id": "x", "owner": "nobody"}))).await;
    assert_eq!(res.status, 401, "anon may not insert: {}", res.body);
    let res = t
        .call(M::POST, "/rest/v1/notes", &anon, Some(&ann), &[], Some(json!([
            {"id": "n2", "owner": ann_id, "body": "secret plans", "n": 2},
            {"id": "n3", "owner": ann_id, "body": "third", "n": 3}
        ])))
        .await;
    assert_eq!((res.status, &res.body), (201, &Value::Null), "return=minimal by default");
    assert_eq!(res.range.as_deref(), Some("0-1/*"));
    let res = t.call(M::POST, "/rest/v1/notes", &anon, Some(&bob), &[], Some(json!({"id": "b1", "owner": bob_id, "body": "bob's", "n": 10}))).await;
    assert_eq!(res.status, 201, "{}", res.body);

    // ---- reads: each sees what their policies show ----
    assert_eq!(t.ids("notes", &anon, Some(&ann)).await, ["n1", "n2", "n3"]);
    assert_eq!(t.ids("notes", &anon, Some(&bob)).await, ["b1"]);
    assert_eq!(t.ids("notes", &anon, None).await, ["b1", "n1", "n3"], "anon: no secrets");
    assert_eq!(t.ids("notes", &service, None).await, ["b1", "n1", "n2", "n3"], "the service key bypasses policies");

    // ---- filters, order, paging, counts ----
    assert_eq!(t.ids("notes?n=gt.1&order=n.desc", &service, None).await, ["b1", "n3", "n2"]);
    assert_eq!(t.ids("notes?id=in.(n1,b1)", &service, None).await, ["b1", "n1"]);
    assert_eq!(t.ids("notes?body=ilike.*HELLO*", &service, None).await, ["n1"]);
    assert_eq!(t.ids("notes?or=(n.eq.1,n.eq.10)", &service, None).await, ["b1", "n1"]);
    assert_eq!(t.ids("notes?body=is.null", &service, None).await, Vec::<String>::new());
    assert_eq!(t.ids("notes?n=not.eq.1&n=lt.10", &service, None).await, ["n2", "n3"]);
    let res = t.call(M::GET, "/rest/v1/notes?order=id&limit=2&offset=1", &service, None, &[("prefer", "count=exact")], None).await;
    assert_eq!(res.status, 200);
    assert_eq!(res.body.as_array().unwrap().len(), 2);
    assert_eq!(res.range.as_deref(), Some("1-2/4"));
    let res = t.call(M::GET, "/rest/v1/notes?order=id", &service, None, &[("range", "0-0")], None).await;
    assert_eq!((res.body.as_array().unwrap().len(), res.range.as_deref()), (1, Some("0-0/*")));
    let res = t.get("notes?select=id,words:body&id=eq.n1", &service, None).await;
    assert_eq!(res.body, json!([{"id": "n1", "words": "hello"}]));

    // ---- one object ----
    let one = ("accept", "application/vnd.pgrst.object+json");
    let res = t.call(M::GET, "/rest/v1/notes?id=eq.n1", &anon, Some(&ann), &[one], None).await;
    assert_eq!((res.status, res.body["id"].as_str()), (200, Some("n1")));
    let res = t.call(M::GET, "/rest/v1/notes?id=in.(n1,n2)", &anon, Some(&ann), &[one], None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (406, Some("PGRST116")));

    // ---- embedding, both ways ----
    let res = t.call(M::POST, "/rest/v1/tags", &anon, Some(&ann), &[], Some(json!([{"id": "t1", "note_id": "n1", "name": "red"}, {"id": "t2", "note_id": "n1", "name": "blue"}]))).await;
    assert_eq!(res.status, 201, "{}", res.body);
    let res = t.get("notes?select=id,tags(name)&id=eq.n1", &anon, Some(&ann)).await;
    assert_eq!(res.status, 200, "{}", res.body);
    let mut names: Vec<&str> = res.body[0]["tags"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["blue", "red"]);
    let res = t.get("tags?select=name,note:notes(body)&id=eq.t1", &anon, None).await;
    assert_eq!(res.body, json!([{"name": "red", "note": {"body": "hello"}}]), "anon sees n1 through the embed");
    let res = t.get("tags?select=name,notes(body)&id=eq.t1", &anon, Some(&bob)).await;
    assert_eq!(res.body, json!([{"name": "red", "notes": null}]), "the embedded row is under Bob's policies too");

    // ---- updates ----
    let res = t.call(M::PATCH, "/rest/v1/notes?id=eq.n1", &anon, Some(&ann), &[REP], Some(json!({"body": "changed"}))).await;
    assert_eq!((res.status, res.body[0]["body"].as_str()), (200, Some("changed")), "{}", res.body);
    let res = t.call(M::PATCH, "/rest/v1/notes?id=eq.b1", &anon, Some(&ann), &[REP], Some(json!({"body": "mine now"}))).await;
    assert_eq!((res.status, &res.body), (200, &json!([])), "Bob's row isn't Ann's to change");
    let res = t.call(M::PATCH, "/rest/v1/notes", &anon, Some(&ann), &[], Some(json!({"body": "all"}))).await;
    assert_eq!((res.status, res.body["code"].as_str()), (400, Some("PGRST100")), "an update needs a filter");
    let res = t.call(M::PATCH, "/rest/v1/notes?id=eq.n1", &anon, Some(&ann), &[], Some(json!({"owner": bob_id}))).await;
    assert_eq!(res.status, 403, "giving a row away breaks the with-check: {}", res.body);

    // ---- upserts ----
    let res = t
        .call(M::POST, "/rest/v1/notes", &service, None, &[("prefer", "resolution=merge-duplicates,return=representation")], Some(json!([{"id": "n1", "owner": ann_id, "body": "merged", "n": 1}, {"id": "s1", "owner": "system", "body": "new", "n": 5}])))
        .await;
    assert_eq!(res.status, 201, "{}", res.body);
    assert_eq!(t.get("notes?id=eq.n1&select=body", &service, None).await.body, json!([{"body": "merged"}]));
    let res = t.call(M::POST, "/rest/v1/notes", &service, None, &[], Some(json!({"id": "n1", "owner": ann_id}))).await;
    assert_eq!((res.status, res.body["code"].as_str()), (409, Some("23505")));
    let res = t.call(M::POST, "/rest/v1/notes", &service, None, &[("prefer", "resolution=ignore-duplicates")], Some(json!({"id": "n1", "owner": ann_id, "body": "ignored"}))).await;
    assert_eq!(res.status, 201);
    assert_eq!(t.get("notes?id=eq.n1&select=body", &service, None).await.body, json!([{"body": "merged"}]));

    // ---- deletes ----
    let res = t.call(M::DELETE, "/rest/v1/notes?id=eq.n3", &anon, Some(&ann), &[], None).await;
    assert_eq!((res.status, res.range.as_deref()), (204, Some("0-0/*")), "{}", res.body);
    let res = t.call(M::DELETE, "/rest/v1/notes?id=eq.b1", &anon, Some(&ann), &[REP], None).await;
    assert_eq!(res.body, json!([]), "not Ann's to delete");
    assert_eq!(t.ids("notes", &service, None).await, ["b1", "n1", "n2", "s1"]);

    // ---- mistakes are named ----
    let res = t.get("nope", &anon, None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (404, Some("PGRST205")));
    let res = t.get("notes?nope=eq.1", &anon, None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (400, Some("PGRST204")));
    let res = t.get("notes?n=sideways.1", &anon, None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (400, Some("PGRST100")));
    let res = t.get("notes?n=eq.not-a-number", &anon, None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (400, Some("22P02")), "{}", res.body);
    let res = t.call(M::GET, "/rest/v1/notes", &anon, None, &[("accept-profile", "auth")], None).await;
    assert_eq!(res.status, 406, "Chronobase's own schemas are not served");
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create table public.later (id text primary key); grant select on public.later to anon").await.unwrap();
    drop(c);
    assert_eq!(t.get("later", &anon, None).await.status, 200, "a table made while running is served");

    // ---- realtime: which tables send changes ----
    let res = t.call(M::POST, "/realtime/v1/tables", &anon, None, &[], Some(json!({"table": "notes"}))).await;
    assert_eq!(res.status, 403, "only the service key turns it on");
    let res = t.call(M::POST, "/realtime/v1/tables", &service, None, &[], Some(json!({"table": "notes"}))).await;
    assert_eq!(res.status, 201, "{}", res.body);
    let res = t.call(M::GET, "/realtime/v1/tables", &service, None, &[], None).await;
    assert_eq!(res.body["tables"], json!(["public.notes"]));

    // ---- changes, as each subscriber may see them ----
    let mut a = ws(r.addr, &anon).await;
    send(&mut a, json!({"topic": "phoenix", "event": "heartbeat", "payload": {}, "ref": "h1"})).await;
    let hb = wait(&mut a, "heartbeat reply", |v| v["ref"] == "h1").await;
    assert_eq!(hb["payload"]["status"], "ok");
    let bad = join(&mut a, "realtime:tags", json!({"postgres_changes": [{"event": "*", "schema": "public", "table": "tags"}]}), Some(&ann)).await;
    assert_eq!(bad["payload"]["status"], "error", "tags doesn't send changes: {bad}");
    let ok = join(&mut a, "realtime:notes", json!({"broadcast": {"self": false}, "presence": {"key": ""}, "postgres_changes": [{"event": "*", "schema": "public", "table": "notes"}]}), Some(&ann)).await;
    assert_eq!(ok["payload"]["status"], "ok", "{ok}");
    let binding = ok["payload"]["response"]["postgres_changes"][0].clone();
    assert_eq!((binding["event"].as_str(), binding["table"].as_str()), (Some("*"), Some("notes")));
    assert!(binding.get("filter").is_none(), "no filter is echoed as none (supabase-js compares them)");
    let mut s = ws(r.addr, &service).await;
    let ok = join(&mut s, "realtime:big", json!({"postgres_changes": [{"event": "INSERT", "schema": "public", "table": "notes", "filter": "n=gte.70"}]}), None).await;
    assert_eq!(ok["payload"]["status"], "ok", "{ok}");

    t.call(M::POST, "/rest/v1/notes", &service, None, &[], Some(json!({"id": "rb", "owner": bob_id, "body": "bob's", "n": 70}))).await;
    t.call(M::POST, "/rest/v1/notes", &anon, Some(&ann), &[], Some(json!({"id": "ra", "owner": ann_id, "body": "live", "n": 1}))).await;
    let got = wait(&mut a, "Ann's insert", change).await;
    let d = &got["payload"]["data"];
    assert_eq!((d["eventType"].as_str(), d["new"]["id"].as_str()), (Some("INSERT"), Some("ra")), "Bob's row never reaches Ann: {got}");
    assert_eq!(got["payload"]["ids"], json!([binding["id"]]));
    let got = wait(&mut s, "the service key's filtered insert", change).await;
    assert_eq!(got["payload"]["data"]["new"]["id"], "rb", "n=gte.70 lets rb through and not ra");

    t.call(M::PATCH, "/rest/v1/notes?id=eq.ra", &anon, Some(&ann), &[], Some(json!({"body": "edited"}))).await;
    let got = wait(&mut a, "the update", change).await;
    let d = &got["payload"]["data"];
    assert_eq!((d["eventType"].as_str(), d["new"]["body"].as_str()), (Some("UPDATE"), Some("edited")));
    assert_eq!(d["old"], json!({"id": "ra"}), "the old row as its key alone");
    t.call(M::DELETE, "/rest/v1/notes?id=eq.ra", &anon, Some(&ann), &[], None).await;
    let got = wait(&mut a, "the delete", change).await;
    assert_eq!((got["payload"]["data"]["eventType"].as_str(), &got["payload"]["data"]["old"]), (Some("DELETE"), &json!({"id": "ra"})));

    // ---- a subscriber gets the row as they may read it now, not as the trigger saw it ----
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(&format!(
        "begin;
         insert into public.notes (id, owner, body, n) values ('rx', '{bob_id}', 'bob confidential', 2);
         update public.notes set owner = '{ann_id}', body = 'now public' where id = 'rx';
         commit;"
    ))
    .await
    .unwrap();
    for what in ["INSERT", "UPDATE"] {
        let got = wait(&mut a, "the handed-over row", change).await;
        let d = &got["payload"]["data"];
        assert_eq!((d["eventType"].as_str(), d["new"]["body"].as_str()), (Some(what), Some("now public")), "{got}");
        assert!(!got.to_string().contains("confidential"), "Bob's earlier values never reach Ann: {got}");
    }

    // ---- only the columns the subscriber may select ----
    c.batch_execute(
        "create table public.cards (id text primary key, title text, secret text);
         grant select (id, title) on public.cards to authenticated;",
    )
    .await
    .unwrap();
    let res = t.call(M::POST, "/realtime/v1/tables", &service, None, &[], Some(json!({"table": "cards"}))).await;
    assert_eq!(res.status, 201, "{}", res.body);
    let ok = join(&mut a, "realtime:cards", json!({"postgres_changes": [{"event": "INSERT", "schema": "public", "table": "cards"}]}), Some(&ann)).await;
    assert_eq!(ok["payload"]["status"], "ok", "{ok}");
    c.batch_execute("insert into public.cards values ('c1', 'hello', 'the secret')").await.unwrap();
    let got = wait(&mut a, "the card", |v| change(v) && v["topic"] == "realtime:cards").await;
    assert_eq!(got["payload"]["data"]["new"], json!({"id": "c1", "title": "hello"}), "no column Ann can't select: {got}");

    // ---- a deleted row's key goes only to those who may select it ----
    let mut nobody = ws(r.addr, &anon).await;
    let gone = json!({"postgres_changes": [{"event": "DELETE", "schema": "public", "table": "cards"}]});
    assert_eq!(join(&mut nobody, "realtime:gone", gone.clone(), None).await["payload"]["status"], "ok");
    assert_eq!(join(&mut a, "realtime:gone", gone, Some(&ann)).await["payload"]["status"], "ok");
    c.batch_execute("delete from public.cards where id = 'c1'").await.unwrap();
    let got = wait(&mut a, "the card's delete", |v| change(v) && v["topic"] == "realtime:gone").await;
    assert_eq!(got["payload"]["data"]["old"], json!({"id": "c1"}));
    quiet(&mut nobody, 500, change).await;
    drop(c);

    // ---- a limit on a write is refused, not ignored ----
    let res = t.call(M::DELETE, "/rest/v1/notes?n=eq.55&limit=1", &service, None, &[], None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (400, Some("PGRST100")), "{}", res.body);

    // ---- a one-object write that matches several rows keeps nothing ----
    let res = t.call(M::POST, "/rest/v1/notes", &service, None, &[], Some(json!([{"id": "w1", "owner": bob_id, "body": "one", "n": 55}, {"id": "w2", "owner": bob_id, "body": "two", "n": 55}]))).await;
    assert_eq!(res.status, 201, "{}", res.body);
    let res = t
        .call(M::PATCH, "/rest/v1/notes?n=eq.55", &service, None, &[REP, ("accept", "application/vnd.pgrst.object+json")], Some(json!({"body": "changed"})))
        .await;
    assert_eq!((res.status, res.body["code"].as_str()), (406, Some("PGRST116")), "{}", res.body);
    let res = t.get("notes?n=eq.55&body=eq.changed", &service, None).await;
    assert_eq!(res.body, json!([]), "the refused update was rolled back");

    // ---- broadcast between sockets ----
    let mut b = ws(r.addr, &anon).await;
    let room = json!({"broadcast": {"self": false, "ack": true}, "postgres_changes": []});
    assert_eq!(join(&mut a, "realtime:room", room.clone(), None).await["payload"]["status"], "ok");
    assert_eq!(join(&mut b, "realtime:room", room, None).await["payload"]["status"], "ok");
    send(&mut a, json!({"topic": "realtime:room", "event": "broadcast", "payload": {"type": "broadcast", "event": "cursor", "payload": {"x": 3}}, "ref": "b1", "join_ref": "1"})).await;
    let ack = wait(&mut a, "the ack", |v| v["ref"] == "b1").await;
    assert_eq!(ack["payload"]["status"], "ok");
    let got = wait(&mut b, "the broadcast", |v| v["event"] == "broadcast").await;
    assert_eq!((got["payload"]["event"].as_str(), &got["payload"]["payload"]), (Some("cursor"), &json!({"x": 3})));
    quiet(&mut a, 300, |v| v["event"] == "broadcast").await;

    // ---- leaving ends the topic's changes ----
    send(&mut a, json!({"topic": "realtime:notes", "event": "phx_leave", "payload": {}, "ref": "l1", "join_ref": "1"})).await;
    wait(&mut a, "the leave reply", |v| v["ref"] == "l1").await;
    t.call(M::POST, "/rest/v1/notes", &anon, Some(&ann), &[], Some(json!({"id": "rc", "owner": ann_id, "body": "after", "n": 1}))).await;
    quiet(&mut a, 500, change).await;

    let res = t.call(M::DELETE, "/realtime/v1/tables/public.notes", &service, None, &[], None).await;
    assert_eq!(res.status, 204);
    let res = t.call(M::DELETE, "/realtime/v1/tables/public.cards", &service, None, &[], None).await;
    assert_eq!(res.status, 204);
    assert_eq!(t.call(M::GET, "/realtime/v1/tables", &service, None, &[], None).await.body["tables"], json!([]));
}

#[tokio::test]
async fn rest_and_realtime_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("rest-pg");
    let r = chronobase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn rest_and_realtime_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("rest-chronos");
    let r = chronobase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
