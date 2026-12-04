//! Vector collections (`/vectors/v1`) end to end, in both database modes: make a collection, add items with
//! embeddings and with text embedded through a model connection, search by embedding and by text with a metadata
//! filter, read and delete items, other metrics, and the collection as a plain table.

use crate::common::*;
use axum::body::Bytes;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// A provider speaking OpenAI's embeddings: each input's embedding counts its a's and b's, then 1.
async fn provider() -> (String, Arc<Mutex<Vec<Value>>>) {
    let got = Arc::new(Mutex::new(vec![]));
    let g = got.clone();
    let app = axum::Router::new().route(
        "/emb/v1/embeddings",
        axum::routing::post(move |b: Bytes| {
            let g = g.clone();
            async move {
                let v: Value = serde_json::from_slice(&b).unwrap();
                g.lock().unwrap().push(v.clone());
                let data: Vec<Value> = v["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let t = t.as_str().unwrap();
                        let n = |c| t.chars().filter(|x| *x == c).count() as f64;
                        json!({ "object": "embedding", "index": i, "embedding": [n('a'), n('b'), 1.0] })
                    })
                    .rev() // out of order, as a provider may send them
                    .collect();
                axum::Json(json!({ "object": "list", "data": data, "model": v["model"] }))
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}/emb/v1"), got)
}

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}/vectors/v1{path}", self.base)).header("apikey", &self.service).bearer_auth(&self.service);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
}

fn ids(v: &Value) -> Vec<String> {
    v["items"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect()
}

async fn flow(r: &forkbase::Running, mode: DbMode) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    let (up, got) = provider().await;
    let res = t
        .http
        .post(format!("{}/gateway/v1/connections", t.base))
        .header("apikey", &t.service)
        .bearer_auth(&t.service)
        .json(&json!({ "name": "emb", "kind": "openai_compatible", "meta": { "base_url": up, "allow_private": true } }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 201, "{}", res.text().await.unwrap());

    let (s, v) = t.call(M::GET, "/collections", None).await;
    assert_eq!((s, &v["collections"]), (200, &json!([])), "{v}");
    let indexed = v["pgvector"] == true;
    if mode == DbMode::Chronos {
        assert!(indexed, "vectors are built into the engine");
    }

    // ---- making collections ----
    let (s, v) = t.call(M::POST, "/collections", Some(json!({ "name": "docs", "dimension": 3, "model": "emb/fake-embed" }))).await;
    assert_eq!(s, 201, "{v}");
    assert_eq!((v["metric"].as_str(), v["indexed"].as_bool(), v["items"].as_i64()), (Some("cosine"), Some(indexed), Some(0)));
    assert_eq!(t.call(M::POST, "/collections", Some(json!({ "name": "docs", "dimension": 3 }))).await.0, 409);
    assert_eq!(t.call(M::POST, "/collections", Some(json!({ "name": "Bad-Name", "dimension": 3 }))).await.0, 400);
    assert_eq!(t.call(M::POST, "/collections", Some(json!({ "name": "x", "dimension": 3, "metric": "manhattan" }))).await.0, 400);
    assert_eq!(t.call(M::POST, "/collections", Some(json!({ "name": "x" }))).await.0, 400, "a dimension is needed");

    // ---- items: with embeddings, and embedded from their text ----
    let (s, v) = t
        .call(
            M::POST,
            "/collections/docs/items",
            Some(json!({ "items": [
                { "id": "a", "content": "first", "embedding": [1, 0, 0], "metadata": { "k": "fruit", "user": "u1" } },
                { "id": "b", "content": "second", "embedding": [0, 1, 0], "metadata": { "k": "thing" } },
            ] })),
        )
        .await;
    assert_eq!((s, &v["ids"], &v["embedded"]), (200, &json!(["a", "b"]), &json!(0)), "{v}");
    let (s, v) = t.call(M::POST, "/collections/docs/items", Some(json!({ "items": [{ "id": "c", "content": "aab", "metadata": { "k": "fruit" } }, { "content": "bbb" }] }))).await;
    assert_eq!((s, v["embedded"].as_i64()), (200, Some(2)), "{v}");
    let fresh = v["ids"][1].as_str().unwrap().to_string();
    assert!(fresh.starts_with("v_"), "an id made for an item without one: {v}");
    {
        let seen = got.lock().unwrap();
        assert_eq!(seen.len(), 1, "one request for both texts");
        assert_eq!((seen[0]["model"].as_str(), &seen[0]["input"]), (Some("fake-embed"), &json!(["aab", "bbb"])));
    }
    let (s, v) = t.call(M::POST, "/collections/docs/items", Some(json!({ "items": [{ "id": "d", "embedding": [1, 2] }] }))).await;
    assert_eq!(s, 400, "the wrong dimension: {v}");
    let (s, _) = t.call(M::POST, "/collections/docs/items", Some(json!({ "items": [{ "id": "e" }] }))).await;
    assert_eq!(s, 400, "neither an embedding nor content");
    // replacing an item
    let (s, _) = t.call(M::POST, "/collections/docs/items", Some(json!({ "id": "b", "content": "second, again", "embedding": [0, 1, 0], "metadata": { "k": "thing" } }))).await;
    assert_eq!(s, 200);

    // ---- searching ----
    let (s, v) = t.call(M::POST, "/collections/docs/query", Some(json!({ "embedding": [1, 0, 0], "k": 2 }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(ids(&v), ["a", "c"], "{v}");
    let top = &v["items"][0];
    assert!(top["distance"].as_f64().unwrap().abs() < 1e-5, "{v}");
    assert!((top["similarity"].as_f64().unwrap() - 1.0).abs() < 1e-5, "{v}");
    assert_eq!((top["content"].as_str(), &top["metadata"]["user"]), (Some("first"), &json!("u1")));
    assert!(top.get("embedding").is_none(), "embeddings only when asked");
    let (_, v) = t.call(M::POST, "/collections/docs/query", Some(json!({ "embedding": [1, 0, 0], "filter": { "k": "thing" } }))).await;
    assert_eq!(ids(&v), ["b"], "{v}");
    assert_eq!(v["items"][0]["content"], "second, again");
    let (_, v) = t.call(M::POST, "/collections/docs/query", Some(json!({ "text": "aaa", "k": 1, "include_embedding": true }))).await;
    assert_eq!(ids(&v), ["a"], "the text embedded by the model: {v}");
    assert_eq!(v["items"][0]["embedding"], json!([1.0, 0.0, 0.0]));
    let (_, v) = t.call(M::POST, "/collections/docs/query", Some(json!({ "embedding": [1, 0, 0], "max_distance": 0.5 }))).await;
    assert_eq!(ids(&v), ["a", "c"], "{v}");
    assert_eq!(t.call(M::POST, "/collections/docs/query", Some(json!({}))).await.0, 400);
    assert_eq!(t.call(M::POST, "/collections/nope/query", Some(json!({ "embedding": [1, 0, 0] }))).await.0, 404);

    // ---- reading and deleting items ----
    let (s, v) = t.call(M::GET, "/collections/docs/items?limit=2", None).await;
    assert_eq!((s, v["total"].as_i64(), v["items"].as_array().unwrap().len()), (200, Some(4), 2), "{v}");
    let (s, v) = t.call(M::GET, "/collections/docs/items/c", None).await;
    assert_eq!((s, &v["embedding"]), (200, &json!([2.0, 1.0, 1.0])), "{v}");
    assert_eq!(t.call(M::DELETE, &format!("/collections/docs/items/{fresh}"), None).await.0, 204);
    assert_eq!(t.call(M::DELETE, &format!("/collections/docs/items/{fresh}"), None).await.0, 404);
    assert_eq!(t.call(M::GET, "/collections/docs", None).await.1["items"], 3);

    // ---- a collection is a table ----
    let c = r.app.db.conn().await.unwrap();
    let n: i64 = c.query_one("select count(*) from vectors.docs where metadata->>'k' = 'fruit'", &[]).await.unwrap().get(0);
    assert_eq!(n, 2);
    drop(c);

    // ---- no model: embeddings only; other metrics ----
    let (s, _) = t.call(M::POST, "/collections", Some(json!({ "name": "places", "dimension": 2, "metric": "l2" }))).await;
    assert_eq!(s, 201);
    assert_eq!(t.call(M::POST, "/collections/places/items", Some(json!({ "items": [{ "content": "text only" }] }))).await.0, 400);
    t.call(M::POST, "/collections/places/items", Some(json!({ "items": [{ "id": "o", "embedding": [0, 0] }, { "id": "far", "embedding": [30, 40] }] }))).await;
    let (_, v) = t.call(M::POST, "/collections/places/query", Some(json!({ "embedding": [3, 4] }))).await;
    assert_eq!(ids(&v), ["o", "far"], "{v}");
    assert!((v["items"][0]["distance"].as_f64().unwrap() - 5.0).abs() < 1e-4, "{v}");
    assert!(v["items"][0].get("similarity").is_none());
    let (s, _) = t.call(M::POST, "/collections", Some(json!({ "name": "dots", "dimension": 2, "metric": "inner_product" }))).await;
    assert_eq!(s, 201);
    t.call(M::POST, "/collections/dots/items", Some(json!({ "items": [{ "id": "small", "embedding": [1, 0] }, { "id": "big", "embedding": [5, 0] }] }))).await;
    let (_, v) = t.call(M::POST, "/collections/dots/query", Some(json!({ "embedding": [1, 0] }))).await;
    assert_eq!(ids(&v), ["big", "small"], "{v}");
    assert!((v["items"][0]["similarity"].as_f64().unwrap() - 5.0).abs() < 1e-4, "{v}");

    let (_, v) = t.call(M::GET, "/collections", None).await;
    let names: Vec<&str> = v["collections"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["docs", "dots", "places"]);

    // ---- deleting a collection drops its table ----
    assert_eq!(t.call(M::DELETE, "/collections/places", None).await.0, 204);
    assert_eq!(t.call(M::GET, "/collections/places", None).await.0, 404);
    let c = r.app.db.conn().await.unwrap();
    assert!(c.query_one("select count(*) from vectors.places", &[]).await.is_err(), "the table is gone");

    // ---- the anon key can't reach them ----
    let res = t.http.get(format!("{}/vectors/v1/collections", t.base)).header("apikey", &r.keys.anon).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 403);
}

#[tokio::test]
async fn vectors_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("vectors-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r, DbMode::Postgres).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn vectors_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("vectors-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r, DbMode::Chronos).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
