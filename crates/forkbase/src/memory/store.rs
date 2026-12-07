//! Where memories are kept, in the shape the engine's memory layer gives them:
//!
//! ```json
//! {"id": "...", "content": "prefers window seats", "scope": {"user_id": "u1", "session_id": "t1"},
//!  "meta": {"status": "active", "kind": "preference", "source": "chat 12"},
//!  "tags": {"travel": true}, "entities": {"alice": true}, "importance": 0.7,
//!  "created_ms": 1764000000000, "updated_ms": 1764000000000}
//! ```
//!
//! - postgres mode: `Store::Sql`, the table `memory.items` made by `prepare`, a stored `tsvector` with a GIN index
//!   for words, and embeddings (normalized, so a dot product is the cosine) as `real[]`.
//! - chronos mode: `Store::Engine`, the engine's memory operations (`memory_add`, `memory_search`, ...) on the same
//!   table name. The engine's full-text search in SQL answers as Postgres does but slowly at scale; its memory layer
//!   is fast (spike S1).
//!
//! Reads by id, lists, profiles and erasing are plain SQL in both modes (`memory.items` is a table either way).
//! Ranking is the engine's: reciprocal rank fusion of the word and meaning ranks, plus small boosts for recency,
//! importance and entities named in the search, with every signal returned.

use fb_auth::{Fail, Res};
use fb_core::DbMode;
use fb_db::Db;
use fb_engine::Engine;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// The table, in both modes.
pub const TABLE: &str = "memory.items";
/// Candidates each ranking (words, meaning) brings before they are fused.
const CANDIDATES: i64 = 50;
const RRF_K: f64 = 60.0;
const W_RECENCY: f64 = 0.005;
const W_IMPORTANCE: f64 = 0.005;
const W_ENTITY: f64 = 0.003;
const HALF_LIFE_DAYS: f64 = 30.0;
/// From these, `add` suggests updating the near memory instead (the engine's thresholds).
const SAME_VECTOR: f64 = 0.92;
const SAME_WORDS: f64 = 0.8;

/// The row's columns as text, in the order `row_json` reads them.
pub const COLUMNS: &str =
    "id, content, scope::text, meta::text, tags::text, entities::text, importance, created_ms, updated_ms";

#[derive(Clone)]
pub enum Store {
    Sql(Db),
    Engine(Engine, Db),
}

/// A memory to add.
#[derive(Debug, Clone, Default)]
pub struct NewMem {
    pub content: String,
    /// Engine scope keys: `user_id`, `session_id`, `agent_id`, `app_id`.
    pub scope: Map<String, Value>,
    pub kind: Option<String>,
    pub source: Option<String>,
    pub tags: Vec<String>,
    pub entities: Vec<String>,
    pub importance: Option<f64>,
    pub embedding: Option<Vec<f32>>,
}

/// What a search asks for.
#[derive(Debug, Clone, Default)]
pub struct Search {
    pub query: Option<String>,
    pub embedding: Option<Vec<f32>>,
    pub scope: Map<String, Value>,
    pub k: usize,
    pub tags: Vec<String>,
    pub entities: Vec<String>,
    pub kind: Option<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub min_importance: Option<f64>,
    pub include_forgotten: bool,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn sql_err(e: fb_db::tokio_postgres::Error) -> Fail {
    Fail::bad(fb_db::sql_words(&e))
}

fn db_err(e: impl std::fmt::Display) -> Fail {
    Fail::internal(e)
}

/// The table isn't there yet (chronos mode, before the first memory): reads answer nothing.
fn missing(e: &fb_db::tokio_postgres::Error) -> bool {
    e.code().map(|c| c.code()) == Some("42P01")
}

fn engine_err(e: fb_engine::EngineError) -> Fail {
    match e.status {
        404 => Fail::not_found(e.message),
        400 | 409 | 422 => Fail::bad(e.message),
        _ => Fail::new(axum::http::StatusCode::BAD_GATEWAY, "engine", e.message),
    }
}

/// `["a", "b"]` as the engine keeps a set: `{"a": true, "b": true}`, lowercased.
pub fn set_of(words: &[String]) -> Value {
    Value::Object(words.iter().map(|w| (w.trim().to_lowercase(), Value::Bool(true))).filter(|(w, _)| !w.is_empty()).collect())
}

/// Normalized, so a dot product is the cosine.
pub fn normalized(v: &[f32]) -> Option<Vec<f32>> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    (n > 0.0 && n.is_finite()).then(|| v.iter().map(|x| x / n).collect())
}

fn literal(v: &[f32]) -> String {
    format!("{{{}}}", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
}

/// A row read with `COLUMNS`, as the engine's JSON.
pub fn row_json(r: &fb_db::tokio_postgres::Row) -> Value {
    let j = |i: usize| r.get::<_, Option<String>>(i).and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(json!({}));
    json!({
        "id": r.get::<_, String>(0),
        "content": r.get::<_, Option<String>>(1),
        "scope": j(2), "meta": j(3), "tags": j(4), "entities": j(5),
        "importance": r.get::<_, Option<f64>>(6).unwrap_or(0.5),
        "created_ms": r.get::<_, Option<i64>>(7).unwrap_or(0),
        "updated_ms": r.get::<_, Option<i64>>(8).unwrap_or(0),
    })
}

/// The words of a text, lowercased, for comparing two memories.
fn words(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect()
}

/// What `add` suggests, given the nearest memories (each with `similarity` when both have vectors).
pub fn suggestion(content: &str, near: &[Value]) -> String {
    let mine = words(content);
    for n in near {
        let theirs = words(n["content"].as_str().unwrap_or(""));
        let id = n["id"].as_str().unwrap_or("");
        if theirs == mine && !mine.is_empty() {
            return format!("duplicate:{id}");
        }
        let shared = mine.intersection(&theirs).count() as f64;
        let overlap = shared / mine.len().max(theirs.len()).max(1) as f64;
        if n["similarity"].as_f64().is_some_and(|s| s >= SAME_VECTOR) || overlap >= SAME_WORDS {
            return format!("update:{id}");
        }
    }
    "add".into()
}

/// The engine's score for one memory, from its ranks (1-based) and fields.
pub fn score(text_rank: Option<usize>, vector_rank: Option<usize>, age_ms: i64, importance: f64, entities: usize) -> (f64, f64) {
    let rrf = |r: Option<usize>| r.map_or(0.0, |r| 1.0 / (RRF_K + r as f64));
    let recency = 2f64.powf(-(age_ms.max(0) as f64) / (HALF_LIFE_DAYS * 86_400_000.0));
    let s = rrf(text_rank) + rrf(vector_rank) + W_RECENCY * recency + W_IMPORTANCE * importance + W_ENTITY * entities as f64;
    (s, recency)
}

impl Store {
    pub fn new(mode: DbMode, db: Db, engine: Option<Engine>) -> Store {
        match (mode, engine) {
            (DbMode::Chronos, Some(e)) => Store::Engine(e, db),
            _ => Store::Sql(db),
        }
    }

    fn db(&self) -> &Db {
        match self {
            Store::Sql(db) | Store::Engine(_, db) => db,
        }
    }

    /// postgres mode: makes `memory.items` and its indexes if they aren't there.
    pub async fn prepare(&self) -> Result<(), String> {
        let Store::Sql(db) = self else { return Ok(()) };
        let c = db.conn().await.map_err(|e| e.to_string())?;
        c.batch_execute(
            "create table if not exists memory.items (
                id text primary key, content text not null, scope jsonb not null default '{}', meta jsonb not null default '{}',
                tags jsonb not null default '{}', entities jsonb not null default '{}', importance double precision not null default 0.5,
                created_ms bigint not null, updated_ms bigint not null, embedding real[],
                fts tsvector generated always as (to_tsvector('english', content)) stored);
             create index if not exists items_fts_idx on memory.items using gin (fts);
             create index if not exists items_scope_idx on memory.items using gin (scope);",
        )
        .await
        .map_err(|e| fb_db::sql_words(&e))
    }

    /// One memory by id, forgotten ones too; None if there is none.
    pub async fn get(&self, id: &str) -> Res<Option<Value>> {
        let c = self.db().conn().await.map_err(db_err)?;
        match c.query_opt(&format!("select {COLUMNS} from {TABLE} where id = $1"), &[&id]).await {
            Ok(r) => Ok(r.as_ref().map(row_json)),
            Err(e) if missing(&e) => Ok(None),
            Err(e) => Err(sql_err(e)),
        }
    }

    /// Memories whose scope holds `scope`, newest first, `before` an `updated_ms` (paging), active unless asked.
    pub async fn list(&self, scope: &Map<String, Value>, kind: Option<&str>, forgotten: bool, before: Option<i64>, limit: i64) -> Res<Vec<Value>> {
        let c = self.db().conn().await.map_err(db_err)?;
        let sc = Value::Object(scope.clone()).to_string();
        let mut wh = vec!["scope @> cast($1::text as jsonb)".to_string()];
        let mut params: Vec<Box<dyn fb_db::tokio_postgres::types::ToSql + Sync + Send>> = vec![Box::new(sc)];
        if !forgotten {
            wh.push("coalesce(meta->>'status', 'active') = 'active'".into());
        }
        if let Some(k) = kind {
            params.push(Box::new(k.to_string()));
            wh.push(format!("meta->>'kind' = ${}", params.len()));
        }
        if let Some(b) = before {
            params.push(Box::new(b));
            wh.push(format!("updated_ms < ${}", params.len()));
        }
        let sql = format!("select {COLUMNS} from {TABLE} where {} order by updated_ms desc, id limit {limit}", wh.join(" and "));
        let refs: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = params.iter().map(|p| p.as_ref() as _).collect();
        match c.query(&sql, &refs).await {
            Ok(rows) => Ok(rows.iter().map(row_json).collect()),
            Err(e) if missing(&e) => Ok(vec![]),
            Err(e) => Err(sql_err(e)),
        }
    }

    /// A scope's active memories, most important first, then newest: for the start of a session.
    pub async fn profile(&self, scope: &Map<String, Value>, kind: Option<&str>, limit: i64) -> Res<Vec<Value>> {
        let mut all = self.list(scope, kind, false, None, 10_000).await?;
        all.sort_by(|a, b| {
            let i = |m: &Value| m["importance"].as_f64().unwrap_or(0.5);
            i(b).total_cmp(&i(a)).then(b["updated_ms"].as_i64().cmp(&a["updated_ms"].as_i64()))
        });
        all.truncate(limit as usize);
        Ok(all)
    }

    /// Adds a memory (unless `dry_run`, or `skip` and it isn't new): `{id, written, near, suggestion}`.
    pub async fn add(&self, m: &NewMem, dry_run: bool, skip: bool) -> Res<Value> {
        match self {
            Store::Engine(e, _) => {
                let mut a = json!({
                    "table": TABLE, "content": m.content, "scope": m.scope, "tags": m.tags, "entities": m.entities,
                    "dry_run": dry_run, "on_conflict": if skip { "skip" } else { "add" },
                });
                if let Some(k) = &m.kind {
                    a["kind"] = json!(k);
                }
                if let Some(s) = &m.source {
                    a["source"] = json!(s);
                }
                if let Some(i) = m.importance {
                    a["importance"] = json!(i);
                }
                if let Some(v) = &m.embedding {
                    a["vector"] = json!(v);
                }
                e.op("memory_add", a, None).await.map_err(engine_err)
            }
            Store::Sql(db) => {
                let probe = Search {
                    query: Some(m.content.clone()),
                    embedding: m.embedding.clone(),
                    scope: m.scope.clone(),
                    k: 3,
                    ..Default::default()
                };
                let near: Vec<Value> = self
                    .search(&probe)
                    .await?
                    .into_iter()
                    .filter(|n| n["scope"] == Value::Object(m.scope.clone()))
                    .map(|n| json!({ "id": n["id"], "content": n["content"], "score": n["score"], "similarity": n["signals"]["similarity"] }))
                    .collect();
                let suggestion = suggestion(&m.content, &near);
                if dry_run || (skip && suggestion != "add") {
                    return Ok(json!({ "id": null, "written": false, "near": near, "suggestion": suggestion }));
                }
                let id = fb_core::id("m");
                let now = now_ms();
                let mut meta = json!({ "status": "active" });
                if let Some(k) = &m.kind {
                    meta["kind"] = json!(k);
                }
                if let Some(s) = &m.source {
                    meta["source"] = json!(s);
                }
                let emb = m.embedding.as_deref().and_then(normalized).map(|v| literal(&v));
                let c = db.conn().await.map_err(db_err)?;
                c.execute(
                    &format!(
                        "insert into {TABLE} (id, content, scope, meta, tags, entities, importance, created_ms, updated_ms, embedding) \
                         values ($1, $2, cast($3::text as jsonb), cast($4::text as jsonb), cast($5::text as jsonb), cast($6::text as jsonb), $7, $8, $8, cast($9::text as real[]))"
                    ),
                    &[
                        &id,
                        &m.content,
                        &Value::Object(m.scope.clone()).to_string(),
                        &meta.to_string(),
                        &set_of(&m.tags).to_string(),
                        &set_of(&m.entities).to_string(),
                        &m.importance.unwrap_or(0.5),
                        &now,
                        &emb,
                    ],
                )
                .await
                .map_err(sql_err)?;
                Ok(json!({ "id": id, "written": true, "near": near, "suggestion": suggestion }))
            }
        }
    }

    /// Changes a memory: any of `content`, `embedding` (or null to drop it), `tags`, `entities`, `importance`,
    /// `kind`, `source`, and `restore: true` (back to active). New content without a new embedding drops the old one.
    pub async fn update(&self, id: &str, p: &Map<String, Value>) -> Res<Value> {
        match self {
            Store::Engine(e, _) => {
                let mut a = json!({ "table": TABLE, "id": id });
                for (k, v) in p {
                    let key = if k == "embedding" { "vector" } else { k.as_str() };
                    a[key] = v.clone();
                }
                e.op("memory_update", a, None).await.map_err(engine_err)
            }
            Store::Sql(db) => {
                let now = self.get(id).await?.ok_or_else(|| Fail::not_found(format!("there is no memory {id:?}")))?;
                let mut sets: Vec<String> = vec![];
                let mut params: Vec<Box<dyn fb_db::tokio_postgres::types::ToSql + Sync + Send>> = vec![Box::new(id.to_string())];
                let mut push = |sets: &mut Vec<String>, col: &str, cast: &str, v: Box<dyn fb_db::tokio_postgres::types::ToSql + Sync + Send>| {
                    params.push(v);
                    sets.push(format!("{col} = cast(${}::text as {cast})", params.len()));
                };
                let mut dropped = false;
                if let Some(c) = p.get("content").and_then(Value::as_str) {
                    push(&mut sets, "content", "text", Box::new(c.to_string()));
                }
                match p.get("embedding") {
                    Some(Value::Array(_)) => {
                        let v: Vec<f32> = p["embedding"].as_array().unwrap().iter().filter_map(Value::as_f64).map(|x| x as f32).collect();
                        let lit = normalized(&v).map(|v| literal(&v));
                        push(&mut sets, "embedding", "real[]", Box::new(lit));
                    }
                    Some(Value::Null) => sets.push("embedding = null".into()),
                    _ if p.contains_key("content") => {
                        dropped = true;
                        sets.push("embedding = null".into());
                    }
                    _ => {}
                }
                if let Some(t) = p.get("tags").and_then(Value::as_array) {
                    let t: Vec<String> = t.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    push(&mut sets, "tags", "jsonb", Box::new(set_of(&t).to_string()));
                }
                if let Some(t) = p.get("entities").and_then(Value::as_array) {
                    let t: Vec<String> = t.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    push(&mut sets, "entities", "jsonb", Box::new(set_of(&t).to_string()));
                }
                if let Some(i) = p.get("importance").and_then(Value::as_f64) {
                    push(&mut sets, "importance", "double precision", Box::new(i.to_string()));
                }
                let mut meta = now["meta"].clone();
                for k in ["kind", "source"] {
                    if let Some(v) = p.get(k) {
                        meta[k] = v.clone();
                    }
                }
                if p.get("restore") == Some(&Value::Bool(true)) {
                    meta["status"] = json!("active");
                    if let Some(m) = meta.as_object_mut() {
                        m.remove("reason");
                    }
                }
                push(&mut sets, "meta", "jsonb", Box::new(meta.to_string()));
                push(&mut sets, "updated_ms", "bigint", Box::new(now_ms().to_string()));
                let sql = format!("update {TABLE} set {} where id = $1", sets.join(", "));
                let refs: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = params.iter().map(|p| p.as_ref() as _).collect();
                let c = db.conn().await.map_err(db_err)?;
                c.execute(&sql, &refs).await.map_err(sql_err)?;
                Ok(json!({ "id": id, "updated": true, "vector_dropped": dropped }))
            }
        }
    }

    /// Forgets a memory: hidden from searches and profiles, kept in history, restorable; `hard` deletes the row.
    pub async fn forget(&self, id: &str, reason: Option<&str>, hard: bool) -> Res<Value> {
        match self {
            Store::Engine(e, _) => {
                let mut a = json!({ "table": TABLE, "id": id, "hard": hard });
                if let Some(r) = reason {
                    a["reason"] = json!(r);
                }
                e.op("memory_forget", a, None).await.map_err(engine_err)
            }
            Store::Sql(db) => {
                let now = self.get(id).await?.ok_or_else(|| Fail::not_found(format!("there is no memory {id:?}")))?;
                let c = db.conn().await.map_err(db_err)?;
                if hard {
                    c.execute(&format!("delete from {TABLE} where id = $1"), &[&id]).await.map_err(sql_err)?;
                    return Ok(json!({ "id": id, "forgotten": true, "deleted": true }));
                }
                let mut meta = now["meta"].clone();
                meta["status"] = json!("forgotten");
                if let Some(r) = reason {
                    meta["reason"] = json!(r);
                }
                c.execute(
                    &format!("update {TABLE} set meta = cast($2::text as jsonb), updated_ms = $3 where id = $1"),
                    &[&id, &meta.to_string(), &now_ms()],
                )
                .await
                .map_err(sql_err)?;
                Ok(json!({ "id": id, "forgotten": true, "deleted": false }))
            }
        }
    }

    /// Deletes every memory whose scope's `user_id` is `user`: how many.
    pub async fn erase_user(&self, user: &str) -> Res<u64> {
        let c = self.db().conn().await.map_err(db_err)?;
        match c.execute(&format!("delete from {TABLE} where scope->>'user_id' = $1"), &[&user]).await {
            Ok(n) => Ok(n),
            Err(e) if missing(&e) => Ok(0),
            Err(e) => Err(sql_err(e)),
        }
    }

    /// The best `k` memories for a search, best first, each with `score` and `signals`.
    pub async fn search(&self, s: &Search) -> Res<Vec<Value>> {
        if let Store::Engine(e, _) = self {
            let mut a = json!({ "table": TABLE, "scope": s.scope, "k": s.k, "include_forgotten": s.include_forgotten });
            if let Some(q) = &s.query {
                a["query"] = json!(q);
            }
            if let Some(v) = &s.embedding {
                a["vector"] = json!(v);
            }
            if !s.tags.is_empty() {
                a["tags"] = json!(s.tags);
            }
            if !s.entities.is_empty() {
                a["entities"] = json!(s.entities);
            }
            if let Some(k) = &s.kind {
                a["kind"] = json!(k);
            }
            if let Some(x) = s.since_ms {
                a["since_ms"] = json!(x);
            }
            if let Some(x) = s.until_ms {
                a["until_ms"] = json!(x);
            }
            if let Some(x) = s.min_importance {
                a["min_importance"] = json!(x);
            }
            return match e.op("memory_search", a, None).await {
                Ok(v) => Ok(v["memories"].as_array().cloned().unwrap_or_default()),
                // nothing remembered yet: the table doesn't exist
                Err(err) if err.message.contains("does not exist") || err.message.contains("no table") => Ok(vec![]),
                Err(err) => Err(engine_err(err)),
            };
        }
        let c = self.db().conn().await.map_err(db_err)?;
        // the filters both rankings share
        let mut wh = vec!["scope @> cast($1::text as jsonb)".to_string()];
        let mut params: Vec<Box<dyn fb_db::tokio_postgres::types::ToSql + Sync + Send>> = vec![Box::new(Value::Object(s.scope.clone()).to_string())];
        if !s.include_forgotten {
            wh.push("coalesce(meta->>'status', 'active') = 'active'".into());
        }
        if !s.tags.is_empty() {
            params.push(Box::new(set_of(&s.tags).to_string()));
            wh.push(format!("tags @> cast(${}::text as jsonb)", params.len()));
        }
        if let Some(k) = &s.kind {
            params.push(Box::new(k.clone()));
            wh.push(format!("meta->>'kind' = ${}", params.len()));
        }
        if let Some(x) = s.since_ms {
            params.push(Box::new(x));
            wh.push(format!("created_ms >= ${}", params.len()));
        }
        if let Some(x) = s.until_ms {
            params.push(Box::new(x));
            wh.push(format!("created_ms <= ${}", params.len()));
        }
        if let Some(x) = s.min_importance {
            params.push(Box::new(x));
            wh.push(format!("importance >= ${}", params.len()));
        }
        let base = wh.join(" and ");
        let n = params.len();
        let mut text_rank: HashMap<String, usize> = HashMap::new();
        let mut vector_rank: HashMap<String, (usize, f64)> = HashMap::new();
        if let Some(q) = s.query.as_deref().filter(|q| !q.trim().is_empty()) {
            // any of the question's words (a memory rarely holds all of them), ranked by how well it covers them
            let sql = format!(
                "select id from {TABLE}, (select cast(replace(cast(plainto_tsquery('english', ${}) as text), ' & ', ' | ') as tsquery) as q) as qq \
                 where {base} and fts @@ q order by ts_rank_cd(fts, q) desc, updated_ms desc limit {CANDIDATES}",
                n + 1
            );
            let mut ps: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = params.iter().map(|p| p.as_ref() as _).collect();
            ps.push(&q);
            let rows = c.query(&sql, &ps).await.map_err(sql_err)?;
            for (i, r) in rows.iter().enumerate() {
                text_rank.insert(r.get(0), i + 1);
            }
        }
        if let Some(v) = s.embedding.as_deref().and_then(normalized) {
            let lit = literal(&v);
            let sim = format!("(select sum(a * b) from unnest(embedding, cast(${}::text as real[])) as u(a, b))", n + 1);
            let sql = format!(
                "select id, cast({sim} as double precision) as s from {TABLE} where {base} and embedding is not null \
                 and cardinality(embedding) = {} order by s desc nulls last limit {CANDIDATES}",
                v.len()
            );
            let mut ps: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> = params.iter().map(|p| p.as_ref() as _).collect();
            ps.push(&lit);
            let rows = c.query(&sql, &ps).await.map_err(sql_err)?;
            for (i, r) in rows.iter().enumerate() {
                vector_rank.insert(r.get(0), (i + 1, r.get::<_, Option<f64>>(1).unwrap_or(0.0)));
            }
        }
        let ids: Vec<String> = text_rank.keys().chain(vector_rank.keys()).cloned().collect::<HashSet<_>>().into_iter().collect();
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let rows = c.query(&format!("select {COLUMNS} from {TABLE} where id = any($1)"), &[&ids]).await.map_err(sql_err)?;
        let asked: HashSet<String> = s.entities.iter().map(|e| e.trim().to_lowercase()).collect();
        let now = now_ms();
        let mut out: Vec<Value> = rows
            .iter()
            .map(|r| {
                let mut m = row_json(r);
                let id = m["id"].as_str().unwrap_or("").to_string();
                let tr = text_rank.get(&id).copied();
                let vr = vector_rank.get(&id).map(|x| x.0);
                let sim = vector_rank.get(&id).map(|x| x.1);
                let ents = m["entities"].as_object().map_or(0, |o| o.keys().filter(|k| asked.contains(*k)).count());
                let imp = m["importance"].as_f64().unwrap_or(0.5);
                let (sc, rec) = score(tr, vr, now - m["updated_ms"].as_i64().unwrap_or(now), imp, ents);
                m["score"] = json!(sc);
                m["signals"] = json!({
                    "text_rank": tr, "vector_rank": vr, "similarity": sim, "recency": rec, "importance": imp, "entities_matched": ents,
                });
                m
            })
            .collect();
        out.sort_by(|a, b| b["score"].as_f64().unwrap_or(0.0).total_cmp(&a["score"].as_f64().unwrap_or(0.0)));
        out.truncate(s.k.max(1));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_follow_the_engine() {
        let near = |c: &str, sim: Option<f64>| vec![json!({ "id": "m1", "content": c, "similarity": sim })];
        assert_eq!(suggestion("Alice is vegetarian", &near("alice is Vegetarian.", None)), "duplicate:m1");
        assert_eq!(suggestion("Alice is a vegetarian now", &near("Alice is a vegetarian", None)), "update:m1");
        assert_eq!(suggestion("Bob likes tea", &near("Alice is a vegetarian", Some(0.95))), "update:m1");
        assert_eq!(suggestion("Bob likes tea", &near("Alice is a vegetarian", Some(0.3))), "add");
        assert_eq!(suggestion("anything", &[]), "add");
    }

    #[test]
    fn scores_fuse_ranks_and_boosts() {
        let (both, _) = score(Some(1), Some(1), 0, 0.5, 0);
        let (text, _) = score(Some(1), None, 0, 0.5, 0);
        assert!(both > text);
        let (old, rec) = score(Some(1), None, 30 * 86_400_000, 0.5, 0);
        assert!((rec - 0.5).abs() < 1e-9 && old < text);
        let (named, _) = score(Some(1), None, 0, 0.5, 2);
        assert!((named - text - 0.006).abs() < 1e-9);
    }

    #[test]
    fn sets_and_vectors() {
        assert_eq!(set_of(&["Travel".into(), " ".into()]), json!({ "travel": true }));
        assert_eq!(normalized(&[3.0, 4.0]).unwrap(), vec![0.6, 0.8]);
        assert!(normalized(&[0.0, 0.0]).is_none());
        assert_eq!(literal(&[1.0, 0.5]), "{1,0.5}");
    }
}
