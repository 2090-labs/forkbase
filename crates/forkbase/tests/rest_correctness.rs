//! REST answers checked against what PostgREST gives, in both database modes, for three cases Forkbase got wrong
//! before 0.8.1: a write with `Prefer: return=representation` under column-level grants (it returns the columns it
//! selects, and `select=*` is refused with 42501, as PostgREST refuses it); an enum of a served schema that is not on
//! the search path; and, below the first level of embedding, embeds of more than 50 columns and pages of embeds from
//! a table without a primary key (which the Chronos engine couldn't run).

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

impl T {
    /// `method` on `/rest/v1/<path>` with `key` (and as bearer), these headers and body: (status, body).
    async fn call(&self, method: M, path: &str, key: &str, headers: &[(&str, &str)], body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method, format!("{}/rest/v1/{path}", self.base)).header("apikey", key).bearer_auth(key);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, if t.is_empty() { Value::Null } else { serde_json::from_str(&t).unwrap_or(Value::String(t)) })
    }

    async fn ok(&self, path: &str) -> Value {
        let (s, v) = self.call(M::GET, path, &self.service, &[], None).await;
        assert_eq!(s, 200, "{path}: {v}");
        v
    }
}

const REP: (&str, &str) = ("prefer", "return=representation");

/// `p0,p1,...` up to `n` names.
fn cols(prefix: &str, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{prefix}{i}")).collect()
}

/// The object PostgREST gives for a row of `prefix0..` columns whose values are `<tag>-<i>`, with `extra` beside them.
fn wide(prefix: &str, n: usize, tag: &str, extra: Value) -> Value {
    let mut o = extra.as_object().unwrap().clone();
    for i in 0..n {
        o.insert(format!("{prefix}{i}"), json!(format!("{tag}-{i}")));
    }
    Value::Object(o)
}

/// More columns than one `json_build_object` call takes (50 pairs).
const WIDE: usize = 55;

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), anon: r.keys.anon.clone(), service: r.keys.service_role.clone() };
    let c = r.app.db.conn().await.unwrap();
    let defs = |p: &str| cols(p, WIDE).iter().map(|c| format!("{c} text")).collect::<Vec<_>>().join(", ");
    let vals = |tag: &str| (0..WIDE).map(|i| format!("'{tag}-{i}'")).collect::<Vec<_>>().join(", ");
    let mut sql = vec![
        // column grants: anon may read and write id and name, never secret
        "create table public.cg (id integer primary key, name text, secret text)".to_string(),
        "grant select (id, name), insert (id, name), update (name), delete on public.cg to anon".to_string(),
        // an enum in a served schema that is not on the search path
        "create type api.feel as enum ('up', 'down')".to_string(),
        "create table api.moods (id integer primary key, f api.feel not null)".to_string(),
        "grant all on api.moods to service_role".to_string(),
        // racks (wide) <- bins <- parts (wide, no primary key)
        format!("create table public.racks (id integer primary key, name text not null, {})", defs("w")),
        "create table public.bins (id integer primary key, rack_id integer not null references public.racks(id), label text not null)".to_string(),
        format!("create table public.parts (bin_id integer not null references public.bins(id), n integer not null, {})", defs("p")),
        format!("insert into public.racks values (1, 'R1', {})", vals("r1")),
        "insert into public.bins values (1, 1, 'B1'), (2, 1, 'B2')".to_string(),
    ];
    for (bin, n) in [(1, 4), (1, 2), (2, 5), (1, 1), (1, 3)] {
        sql.push(format!("insert into public.parts values ({bin}, {n}, {})", vals(&format!("n{n}"))));
    }
    for s in sql {
        c.batch_execute(&s).await.unwrap_or_else(|e| panic!("{s}: {e}"));
    }
    drop(c);

    // ---- column grants: a write returns the columns it selects ----
    let (s, v) = t.call(M::POST, "cg?select=id,name", &t.anon, &[REP], Some(json!({ "id": 1, "name": "a" }))).await;
    assert_eq!((s, &v), (201, &json!([{ "id": 1, "name": "a" }])), "{v}");
    let (s, v) = t.call(M::PATCH, "cg?id=eq.1&select=name", &t.anon, &[REP], Some(json!({ "name": "b" }))).await;
    assert_eq!((s, &v), (200, &json!([{ "name": "b" }])), "{v}");
    let (s, v) = t.call(M::POST, "cg?select=name", &t.anon, &[REP], Some(json!({ "id": 2, "name": "c" }))).await;
    assert_eq!((s, &v), (201, &json!([{ "name": "c" }])), "{v}");
    let (s, v) = t.call(M::DELETE, "cg?id=eq.2&select=id", &t.anon, &[REP], None).await;
    assert_eq!((s, &v), (200, &json!([{ "id": 2 }])), "{v}");
    // without return=representation, nothing is read back
    let (s, v) = t.call(M::POST, "cg", &t.anon, &[], Some(json!({ "id": 3, "name": "d" }))).await;
    assert_eq!(s, 201, "{v}");
    // select=* reads secret too: refused, as PostgREST refuses it (and as a read of * is), and nothing is kept
    let (s, v) = t.call(M::POST, "cg", &t.anon, &[REP], Some(json!({ "id": 4, "name": "e" }))).await;
    assert_eq!((s, v["code"].as_str()), (401, Some("42501")), "{v}");
    let (s, v) = t.call(M::PATCH, "cg?id=eq.1", &t.anon, &[REP], Some(json!({ "name": "f" }))).await;
    assert_eq!((s, v["code"].as_str()), (401, Some("42501")), "{v}");
    let (s, v) = t.call(M::GET, "cg", &t.anon, &[], None).await;
    assert_eq!((s, v["code"].as_str()), (401, Some("42501")), "{v}");
    let (s, v) = t.call(M::GET, "cg?select=id,name&order=id", &t.anon, &[], None).await;
    assert_eq!((s, &v), (200, &json!([{ "id": 1, "name": "b" }, { "id": 3, "name": "d" }])), "{v}");

    // ---- an enum of a served schema off the search path ----
    let api_w = ("content-profile", "api");
    let api_r = ("accept-profile", "api");
    let (s, v) = t.call(M::POST, "moods", &t.service, &[REP, api_w], Some(json!([{ "id": 1, "f": "up" }, { "id": 2, "f": "down" }]))).await;
    assert_eq!((s, &v), (201, &json!([{ "id": 1, "f": "up" }, { "id": 2, "f": "down" }])), "{v}");
    let (s, v) = t.call(M::GET, "moods?f=eq.up", &t.service, &[api_r], None).await;
    assert_eq!((s, &v), (200, &json!([{ "id": 1, "f": "up" }])), "{v}");
    let (s, v) = t.call(M::GET, "moods?f=in.(up,down)&order=id&select=id", &t.service, &[api_r], None).await;
    assert_eq!((s, &v), (200, &json!([{ "id": 1 }, { "id": 2 }])), "{v}");
    let (s, v) = t.call(M::PATCH, "moods?f=eq.down", &t.service, &[REP, api_w], Some(json!({ "f": "up" }))).await;
    assert_eq!((s, &v), (200, &json!([{ "id": 2, "f": "up" }])), "{v}");
    let (s, v) = t.call(M::GET, "moods?f=eq.sideways", &t.service, &[api_r], None).await;
    assert_eq!(s, 400, "not one of the enum's values: {v}");

    // ---- embeds of more than 50 columns, below the first level ----
    let ws = cols("w", WIDE).join(",");
    let ps = cols("p", WIDE).join(",");
    let v = t.ok(&format!("parts?select=n,bin:bins(label,rack:racks(name,{ws}))&n=eq.5")).await;
    assert_eq!(v, json!([{ "n": 5, "bin": { "label": "B2", "rack": wide("w", WIDE, "r1", json!({ "name": "R1" })) } }]));
    let v = t.ok(&format!("racks?select=name,bins(label,parts({ps},n))&bins.order=id&bins.parts.order=n")).await;
    let part = |n: i64| wide("p", WIDE, &format!("n{n}"), json!({ "n": n }));
    assert_eq!(
        v,
        json!([{ "name": "R1", "bins": [{ "label": "B1", "parts": [part(1), part(2), part(3), part(4)] }, { "label": "B2", "parts": [part(5)] }] }])
    );

    // ---- pages of embeds from a table without a primary key ----
    let v = t.ok(&format!("racks?select=name,bins(label,parts(n,{ps}))&bins.order=id&bins.parts.order=n.desc&bins.parts.limit=2&bins.parts.offset=1")).await;
    assert_eq!(v, json!([{ "name": "R1", "bins": [{ "label": "B1", "parts": [part(3), part(2)] }, { "label": "B2", "parts": [] }] }]));
    let v = t.ok("bins?select=label,parts(n)&parts.order=n&parts.limit=3&order=id").await;
    assert_eq!(v, json!([{ "label": "B1", "parts": [{ "n": 1 }, { "n": 2 }, { "n": 3 }] }, { "label": "B2", "parts": [{ "n": 5 }] }]));
    let v = t.ok("bins?select=label,parts(n)&parts.order=n&parts.offset=2&order=id").await;
    assert_eq!(v, json!([{ "label": "B1", "parts": [{ "n": 3 }, { "n": 4 }] }, { "label": "B2", "parts": [] }]));
    let v = t.ok("bins?select=label,parts(n)&parts.limit=0&order=id").await;
    assert_eq!(v, json!([{ "label": "B1", "parts": [] }, { "label": "B2", "parts": [] }]));
}

const SCHEMAS: [(&str, &str); 1] = [("FORKBASE_REST_SCHEMAS", "public,api")];

#[tokio::test]
async fn rest_correctness_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("restfix-pg");
    let r = forkbase::start(config_with(DbMode::Postgres, data.clone(), Some(pg.url.clone()), None, &SCHEMAS)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn rest_correctness_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("restfix-chronos");
    let r = forkbase::start(config_with(DbMode::Chronos, data.clone(), None, None, &SCHEMAS)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
