//! The GraphQL API at `/graphql/v1`, compatible with Supabase's (pg_graphql's schema conventions), so GraphQL
//! clients, GraphiQL and codegen work against it unchanged.
//!
//! The schema is made from the REST API's schema cache (`fb_rest`), and made again when that cache is read again
//! (every 30 s, or at once when a request names a field the schema lacks: a table made a moment ago). It is made per
//! role, from that role's privileges, as pg_graphql does: anon sees only what anon was granted.
//!
//! Every request runs in one transaction as the caller's database role, with their token's claims in
//! `request.jwt.claims`, exactly as REST does: row-level security applies, and `auth.uid()` works in policies. A
//! query is one SQL statement; a mutation is one per root field, in order, all or nothing.
//!
//! - `POST /graphql/v1`: `{"query", "variables"?, "operationName"?}` (or the document alone, as
//!   `Content-Type: application/graphql`).
//! - `GET /graphql/v1?query=...&variables=...&operationName=...`: queries only.
//!
//! Answers are `{"data": ...}`, or `{"data": null, "errors": [{"message", "locations"?}]}` (status 200; 401 when
//! the request carries no valid key).

pub mod exec;
pub mod introspect;
pub mod model;
pub mod parse;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use exec::{Ctx, GqlError, Out, Step};
use fb_auth::Caller;
use fb_rest::Rest;
use fb_rest::schema::Schema;
use model::{Extras, Model};
use parse::OpKind;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};

pub const PREFIX: &str = "/graphql/v1";

/// At most one forced schema read this often, however many unknown fields arrive.
const RELOAD_GAP: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct Graphql {
    inner: Arc<Inner>,
}

struct Inner {
    rest: Rest,
    /// The models made from the REST cache's current schema, by role.
    cache: RwLock<Option<(Arc<Schema>, HashMap<String, Arc<Model>>)>>,
    /// When the schema was last read again because of an unknown field.
    forced: Mutex<Instant>,
}

/// A request's parts.
#[derive(Debug, Default)]
pub struct Request {
    pub query: String,
    pub variables: Map<String, Value>,
    pub operation_name: Option<String>,
}

impl Graphql {
    pub fn new(rest: Rest) -> Graphql {
        Graphql {
            inner: Arc::new(Inner { rest, cache: RwLock::new(None), forced: Mutex::new(Instant::now() - RELOAD_GAP * 2) }),
        }
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route(PREFIX, get(on_get).post(on_post))
            .with_state(self.clone())
            .layer(axum::middleware::from_fn_with_state(self.inner.rest.auth().clone(), fb_auth::cors))
    }

    /// The model `role` sees, made again if the REST schema cache was read again since (or now, if `fresh`).
    pub async fn model(&self, role: &str, fresh: bool) -> Result<Arc<Model>, GqlError> {
        let rest = &self.inner.rest;
        let schema = if fresh { rest.reload().await } else { rest.schema().await }.map_err(|e| GqlError::new(e.message))?;
        if let Some((s, models)) = self.inner.cache.read().await.as_ref() {
            if Arc::ptr_eq(s, &schema) {
                if let Some(m) = models.get(role) {
                    return Ok(m.clone());
                }
            }
        }
        let extras = Extras::load(rest.db(), rest.schemas()).await.map_err(|e| {
            tracing::error!("graphql: reading the catalog: {e}");
            GqlError::new("the schema could not be read: try again")
        })?;
        let models: HashMap<String, Arc<Model>> =
            model::ROLES.iter().map(|r| (r.to_string(), Arc::new(Model::build(&schema, &extras, r, rest.max_rows())))).collect();
        let m = models.get(role).cloned().ok_or_else(|| GqlError::new(format!("no schema for role {role}")))?;
        *self.inner.cache.write().await = Some((schema, models));
        Ok(m)
    }

    /// Waits its turn for a forced read of the schema: one at a time, at most one per `RELOAD_GAP`, so a flood of
    /// unknown names can't hammer the catalog, and a table made a moment ago is always found.
    async fn force_turn(&self) {
        let mut last = self.inner.forced.lock().await;
        let wait = RELOAD_GAP.saturating_sub(last.elapsed());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        *last = Instant::now();
    }

    /// Runs a request as `caller`: the answer's JSON text. `read_only`: mutations are refused (a GET).
    pub async fn execute(&self, caller: &Caller, req: &Request, read_only: bool) -> String {
        match self.answer(caller, req, read_only).await {
            Ok(data) => format!("{{\"data\":{}}}", data.text()),
            Err(errs) => json!({ "data": null, "errors": errs.iter().map(GqlError::json).collect::<Vec<_>>() }).to_string(),
        }
    }

    async fn answer(&self, caller: &Caller, req: &Request, read_only: bool) -> Result<Out, Vec<GqlError>> {
        let doc = parse::parse(&req.query).map_err(|e| vec![GqlError::at(e.message, e.pos)])?;
        let op = exec::pick(&doc, req.operation_name.as_deref()).map_err(|e| vec![e])?;
        match op.kind {
            OpKind::Subscription => {
                return Err(vec![GqlError::at("subscriptions are not served here: listen to changes over realtime (/realtime/v1)", op.pos)]);
            }
            OpKind::Mutation if read_only => return Err(vec![GqlError::at("a mutation is sent with POST", op.pos)]),
            _ => {}
        }
        let (role, _) = fb_rest::role_and_claims(caller);
        let mut fresh = false;
        loop {
            let model = self.model(role, fresh).await.map_err(|e| vec![e])?;
            let vars = exec::variables(&model, op, &req.variables).map_err(|e| vec![e])?;
            let cx = Ctx { model: &model, doc: &doc, vars };
            let planned = match op.kind {
                OpKind::Mutation => exec::plan_mutation(&cx, op).map(Planned::Mutation),
                _ => exec::plan_query(&cx, op).map(Planned::Query),
            };
            match planned {
                Err(e) if e.unknown_root && !fresh => {
                    self.force_turn().await;
                    fresh = true;
                    continue;
                }
                Err(e) => return Err(vec![e]),
                // `__type(name:)` of a type not (yet) known: read the schema again once, as for an unknown root field
                Ok(Planned::Query(p)) if p.unknown_type && !fresh => {
                    self.force_turn().await;
                    fresh = true;
                    continue;
                }
                Ok(Planned::Query(p)) => {
                    let row = match &p.stmt {
                        None => None,
                        Some(st) => Some(self.run(caller, &[st], |_, _| Ok(())).await.map_err(|e| vec![e])?.remove(0)),
                    };
                    return Ok(p.shape(row.as_ref()));
                }
                Ok(Planned::Mutation(steps)) => {
                    let runs: Vec<&exec::MutationStep> = steps
                        .iter()
                        .filter_map(|s| match s {
                            Step::Run(m) => Some(m),
                            Step::Const(..) => None,
                        })
                        .collect();
                    let stmts: Vec<&exec::Stmt> = runs.iter().map(|m| &m.stmt).collect();
                    let rows = self
                        .run(caller, &stmts, |i, row| {
                            let m = runs[i];
                            match m.at_most {
                                Some(max) if m.affected(row) > max => Err(GqlError::new(format!(
                                    "{}: {} records would change, more than atMost ({max}), so nothing was changed",
                                    m.key,
                                    m.affected(row)
                                ))),
                                _ => Ok(()),
                            }
                        })
                        .await
                        .map_err(|e| vec![e])?;
                    let mut rows = rows.into_iter();
                    let mut out = vec![];
                    for s in &steps {
                        match s {
                            Step::Const(k, o) => out.push((k.clone(), o.clone())),
                            Step::Run(m) => {
                                let row = rows.next().unwrap_or(Value::Null);
                                out.push((m.key.clone(), m.shape(&row)));
                            }
                        }
                    }
                    return Ok(Out::Obj(out));
                }
            }
        }
    }

    /// Runs `stmts` in order in one transaction as `caller`: each one's row (a JSON value). `check` sees each row as
    /// it comes; an error from it, or from the database, rolls everything back.
    async fn run(
        &self,
        caller: &Caller,
        stmts: &[&exec::Stmt],
        check: impl Fn(usize, &Value) -> Result<(), GqlError>,
    ) -> Result<Vec<Value>, GqlError> {
        let db = self.inner.rest.db();
        let mut c = db.conn().await.map_err(internal)?;
        let tx = c.transaction().await.map_err(sql_error)?;
        let (role, claims) = fb_rest::role_and_claims(caller);
        tx.batch_execute(&format!("set local role {role}")).await.map_err(sql_error)?;
        tx.execute("select set_config('request.jwt.claims', $1, true)", &[&claims]).await.map_err(sql_error)?;
        let mut out = vec![];
        for (i, st) in stmts.iter().enumerate() {
            let refs: Vec<&(dyn fb_db::tokio_postgres::types::ToSql + Sync)> =
                st.params.iter().map(|p| p as &(dyn fb_db::tokio_postgres::types::ToSql + Sync)).collect();
            let rows = tx.query(&st.sql, &refs).await.map_err(sql_error)?;
            let text: Option<String> = rows.first().and_then(|r| r.get::<_, Option<String>>(0));
            let v: Value = match text {
                Some(t) => serde_json::from_str(&t).map_err(internal)?,
                None => Value::Null,
            };
            check(i, &v)?; // dropping `tx` rolls it back
            out.push(v);
        }
        tx.commit().await.map_err(sql_error)?;
        Ok(out)
    }
}

enum Planned {
    Query(exec::QueryPlan),
    Mutation(Vec<Step>),
}

fn internal(e: impl std::fmt::Display) -> GqlError {
    tracing::error!("graphql: {e}");
    GqlError::new("something went wrong on the server: try again")
}

/// The database's refusal, in its own words (they name the policy or constraint, never data the caller can't read).
fn sql_error(e: fb_db::tokio_postgres::Error) -> GqlError {
    match e.as_db_error() {
        Some(d) => {
            let mut m = d.message().to_string();
            if d.code().code() == "42501" {
                m.push_str(" (grant the role this table and check its row-level security policies)");
            }
            GqlError::new(m)
        }
        None => internal(fb_db::sql_words(&e)),
    }
}

fn reply(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], body).into_response()
}

fn refused(status: StatusCode, message: &str) -> Response {
    reply(status, json!({ "data": null, "errors": [{ "message": message }] }).to_string())
}

/// `variables` may be an object, null, or (in a URL) an object's JSON text.
fn variables_of(v: Option<&Value>) -> Result<Map<String, Value>, String> {
    match v {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(o)) => Ok(o.clone()),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(Map::new()),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(o)) => Ok(o),
            Ok(Value::Null) => Ok(Map::new()),
            _ => Err("variables is not a JSON object".into()),
        },
        Some(_) => Err("variables is a JSON object of the variables' values".into()),
    }
}

/// A request from a POST body: JSON `{query, variables, operationName}`, or a GraphQL document as is.
pub fn request_from_body(h: &HeaderMap, body: &[u8]) -> Result<Request, String> {
    let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if ct.starts_with("application/graphql") {
        let query = String::from_utf8(body.to_vec()).map_err(|_| "the document is not UTF-8".to_string())?;
        return Ok(Request { query, ..Request::default() });
    }
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("the body is not JSON: {e}"))?;
    match v {
        Value::Object(o) => {
            let query = o.get("query").and_then(Value::as_str).ok_or("the body has no query: send {\"query\": \"...\"}")?.to_string();
            Ok(Request {
                query,
                variables: variables_of(o.get("variables"))?,
                operation_name: o.get("operationName").and_then(Value::as_str).map(String::from),
            })
        }
        Value::Array(_) => Err("batched requests are not served: send one {\"query\": ...} per request".into()),
        _ => Err("the body is a JSON object: {\"query\": \"...\", \"variables\": {...}}".into()),
    }
}

async fn on_post(State(g): State<Graphql>, h: HeaderMap, body: Bytes) -> Response {
    let caller = match g.inner.rest.auth().caller(&h).await {
        Ok(c) => c,
        Err(f) => return refused(f.status, &f.message),
    };
    let req = match request_from_body(&h, &body) {
        Ok(r) => r,
        Err(m) => return refused(StatusCode::BAD_REQUEST, &m),
    };
    reply(StatusCode::OK, g.execute(&caller, &req, false).await)
}

async fn on_get(State(g): State<Graphql>, h: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let caller = match g.inner.rest.auth().caller(&h).await {
        Ok(c) => c,
        Err(f) => return refused(f.status, &f.message),
    };
    let mut req = Request::default();
    let mut vars = None;
    for (k, v) in url::form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes()) {
        match k.as_ref() {
            "query" => req.query = v.to_string(),
            "operationName" => req.operation_name = Some(v.to_string()),
            "variables" => vars = Some(Value::String(v.to_string())),
            _ => {}
        }
    }
    if req.query.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "give the document as ?query=...");
    }
    req.variables = match variables_of(vars.as_ref()) {
        Ok(v) => v,
        Err(m) => return refused(StatusCode::BAD_REQUEST, &m),
    };
    reply(StatusCode::OK, g.execute(&caller, &req, true).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn requests_are_read() {
        let mut h = HeaderMap::new();
        let r = request_from_body(&h, br#"{"query": "{ a }", "variables": {"x": 1}, "operationName": "Q"}"#).unwrap();
        assert_eq!((r.query.as_str(), r.variables["x"].as_i64(), r.operation_name.as_deref()), ("{ a }", Some(1), Some("Q")));
        let r = request_from_body(&h, br#"{"query": "{ a }", "variables": "{\"x\": 2}"}"#).unwrap();
        assert_eq!(r.variables["x"], 2);
        assert!(request_from_body(&h, br#"[{"query": "{ a }"}]"#).unwrap_err().contains("batched"));
        assert!(request_from_body(&h, br#"{"variables": {}}"#).is_err());
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/graphql"));
        assert_eq!(request_from_body(&h, b"{ b }").unwrap().query, "{ b }");
    }
}
