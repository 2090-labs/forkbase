//! Vector collections (`/vectors/v1`): named sets of items (an id, text, JSON metadata and an embedding) searched by
//! nearness, for agents' memory and retrieval. Each collection is a table `vectors.<name>`, so it is also plain SQL:
//! join it, write a `match_<name>` function and call it over `/rest/v1/rpc`, grant it to your app's roles.
//!
//! - `GET, POST /collections`: list; make one (`{name, dimension, metric?, model?}`).
//! - `GET, DELETE /collections/<name>`: one, with its item count; delete it and its items.
//! - `POST /collections/<name>/items`: add or replace items (`{items: [{id?, content?, metadata?, embedding?}]}`);
//!   an item without an embedding is embedded from its `content` by the collection's `model`.
//! - `GET /collections/<name>/items?filter=`, `GET, DELETE /collections/<name>/items/<id>`: read and delete items;
//!   `POST /collections/<name>/remove` `{ids?, filter?}` deletes many.
//! - `POST /collections/<name>/query`: the `k` nearest items to an `embedding`, or to `text` embedded by the model,
//!   whose metadata contains `filter`.
//!
//! Storage: pgvector's `vector(dimension)` with an HNSW index where the database has the type (the Chronos engine
//! always; postgres mode when pgvector is installed); else `real[]`, searched exactly. Metrics: `cosine` (distance
//! 1 - cosine similarity), `l2` (Euclidean distance) and `inner_product` (distance minus the inner product).
//! The service key or a member's key; viewers and operators may read and query.

use crate::App;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::{Router, body::Bytes};
use fb_auth::{Fail, Res, Role};
use fb_core::DbMode;
use serde_json::{Value, json};
use std::collections::HashMap;

pub const PREFIX: &str = "/vectors/v1";

/// The most items written in one call.
const MAX_ITEMS: usize = 500;
/// The most items a query gives back.
const MAX_K: u64 = 100;
/// The largest dimension (pgvector's limit for an HNSW index is 2,000; the type's is 16,000).
const MAX_DIMENSION: i64 = 16_000;

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/collections"), get(list).post(create))
        .route(&format!("{PREFIX}/collections/{{name}}"), get(show).delete(remove))
        .route(&format!("{PREFIX}/collections/{{name}}/items"), get(items).post(upsert))
        .route(&format!("{PREFIX}/collections/{{name}}/remove"), post(remove_items))
        .route(&format!("{PREFIX}/collections/{{name}}/items/{{id}}"), get(item).delete(remove_item))
        .route(&format!("{PREFIX}/collections/{{name}}/query"), post(query))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Metric {
    Cosine,
    L2,
    InnerProduct,
}

impl Metric {
    fn parse(s: &str) -> Res<Metric> {
        match s {
            "cosine" => Ok(Metric::Cosine),
            "l2" => Ok(Metric::L2),
            "inner_product" => Ok(Metric::InnerProduct),
            m => Err(Fail::bad(format!("metric {m:?}: cosine, l2 or inner_product"))),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Metric::Cosine => "cosine",
            Metric::L2 => "l2",
            Metric::InnerProduct => "inner_product",
        }
    }
    /// pgvector's operator for this distance, and its HNSW operator class.
    fn op(self) -> (&'static str, &'static str) {
        match self {
            Metric::Cosine => ("<=>", "vector_cosine_ops"),
            Metric::L2 => ("<->", "vector_l2_ops"),
            Metric::InnerProduct => ("<#>", "vector_ip_ops"),
        }
    }
}

/// A collection as `forkbase.vector_collections` holds it.
#[derive(Debug, Clone)]
struct Collection {
    name: String,
    dimension: usize,
    metric: Metric,
    model: Option<String>,
    /// pgvector's type (`true`) or `real[]`.
    vector: bool,
    created_at: i64,
    created_by: Option<String>,
}

impl Collection {
    /// `vectors."name"`.
    fn table(&self) -> String {
        format!("vectors.{}", ident(&self.name))
    }
    fn json(&self, count: Option<i64>) -> Value {
        json!({
            "name": self.name, "dimension": self.dimension, "metric": self.metric.name(), "model": self.model,
            "storage": if self.vector { "vector" } else { "array" }, "indexed": self.vector,
            "table": format!("vectors.{}", self.name), "items": count,
            "created_at": self.created_at, "created_by": self.created_by,
        })
    }
    /// An embedding as the text its column type reads: `[1,2]` for `vector`, `{1,2}` for `real[]`.
    fn literal(&self, e: &[f32]) -> String {
        let inner = e.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",");
        if self.vector { format!("[{inner}]") } else { format!("{{{inner}}}") }
    }
    /// The column's type, to cast a literal to.
    fn ty(&self) -> String {
        if self.vector { format!("vector({})", self.dimension) } else { "real[]".into() }
    }
    /// The distance from each row's embedding to the query (`q`, an expression of the column's type).
    fn distance(&self, q: &str) -> String {
        if self.vector {
            return format!("(embedding {} {q})", self.metric.op().0);
        }
        // real[]: the same distances pgvector computes, over the arrays' elements
        let dot = format!("(select sum(a * b) from unnest(embedding, {q}) as u(a, b))");
        match self.metric {
            Metric::Cosine => format!(
                "(1 - {dot} / nullif(sqrt((select sum(a * a) from unnest(embedding) a)) * sqrt((select sum(b * b) from unnest({q}) b)), 0))"
            ),
            Metric::L2 => "sqrt((select sum((a - b) * (a - b)) from unnest(embedding, {q}) as u(a, b)))".replace("{q}", q),
            Metric::InnerProduct => format!("(-{dot})"),
        }
    }
}

/// A name quoted for SQL.
fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Collection names: lowercase letters, digits and `_`, starting with a letter; they name tables.
fn check_name(n: &str) -> Res<()> {
    let ok = (1..=63).contains(&n.len())
        && n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok { Ok(()) } else { Err(Fail::bad(format!("name {n:?}: lowercase letters, digits and _, starting with a letter, at most 63"))) }
}

fn db_err(e: impl std::fmt::Display) -> Fail {
    Fail::internal(e)
}

fn sql_err(e: fb_db::tokio_postgres::Error) -> Fail {
    Fail::bad(fb_db::sql_words(&e))
}

async fn who(app: &App, h: &HeaderMap) -> Res<Option<String>> {
    let c = app.auth.caller(h).await?;
    match c.role {
        Role::Service => Ok(c.claims["email"].as_str().or(c.claims["sub"].as_str()).map(String::from)),
        _ => Err(Fail::forbidden("vector collections take the service_role key or a member key")),
    }
}

fn body(b: &Bytes) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body is not JSON: {e}")))
}

async fn collection(app: &App, name: &str) -> Res<Collection> {
    check_name(name).map_err(|_| Fail::not_found(format!("there is no collection {name:?}")))?;
    let c = app.db.conn().await.map_err(db_err)?;
    let r = c
        .query_opt(
            "select name, dimension, metric, model, storage, created_at, created_by from forkbase.vector_collections where name = $1",
            &[&name],
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Fail::not_found(format!("there is no collection {name:?}")))?;
    of_row(&r)
}

fn of_row(r: &fb_db::tokio_postgres::Row) -> Res<Collection> {
    Ok(Collection {
        name: r.get(0),
        dimension: r.get::<_, i32>(1).max(1) as usize,
        metric: Metric::parse(&r.get::<_, String>(2))?,
        model: r.get(3),
        vector: r.get::<_, String>(4) == "vector",
        created_at: r.get(5),
        created_by: r.get(6),
    })
}

async fn count(app: &App, c: &Collection) -> Option<i64> {
    let conn = app.db.conn().await.ok()?;
    conn.query_one(&format!("select count(*) from {}", c.table()), &[]).await.ok().map(|r| r.get(0))
}

async fn list(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = c
        .query("select name, dimension, metric, model, storage, created_at, created_by from forkbase.vector_collections order by name", &[])
        .await
        .map_err(db_err)?;
    drop(c);
    let mut out = vec![];
    for r in &rows {
        let col = of_row(r)?;
        let n = count(&app, &col).await;
        out.push(col.json(n));
    }
    let pgvector = has_pgvector(&app).await;
    Ok(Json(json!({ "collections": out, "pgvector": pgvector })))
}

/// Whether the database has pgvector's `vector` type (making the extension if it can).
async fn has_pgvector(app: &App) -> bool {
    if app.mode == DbMode::Chronos {
        return true; // built into the engine
    }
    let Ok(c) = app.db.conn().await else { return false };
    if vector_type(&c).await {
        return true;
    }
    // installed but not made in this database: make it if this user may (an error just means no)
    let _ = c.batch_execute("create extension if not exists vector").await;
    vector_type(&c).await
}

async fn vector_type(c: &fb_db::Conn) -> bool {
    c.query_opt("select 1 from pg_type where typname = 'vector'", &[]).await.ok().flatten().is_some()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

async fn create(State(app): State<App>, h: HeaderMap, b: Bytes) -> Res<Response> {
    let by = who(&app, &h).await?;
    let v = body(&b)?;
    let name = v["name"].as_str().ok_or_else(|| Fail::bad("name: the collection's name"))?.to_string();
    check_name(&name)?;
    let dimension = v["dimension"].as_i64().ok_or_else(|| Fail::bad("dimension: the length of its embeddings, e.g. 1536"))?;
    if !(1..=MAX_DIMENSION).contains(&dimension) {
        return Err(Fail::bad(format!("dimension: 1 to {MAX_DIMENSION}")));
    }
    let metric = Metric::parse(v["metric"].as_str().unwrap_or("cosine"))?;
    let model = match &v["model"] {
        Value::Null => None,
        Value::String(m) if !m.trim().is_empty() => Some(m.trim().to_string()),
        _ => return Err(Fail::bad("model: connection/model that embeds content, e.g. openai/text-embedding-3-small")),
    };
    let vector = has_pgvector(&app).await;
    let col = Collection { name, dimension: dimension as usize, metric, model, vector, created_at: now_ms(), created_by: by };
    let c = app.db.conn().await.map_err(db_err)?;
    let exists = c.query_opt("select 1 from forkbase.vector_collections where name = $1", &[&col.name]).await.map_err(db_err)?;
    if exists.is_some() {
        return Err(Fail::conflict(format!("there is already a collection {:?}", col.name)));
    }
    let mut ddl = vec![
        "create schema if not exists vectors".to_string(),
        format!(
            "create table {} (id text primary key, content text, metadata jsonb not null default '{{}}', embedding {} not null, created_at bigint not null)",
            col.table(),
            col.ty()
        ),
    ];
    // pgvector indexes up to 2,000 dimensions; past that a search reads every row
    if col.vector && col.dimension <= 2000 {
        ddl.push(format!("create index {} on {} using hnsw (embedding {})", ident(&format!("{}_embedding", col.name)), col.table(), col.metric.op().1));
    }
    for q in &ddl {
        c.batch_execute(q).await.map_err(|e| Fail::bad(format!("making the collection: {}", fb_db::sql_words(&e))))?;
    }
    let dim = col.dimension as i32;
    let storage = if col.vector { "vector" } else { "array" };
    c.execute(
        "insert into forkbase.vector_collections (name, dimension, metric, model, storage, created_at, created_by) values ($1, $2, $3, $4, $5, $6, $7)",
        &[&col.name, &dim, &col.metric.name(), &col.model, &storage, &col.created_at, &col.created_by],
    )
    .await
    .map_err(db_err)?;
    Ok((StatusCode::CREATED, Json(col.json(Some(0)))).into_response())
}

async fn show(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let n = count(&app, &col).await;
    Ok(Json(col.json(n)))
}

async fn remove(State(app): State<App>, h: HeaderMap, Path(name): Path<String>) -> Res<StatusCode> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let c = app.db.conn().await.map_err(db_err)?;
    c.batch_execute(&format!("drop table if exists {}", col.table())).await.map_err(sql_err)?;
    c.execute("delete from forkbase.vector_collections where name = $1", &[&col.name]).await.map_err(db_err)?;
    Ok(StatusCode::NO_CONTENT)
}

/// An embedding from JSON: numbers, as many as the collection's dimension.
fn embedding_of(col: &Collection, v: &Value, what: &str) -> Res<Vec<f32>> {
    let a = v.as_array().ok_or_else(|| Fail::bad(format!("{what}: an array of {} numbers", col.dimension)))?;
    if a.len() != col.dimension {
        return Err(Fail::bad(format!("{what}: {} numbers, not {}", col.dimension, a.len())));
    }
    a.iter()
        .map(|x| x.as_f64().filter(|f| f.is_finite()).map(|f| f as f32).ok_or_else(|| Fail::bad(format!("{what}: numbers only"))))
        .collect()
}

/// Embeds `texts` with the collection's model.
async fn embed(app: &App, col: &Collection, texts: &[String]) -> Res<Vec<Vec<f32>>> {
    let model = col.model.as_deref().ok_or_else(|| {
        Fail::bad(format!("collection {} has no model: send embeddings, or make it with a model (connection/model)", col.name))
    })?;
    let out = app.gateway.embed(model, texts).await.map_err(|e| Fail::new(e.status, e.code, e.message))?;
    for e in &out {
        if e.len() != col.dimension {
            return Err(Fail::new(
                StatusCode::BAD_GATEWAY,
                "embedding_failed",
                format!("{model} gave {} numbers; collection {} holds {}", e.len(), col.name, col.dimension),
            ));
        }
    }
    Ok(out)
}

async fn upsert(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: Bytes) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let v = body(&b)?;
    let items = match &v["items"] {
        Value::Array(a) => a.clone(),
        _ if v.is_object() && (v.get("embedding").is_some() || v.get("content").is_some()) => vec![v.clone()],
        _ => return Err(Fail::bad("items: [{id?, content?, metadata?, embedding?}]")),
    };
    if items.len() > MAX_ITEMS {
        return Err(Fail::bad(format!("at most {MAX_ITEMS} items at a time")));
    }
    // each item's id, content, metadata and embedding (or the index of the text to embed)
    let mut rows: Vec<(String, Option<String>, Value, Option<Vec<f32>>)> = vec![];
    let mut texts = vec![];
    let mut wants = vec![];
    for (i, it) in items.iter().enumerate() {
        if !it.is_object() {
            return Err(Fail::bad(format!("items[{i}]: a JSON object")));
        }
        let id = match &it["id"] {
            Value::Null => fb_core::id("v_"),
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return Err(Fail::bad(format!("items[{i}].id: a string"))),
        };
        let content = it["content"].as_str().map(String::from);
        let metadata = match &it["metadata"] {
            Value::Null => json!({}),
            m @ Value::Object(_) => m.clone(),
            _ => return Err(Fail::bad(format!("items[{i}].metadata: a JSON object"))),
        };
        let e = if it["embedding"].is_null() {
            let text = content.clone().filter(|t| !t.trim().is_empty()).ok_or_else(|| Fail::bad(format!("items[{i}]: an embedding, or content to embed")))?;
            texts.push(text);
            wants.push(rows.len());
            None
        } else {
            Some(embedding_of(&col, &it["embedding"], &format!("items[{i}].embedding"))?)
        };
        rows.push((id, content, metadata, e));
    }
    let embedded = texts.len();
    if !texts.is_empty() {
        for (at, e) in wants.into_iter().zip(embed(&app, &col, &texts).await?) {
            rows[at].3 = Some(e);
        }
    }
    let mut c = app.db.conn().await.map_err(db_err)?;
    let tx = c.transaction().await.map_err(db_err)?;
    let sql = format!(
        "insert into {} (id, content, metadata, embedding, created_at) values ($1, $2, cast($3::text as jsonb), cast($4::text as {}), $5) \
         on conflict (id) do update set content = excluded.content, metadata = excluded.metadata, embedding = excluded.embedding",
        col.table(),
        col.ty()
    );
    let now = now_ms();
    let mut ids = vec![];
    for (id, content, metadata, e) in &rows {
        let lit = col.literal(e.as_deref().unwrap_or_default());
        tx.execute(&sql, &[id, content, &metadata.to_string(), &lit, &now]).await.map_err(sql_err)?;
        ids.push(id.clone());
    }
    tx.commit().await.map_err(sql_err)?;
    Ok(Json(json!({ "ids": ids, "embedded": embedded })))
}

/// An item as the API gives it; its embedding only when asked.
fn item_json(r: &fb_db::tokio_postgres::Row, with_embedding: bool) -> Value {
    let metadata: String = r.get(2);
    let mut v = json!({
        "id": r.get::<_, String>(0),
        "content": r.get::<_, Option<String>>(1),
        "metadata": serde_json::from_str::<Value>(&metadata).unwrap_or(Value::Null),
        "created_at": r.get::<_, i64>(3),
    });
    if with_embedding {
        let e: String = r.get(4);
        let nums: Vec<f64> = e.trim_matches(['[', ']', '{', '}']).split(',').filter_map(|x| x.trim().parse().ok()).collect();
        v["embedding"] = json!(nums);
    }
    v
}

const COLUMNS: &str = "id, content, metadata::text, created_at, embedding::text";

async fn items(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, Query(q): Query<HashMap<String, String>>) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let limit: i64 = q.get("limit").and_then(|x| x.parse().ok()).unwrap_or(50).clamp(1, 500);
    let offset: i64 = q.get("offset").and_then(|x| x.parse().ok()).unwrap_or(0).max(0);
    let with = q.get("include").is_some_and(|x| x.split(',').any(|p| p == "embedding"));
    let filter = match q.get("filter") {
        None => None,
        Some(f) => filter_of(&serde_json::from_str(f).map_err(|_| Fail::bad("filter: a JSON object"))?)?,
    };
    let (where_, params): (&str, Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)>) = match &filter {
        Some(f) => (" where metadata @> cast($1::text as jsonb)", vec![f]),
        None => ("", vec![]),
    };
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = c
        .query(&format!("select {COLUMNS} from {}{where_} order by created_at desc, id limit {limit} offset {offset}", col.table()), &params)
        .await
        .map_err(sql_err)?;
    let total: i64 = c.query_one(&format!("select count(*) from {}{where_}", col.table()), &params).await.map_err(sql_err)?.get(0);
    Ok(Json(json!({ "items": rows.iter().map(|r| item_json(r, with)).collect::<Vec<_>>(), "total": total })))
}

async fn item(State(app): State<App>, h: HeaderMap, Path((name, id)): Path<(String, String)>) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let c = app.db.conn().await.map_err(db_err)?;
    let r = c
        .query_opt(&format!("select {COLUMNS} from {} where id = $1", col.table()), &[&id])
        .await
        .map_err(sql_err)?
        .ok_or_else(|| Fail::not_found(format!("collection {name} has no item {id:?}")))?;
    Ok(Json(item_json(&r, true)))
}

/// A `filter`: a JSON object the items' metadata must contain, as text (`None` for none or `{}`).
fn filter_of(v: &Value) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        f @ Value::Object(o) if !o.is_empty() => Ok(Some(f.to_string())),
        Value::Object(_) => Ok(None),
        _ => Err(Fail::bad("filter: a JSON object the items' metadata must contain, e.g. {\"user_id\": \"u1\"}")),
    }
}

/// `POST /collections/<name>/remove` `{ids?, filter?}`: the items with these ids, or whose metadata contains
/// `filter` (both: those matching both).
async fn remove_items(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: Bytes) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let v = body(&b)?;
    let ids: Option<Vec<String>> = match &v["ids"] {
        Value::Null => None,
        Value::Array(a) if a.len() <= MAX_ITEMS => {
            Some(a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| Fail::bad("ids: strings"))).collect::<Res<_>>()?)
        }
        _ => return Err(Fail::bad(format!("ids: a list of at most {MAX_ITEMS} item ids"))),
    };
    let filter = filter_of(&v["filter"])?;
    if ids.is_none() && filter.is_none() {
        return Err(Fail::bad("ids or a filter: deleting every item is DELETE /collections/<name>"));
    }
    if ids.as_ref().is_some_and(|i| i.is_empty()) {
        return Ok(Json(json!({ "deleted": 0 })));
    }
    let mut params: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = vec![];
    let mut wh = vec![];
    if let Some(i) = &ids {
        let mut ph = vec![];
        for x in i {
            params.push(x);
            ph.push(format!("${}", params.len()));
        }
        wh.push(format!("id in ({})", ph.join(", ")));
    }
    if let Some(f) = &filter {
        params.push(f);
        wh.push(format!("metadata @> cast(${}::text as jsonb)", params.len()));
    }
    let c = app.db.conn().await.map_err(db_err)?;
    let n = c.execute(&format!("delete from {} where {}", col.table(), wh.join(" and ")), &params).await.map_err(sql_err)?;
    Ok(Json(json!({ "deleted": n })))
}

async fn remove_item(State(app): State<App>, h: HeaderMap, Path((name, id)): Path<(String, String)>) -> Res<StatusCode> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let c = app.db.conn().await.map_err(db_err)?;
    let n = c.execute(&format!("delete from {} where id = $1", col.table()), &[&id]).await.map_err(sql_err)?;
    if n == 0 {
        return Err(Fail::not_found(format!("collection {name} has no item {id:?}")));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn query(State(app): State<App>, h: HeaderMap, Path(name): Path<String>, b: Bytes) -> Res<Json<Value>> {
    who(&app, &h).await?;
    let col = collection(&app, &name).await?;
    let v = body(&b)?;
    let k = v["k"].as_u64().unwrap_or(10).clamp(1, MAX_K);
    let e = match (&v["embedding"], v["text"].as_str()) {
        (Value::Null, Some(t)) if !t.trim().is_empty() => embed(&app, &col, &[t.to_string()]).await?.remove(0),
        (Value::Null, _) => return Err(Fail::bad("embedding (numbers) or text (embedded by the collection's model)")),
        (x, _) => embedding_of(&col, x, "embedding")?,
    };
    let filter = filter_of(&v["filter"])?;
    let max_distance = v["max_distance"].as_f64();
    let with = v["include_embedding"] == true;
    let q = format!("cast($1::text as {})", col.ty());
    let d = col.distance(&q);
    let mut wh = vec![];
    let lit = col.literal(&e);
    let mut params: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = vec![&lit];
    if let Some(f) = &filter {
        params.push(f);
        wh.push(format!("metadata @> cast(${}::text as jsonb)", params.len()));
    }
    let where_ = if wh.is_empty() { String::new() } else { format!(" where {}", wh.join(" and ")) };
    let sql = format!("select {COLUMNS}, cast({d} as double precision) as distance from {}{where_} order by distance limit {k}", col.table());
    let c = app.db.conn().await.map_err(db_err)?;
    let rows = c.query(&sql, &params).await.map_err(sql_err)?;
    let mut out = vec![];
    for r in &rows {
        let distance: f64 = r.get::<_, Option<f64>>(5).unwrap_or(f64::NAN);
        if max_distance.is_some_and(|m| !(distance <= m)) {
            continue;
        }
        let mut it = item_json(r, with);
        it["distance"] = json!(distance);
        match col.metric {
            Metric::Cosine => it["similarity"] = json!(1.0 - distance),
            Metric::InnerProduct => it["similarity"] = json!(-distance),
            Metric::L2 => {}
        }
        out.push(it);
    }
    Ok(Json(json!({ "items": out, "metric": col.metric.name() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(vector: bool, metric: Metric) -> Collection {
        Collection { name: "docs".into(), dimension: 2, metric, model: None, vector, created_at: 0, created_by: None }
    }

    #[test]
    fn names_and_literals() {
        assert!(check_name("docs_2").is_ok());
        for bad in ["", "Docs", "2docs", "do-cs", "a\"b", &"x".repeat(64)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert_eq!(col(true, Metric::Cosine).literal(&[1.0, 0.5]), "[1,0.5]");
        assert_eq!(col(false, Metric::Cosine).literal(&[1.0, 0.5]), "{1,0.5}");
        assert_eq!(col(true, Metric::L2).ty(), "vector(2)");
        assert_eq!(col(true, Metric::InnerProduct).distance("q"), "(embedding <#> q)");
        assert!(col(false, Metric::L2).distance("q").contains("unnest(embedding, q)"));
        assert_eq!(col(true, Metric::Cosine).table(), "vectors.\"docs\"");
        assert!(embedding_of(&col(true, Metric::Cosine), &json!([1, 2, 3]), "e").is_err());
        assert_eq!(embedding_of(&col(true, Metric::Cosine), &json!([1, 2.5]), "e").unwrap(), vec![1.0, 2.5]);
    }
}
