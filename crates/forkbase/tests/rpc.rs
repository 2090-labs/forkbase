//! Functions over REST (`/rest/v1/rpc/<function>`) end to end, the same flow in both database modes: a value, a
//! table's rows (filtered, ordered, paged and counted like the table's), `returns table(...)`, a column of values,
//! void; defaults, overloads, GET for stable functions only, one-object bodies, JSON and array arguments; and the
//! caller's role and row-level security inside the function.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
}

struct Res {
    status: u16,
    range: Option<String>,
    body: Value,
}

impl T {
    async fn call(&self, method: M, path: &str, bearer: Option<&str>, headers: &[(&str, &str)], body: Option<Value>) -> Res {
        let mut r = self.http.request(method, format!("{}/rest/v1/{path}", self.base)).header("apikey", &self.anon);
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

    async fn post(&self, f: &str, who: Option<&str>, body: Value) -> Res {
        self.call(M::POST, &format!("rpc/{f}"), who, &[], Some(body)).await
    }

    async fn person(&self, email: &str) -> (String, String) {
        let r = self
            .http
            .post(format!("{}/auth/v1/signup", self.base))
            .header("apikey", &self.anon)
            .json(&json!({"email": email, "password": "correct horse"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 201);
        let b: Value = r.json().await.unwrap();
        (b["access_token"].as_str().unwrap().to_string(), b["user"]["id"].as_str().unwrap().to_string())
    }
}

async fn flow(r: &forkbase::Running, mode: DbMode) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), anon: r.keys.anon.clone() };
    let service = r.keys.service_role.clone();
    let (ann, ann_id) = t.person("ann@example.com").await;
    let (bob, _) = t.person("bob@example.com").await;

    let c = r.app.db.conn().await.unwrap();
    c.batch_execute(&format!(
        "create table public.items (id integer primary key, owner text not null, name text not null, tags text[]);
         insert into public.items values (1, '{ann_id}', 'apple', '{{red}}'), (2, '{ann_id}', 'banana', '{{yellow}}'),
           (3, 'someone', 'cherry', '{{red}}');
         grant select on public.items to authenticated;
         alter table public.items enable row level security;
         create policy own on public.items for select to authenticated using (owner = auth.uid());
         create function public.add(a integer, b integer default 10) returns integer language sql immutable as $$ select a + b $$;
         create function public.add(a integer, b integer, c integer) returns integer language sql immutable as $$ select a + b + c $$;
         create function public.items_named(q text) returns setof public.items language sql stable as $$ select * from public.items where name like q $$;
         create function public.pairs(n integer) returns table(k integer, v text) language sql stable as $$ select i, 'v' || i from generate_series(1, n) i $$;
         create function public.names() returns setof text language sql stable as $$ select name from public.items order by id $$;
         create function public.touch(item integer) returns void language plpgsql as $$ begin update public.items set name = name where id = item; end $$;
         create function public.fail(why text) returns integer language plpgsql as $$ begin raise exception 'no: %', why; end $$;
         create function public.keys(doc jsonb) returns integer language sql immutable as $$ select count(*)::integer from jsonb_object_keys(doc) $$;
         create function public.first(xs integer[]) returns integer language sql immutable as $$ select xs[1] $$;
         create function public.whoami() returns text language sql stable as $$ select coalesce(auth.uid()::text, auth.role()) $$;
         create function public.secret() returns integer language sql immutable as $$ select 42 $$;
         revoke execute on function public.secret() from public;
         grant execute on function public.secret() to service_role;"
    ))
    .await
    .unwrap();
    if mode == DbMode::Chronos {
        // vectors are built into the engine; in postgres mode they need pgvector, which the test server may not have
        c.batch_execute("create function public.near(v vector(3)) returns double precision language sql immutable as $$ select v <=> '[1,0,0]'::vector $$")
            .await
            .unwrap();
    }
    drop(c);

    // ---- a value: defaults, overloads ----
    let res = t.post("add", None, json!({"a": 1})).await;
    assert_eq!((res.status, &res.body), (200, &json!(11)), "the default filled in");
    assert_eq!(t.post("add", None, json!({"a": 1, "b": 2})).await.body, json!(3));
    assert_eq!(t.post("add", None, json!({"a": 1, "b": 2, "c": 3})).await.body, json!(6), "the overload taking c");
    let res = t.post("add", None, json!({"b": 2})).await;
    assert_eq!((res.status, res.body["code"].as_str()), (404, Some("PGRST202")), "{}", res.body);
    assert!(res.body["hint"].as_str().unwrap().contains("add(a, b?)"), "{}", res.body);
    let res = t.post("nope", None, json!({})).await;
    assert_eq!((res.status, res.body["code"].as_str()), (404, Some("PGRST202")));
    let res = t.call(M::GET, "rpc/add?a=5&b=6", None, &[], None).await;
    assert_eq!((res.status, &res.body), (200, &json!(11)), "GET for an immutable function: {}", res.body);
    let res = t.post("add", None, json!([{"a": 1}])).await;
    assert_eq!(res.status, 400, "the body is one object: {}", res.body);

    // ---- a table's rows, as the caller sees them, shaped like a table's ----
    let res = t.post("items_named", Some(&ann), json!({"q": "%a%"})).await;
    assert_eq!(res.status, 200, "{}", res.body);
    let ids = |b: &Value| b.as_array().unwrap().iter().map(|x| x["id"].as_i64().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids(&res.body), vec![1, 2], "row-level security holds inside the function");
    assert_eq!(ids(&t.post("items_named", Some(&bob), json!({"q": "%"})).await.body), Vec::<i64>::new());
    let res = t.call(M::POST, "rpc/items_named?select=name&tags=cs.{red}&order=id.desc", None, &[], Some(json!({"q": "%"}))).await;
    assert_eq!(res.status, 401, "anon can't read items: {}", res.body);
    let res = t.call(M::POST, "rpc/items_named?select=name&tags=cs.{red}&order=id.desc", Some(&service), &[], Some(json!({"q": "%"}))).await;
    assert_eq!((res.status, &res.body), (200, &json!([{"name": "cherry"}, {"name": "apple"}])), "{}", res.body);
    let res = t
        .call(M::GET, "rpc/items_named?q=%25&order=id&limit=1&offset=1", Some(&service), &[("prefer", "count=exact")], None)
        .await;
    assert_eq!((res.status, ids(&res.body), res.range.as_deref()), (200, vec![2], Some("1-1/3")), "{}", res.body);
    let res = t.call(M::GET, "rpc/items_named?q=apple", Some(&service), &[("accept", "application/vnd.pgrst.object+json")], None).await;
    assert_eq!((res.status, res.body["name"].as_str()), (200, Some("apple")));
    let res = t.call(M::POST, "rpc/items_named?nope=eq.1", Some(&service), &[], Some(json!({"q": "%"}))).await;
    assert_eq!((res.status, res.body["code"].as_str()), (400, Some("PGRST204")), "{}", res.body);

    // ---- returns table(...), and a column of values ----
    let res = t.call(M::GET, "rpc/pairs?n=4&k=gt.2&order=k.desc", None, &[], None).await;
    assert_eq!((res.status, &res.body), (200, &json!([{"k": 4, "v": "v4"}, {"k": 3, "v": "v3"}])), "{}", res.body);
    let res = t.call(M::GET, "rpc/names?limit=2", Some(&service), &[], None).await;
    assert_eq!((res.status, &res.body), (200, &json!(["apple", "banana"])), "{}", res.body);
    let res = t.call(M::GET, "rpc/names?order=name", Some(&service), &[], None).await;
    assert_eq!(res.status, 400, "a column of values can't be ordered by name: {}", res.body);

    // ---- void, changes only with POST ----
    let res = t.post("touch", Some(&service), json!({"item": 1})).await;
    assert_eq!((res.status, &res.body), (204, &Value::Null), "{}", res.body);
    let res = t.call(M::GET, "rpc/touch?item=1", Some(&service), &[], None).await;
    assert_eq!((res.status, res.body["code"].as_str()), (405, Some("PGRST101")));

    // ---- errors the function raises, JSON and arrays ----
    let res = t.post("fail", None, json!({"why": "because"})).await;
    assert_eq!((res.status, res.body["code"].as_str(), res.body["message"].as_str()), (400, Some("P0001"), Some("no: because")));
    assert_eq!(t.post("keys", None, json!({"doc": {"a": 1, "b": [2]}})).await.body, json!(2));
    let res = t.call(M::POST, "rpc/keys", None, &[("prefer", "params=single-object")], Some(json!({"x": 1, "y": 2, "z": 3}))).await;
    assert_eq!((res.status, &res.body), (200, &json!(3)), "the whole body as its one argument: {}", res.body);
    assert_eq!(t.post("first", None, json!({"xs": [7, 8]})).await.body, json!(7));
    let res = t.post("first", None, json!({"xs": null})).await;
    assert_eq!((res.status, &res.body), (200, &Value::Null));

    // ---- the caller's role ----
    assert_eq!(t.post("whoami", Some(&ann), json!({})).await.body, json!(ann_id));
    assert_eq!(t.post("whoami", None, json!({})).await.body, json!("anon"));
    let res = t.call(M::POST, "rpc/whoami", None, &[], None).await;
    assert_eq!((res.status, &res.body), (200, &json!("anon")), "no body: no arguments");
    let res = t.post("secret", None, json!({})).await;
    assert_eq!((res.status, res.body["code"].as_str()), (401, Some("42501")), "execute revoked: {}", res.body);
    assert_eq!(t.post("secret", Some(&service), json!({})).await.body, json!(42));

    // ---- a function made a moment ago is found ----
    let c = r.app.db.conn().await.unwrap();
    c.batch_execute("create function public.fresh() returns text language sql immutable as $$ select 'new' $$").await.unwrap();
    drop(c);
    assert_eq!(t.post("fresh", None, json!({})).await.body, json!("new"));

    // ---- the root lists them ----
    let res = t.call(M::GET, "", None, &[], None).await;
    let fs = res.body["functions"].as_array().unwrap();
    let pairs = fs.iter().find(|f| f["name"] == "pairs").unwrap();
    assert_eq!(pairs["args"], json!([{"name": "n", "type": "integer", "default": false}]), "{pairs}");
    assert_eq!(pairs["returns"]["columns"][1], json!({"name": "v", "type": "text"}));
    assert_eq!(fs.iter().filter(|f| f["name"] == "add").count(), 2);

    if mode == DbMode::Chronos {
        let res = t.post("near", None, json!({"v": [0, 1, 0]})).await;
        assert_eq!((res.status, res.body.as_f64()), (200, Some(1.0)), "a vector argument: {}", res.body);
    }
}

#[tokio::test]
async fn rpc_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("rpc-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r, DbMode::Postgres).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn rpc_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("rpc-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r, DbMode::Chronos).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
