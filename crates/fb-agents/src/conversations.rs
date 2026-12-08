//! A framework's conversation history on `/agents/v1/conversations` (Mastra's threads and messages): kept on main per
//! agent, outside any run, so a conversation outlives its runs and is read the same way in every one.
//!
//! - `PUT, GET, DELETE /conversations/threads/{id}`, `GET /conversations/threads?resource_id=&order=&dir=&limit=&offset=`
//! - `POST /conversations/messages` (store or replace), `POST /conversations/messages/query`,
//!   `POST /conversations/messages/delete`

use crate::{Agents, Fail, Res, Who, now_ms};
use serde_json::{Value, json};
use tokio_postgres::types::ToSql;

/// Biggest message or metadata the server keeps, as JSON text.
const MAX_VALUE: usize = 4 << 20;
const MAX_ID: usize = 200;
/// Most messages stored, read by id, or deleted in one call; most threads in one query.
const MAX_BATCH: usize = 500;
const MAX_THREADS: usize = 100;
const MAX_LIMIT: i64 = 1000;

fn id_of(v: &Value, what: &str) -> Res<String> {
    match v {
        Value::String(s) if !s.is_empty() && s.chars().count() <= MAX_ID => Ok(s.clone()),
        _ => Err(Fail::bad(format!("{what}: a string of 1 to {MAX_ID} characters"))),
    }
}

fn opt_id(v: &Value, what: &str) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        v => id_of(v, what).map(Some),
    }
}

fn json_text(v: &Value, what: &str) -> Res<Option<String>> {
    match v {
        Value::Null => Ok(None),
        v => {
            let s = v.to_string();
            if s.len() > MAX_VALUE {
                return Err(Fail::bad(format!("{what}: at most {} MB as JSON", MAX_VALUE >> 20)));
            }
            Ok(Some(s))
        }
    }
}

fn ms_of(v: &Value, what: &str) -> Res<Option<i64>> {
    match v {
        Value::Null => Ok(None),
        v => v.as_i64().map(Some).ok_or_else(|| Fail::bad(format!("{what}: milliseconds since 1970"))),
    }
}

fn ids_of(v: &Value, what: &str, max: usize) -> Res<Option<Vec<String>>> {
    match v {
        Value::Null => Ok(None),
        Value::Array(a) if a.len() <= max => a.iter().map(|x| id_of(x, what)).collect::<Res<Vec<_>>>().map(Some),
        _ => Err(Fail::bad(format!("{what}: a list of at most {max} ids"))),
    }
}

fn parse(s: Option<String>) -> Value {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

const THREAD_COLS: &str = "id, resource_id, title, metadata, created_at, updated_at";
const MESSAGE_COLS: &str = "id, thread_id, resource_id, role, kind, content, created_at";

fn thread_json(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, String>(0), "resource_id": r.get::<_, String>(1), "title": r.get::<_, Option<String>>(2),
        "metadata": parse(r.get(3)), "created_at": r.get::<_, i64>(4), "updated_at": r.get::<_, i64>(5),
    })
}

fn message_json(r: &tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, String>(0), "thread_id": r.get::<_, String>(1), "resource_id": r.get::<_, Option<String>>(2),
        "role": r.get::<_, String>(3), "kind": r.get::<_, Option<String>>(4), "content": parse(Some(r.get(5))),
        "created_at": r.get::<_, i64>(6),
    })
}

/// `$n` placeholders for `vals`, pushed onto `params`.
fn list<'a>(vals: &'a [String], params: &mut Vec<&'a (dyn ToSql + Sync)>) -> String {
    let mut out = Vec::with_capacity(vals.len());
    for v in vals {
        params.push(v);
        out.push(format!("${}", params.len()));
    }
    out.join(", ")
}

impl Agents {
    /// `PUT /conversations/threads/{id}` `{resource_id, title?, metadata?, created_at?, updated_at?}`: stores (or
    /// replaces) a thread; a replaced thread keeps when it was made unless `created_at` is given.
    pub async fn put_conv_thread(&self, who: &Who, id: &str, req: &Value) -> Res<Value> {
        let owner = self.owner(who).await?;
        id_of(&json!(id), "id")?;
        let resource = id_of(&req["resource_id"], "resource_id")?;
        let title = match &req["title"] {
            Value::Null => None,
            Value::String(s) if s.chars().count() <= 1000 => Some(s.clone()),
            _ => return Err(Fail::bad("title: a string of at most 1000 characters")),
        };
        let metadata = json_text(&req["metadata"], "metadata")?;
        let now = now_ms();
        let updated = ms_of(&req["updated_at"], "updated_at")?.unwrap_or(now);
        let c = self.db().conn().await?;
        let old: Option<i64> = c
            .query_opt("select created_at from agents.conv_threads where owner = $1 and id = $2", &[&owner, &id])
            .await?
            .map(|r| r.get(0));
        let created = ms_of(&req["created_at"], "created_at")?.or(old).unwrap_or(now);
        c.execute("delete from agents.conv_threads where owner = $1 and id = $2", &[&owner, &id]).await?;
        c.execute(
            "insert into agents.conv_threads (owner, id, resource_id, title, metadata, created_at, updated_at) \
             values ($1, $2, $3, $4, $5, $6, $7)",
            &[&owner, &id, &resource, &title, &metadata, &created, &updated],
        )
        .await?;
        if old.is_some() {
            // a thread moved to another resource takes its messages along
            c.execute(
                "update agents.conv_messages set resource_id = $3 where owner = $1 and thread_id = $2",
                &[&owner, &id, &resource],
            )
            .await?;
        }
        Ok(json!({ "id": id, "resource_id": resource, "title": title, "metadata": parse(metadata), "created_at": created, "updated_at": updated }))
    }

    /// `GET /conversations/threads/{id}`.
    pub async fn get_conv_thread(&self, who: &Who, id: &str) -> Res<Value> {
        let owner = self.owner(who).await?;
        let c = self.db().conn().await?;
        let r = c
            .query_opt(&format!("select {THREAD_COLS} from agents.conv_threads where owner = $1 and id = $2"), &[&owner, &id])
            .await?
            .ok_or_else(|| Fail::not_found(format!("no conversation thread {id}")))?;
        Ok(thread_json(&r))
    }

    /// `GET /conversations/threads?resource_id=&order=created_at|updated_at&dir=asc|desc&limit=&offset=`: threads,
    /// newest first by default, with the total.
    pub async fn list_conv_threads(&self, who: &Who, resource: Option<&str>, order: Option<&str>, dir: Option<&str>, limit: i64, offset: i64) -> Res<Value> {
        let owner = self.owner(who).await?;
        let col = match order.unwrap_or("created_at") {
            "created_at" => "created_at",
            "updated_at" => "updated_at",
            o => return Err(Fail::bad(format!("order: created_at or updated_at, not {o}"))),
        };
        let dir = match dir.unwrap_or("desc") {
            "asc" | "ASC" => "asc",
            "desc" | "DESC" => "desc",
            d => return Err(Fail::bad(format!("dir: asc or desc, not {d}"))),
        };
        let (limit, offset) = (limit.clamp(1, MAX_LIMIT), offset.max(0));
        let c = self.db().conn().await?;
        let rows = c
            .query(
                &format!(
                    "select {THREAD_COLS} from agents.conv_threads where owner = $1 and ($2::text is null or resource_id = $2) \
                     order by {col} {dir}, id {dir} limit {limit} offset {offset}"
                ),
                &[&owner, &resource],
            )
            .await?;
        let total: i64 = c
            .query_one(
                "select count(*) from agents.conv_threads where owner = $1 and ($2::text is null or resource_id = $2)",
                &[&owner, &resource],
            )
            .await?
            .get(0);
        Ok(json!({ "threads": rows.iter().map(thread_json).collect::<Vec<_>>(), "total": total }))
    }

    /// `DELETE /conversations/threads/{id}`: the thread and its messages.
    pub async fn delete_conv_thread(&self, who: &Who, id: &str) -> Res<Value> {
        let owner = self.owner(who).await?;
        let c = self.db().conn().await?;
        let m = c.execute("delete from agents.conv_messages where owner = $1 and thread_id = $2", &[&owner, &id]).await?;
        let t = c.execute("delete from agents.conv_threads where owner = $1 and id = $2", &[&owner, &id]).await?;
        Ok(json!({ "id": id, "deleted": t, "messages": m }))
    }

    /// `POST /conversations/messages` `{messages: [{id, thread_id, resource_id?, role, kind?, content, created_at?}]}`:
    /// stores (or replaces) messages. Each one's thread must exist; it is marked updated.
    pub async fn put_conv_messages(&self, who: &Who, req: &Value) -> Res<Value> {
        let owner = self.owner(who).await?;
        let list = req["messages"].as_array().ok_or_else(|| Fail::bad("messages: a list of {id, thread_id, role, content}"))?;
        if list.len() > MAX_BATCH {
            return Err(Fail::bad(format!("messages: at most {MAX_BATCH}")));
        }
        let now = now_ms();
        let mut rows = Vec::with_capacity(list.len());
        for m in list {
            let id = id_of(&m["id"], "messages[].id")?;
            let thread = id_of(&m["thread_id"], "messages[].thread_id")?;
            let resource = opt_id(&m["resource_id"], "messages[].resource_id")?;
            let role = id_of(&m["role"], "messages[].role")?;
            let kind = opt_id(&m["kind"], "messages[].kind")?;
            let content = json_text(&m["content"], "messages[].content")?.ok_or_else(|| Fail::bad("messages[].content is required"))?;
            let created = ms_of(&m["created_at"], "messages[].created_at")?.unwrap_or(now);
            rows.push((id, thread, resource, role, kind, content, created));
        }
        let c = self.db().conn().await?;
        let mut threads: Vec<&String> = rows.iter().map(|r| &r.1).collect();
        threads.sort();
        threads.dedup();
        for t in &threads {
            let found = c
                .query_opt("select resource_id from agents.conv_threads where owner = $1 and id = $2", &[&owner, t])
                .await?;
            if found.is_none() {
                return Err(Fail::bad(format!("messages[].thread_id: no conversation thread {t}")));
            }
        }
        for (id, thread, resource, role, kind, content, created) in &rows {
            c.execute("delete from agents.conv_messages where owner = $1 and id = $2", &[&owner, id]).await?;
            c.execute(
                "insert into agents.conv_messages (owner, id, thread_id, resource_id, role, kind, content, created_at) \
                 values ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[&owner, id, thread, resource, role, kind, content, created],
            )
            .await?;
        }
        for t in &threads {
            c.execute("update agents.conv_threads set updated_at = $3 where owner = $1 and id = $2", &[&owner, t, &now]).await?;
        }
        Ok(json!({ "stored": rows.len() }))
    }

    /// `POST /conversations/messages/query` `{threads?, resource_id?, ids?, from?, to?, from_exclusive?, to_exclusive?,
    /// dir?, limit?, offset?}`: messages by `created_at` (oldest first by default), with the total. At least one of
    /// `threads`, `resource_id` and `ids`.
    pub async fn query_conv_messages(&self, who: &Who, req: &Value) -> Res<Value> {
        let owner = self.owner(who).await?;
        let threads = ids_of(&req["threads"], "threads", MAX_THREADS)?;
        let resource = opt_id(&req["resource_id"], "resource_id")?;
        let ids = ids_of(&req["ids"], "ids", MAX_BATCH)?;
        if threads.is_none() && resource.is_none() && ids.is_none() {
            return Err(Fail::bad("threads, resource_id or ids"));
        }
        let from = ms_of(&req["from"], "from")?;
        let to = ms_of(&req["to"], "to")?;
        let dir = match req["dir"].as_str().unwrap_or("asc") {
            "asc" | "ASC" => "asc",
            "desc" | "DESC" => "desc",
            d => return Err(Fail::bad(format!("dir: asc or desc, not {d}"))),
        };
        let limit = req["limit"].as_i64().unwrap_or(MAX_LIMIT).clamp(0, MAX_LIMIT);
        let offset = req["offset"].as_i64().unwrap_or(0).max(0);
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![&owner];
        let mut wh = vec!["owner = $1".to_string()];
        if let Some(t) = &threads {
            if t.is_empty() {
                return Ok(json!({ "messages": [], "total": 0 }));
            }
            wh.push(format!("thread_id in ({})", list(t, &mut params)));
        }
        if let Some(r) = &resource {
            params.push(r);
            wh.push(format!("resource_id = ${}", params.len()));
        }
        if let Some(i) = &ids {
            if i.is_empty() {
                return Ok(json!({ "messages": [], "total": 0 }));
            }
            wh.push(format!("id in ({})", list(i, &mut params)));
        }
        if let Some(f) = &from {
            params.push(f);
            wh.push(format!("created_at {} ${}", if req["from_exclusive"] == true { ">" } else { ">=" }, params.len()));
        }
        if let Some(t) = &to {
            params.push(t);
            wh.push(format!("created_at {} ${}", if req["to_exclusive"] == true { "<" } else { "<=" }, params.len()));
        }
        let where_ = wh.join(" and ");
        let c = self.db().conn().await?;
        let rows = if limit == 0 {
            vec![]
        } else {
            c.query(
                &format!(
                    "select {MESSAGE_COLS} from agents.conv_messages where {where_} order by created_at {dir}, id {dir} \
                     limit {limit} offset {offset}"
                ),
                &params,
            )
            .await?
        };
        let total: i64 = c.query_one(&format!("select count(*) from agents.conv_messages where {where_}"), &params).await?.get(0);
        Ok(json!({ "messages": rows.iter().map(message_json).collect::<Vec<_>>(), "total": total }))
    }

    /// `POST /conversations/messages/delete` `{ids}`.
    pub async fn delete_conv_messages(&self, who: &Who, req: &Value) -> Res<Value> {
        let owner = self.owner(who).await?;
        let ids = ids_of(&req["ids"], "ids", MAX_BATCH)?.ok_or_else(|| Fail::bad("ids: the messages to delete"))?;
        if ids.is_empty() {
            return Ok(json!({ "deleted": 0 }));
        }
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![&owner];
        let sql = format!("delete from agents.conv_messages where owner = $1 and id in ({})", list(&ids, &mut params));
        let c = self.db().conn().await?;
        let n = c.execute(&sql, &params).await?;
        Ok(json!({ "deleted": n }))
    }
}
