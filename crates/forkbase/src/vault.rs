//! Vault: secrets kept encrypted in the database, as in Supabase's `vault` schema, at `/platform/v1/vault`.
//!
//! The database side (migration 0028) is `vault.secrets` (the ciphertext), `vault.decrypted_secrets` (the plaintext,
//! for the roles granted it), and `vault.create_secret(...)` / `vault.update_secret(...)`. The crypto is plain SQL so it
//! runs the same on Postgres 16 and on the Chronos engine with no extension: SHA-256 in counter mode, sealed with
//! HMAC-SHA256 over the id, the nonce and the ciphertext. `prepare` makes the instance's key once (32 random bytes
//! from the system), stores only the HMAC pads of its two subkeys in `vault.keys`, and grants `service_role` the
//! schema's use. docs/vault.md says what this protects against and what it does not.
//!
//! The API (the service key, or a member: every member lists; admins create, change, delete and reveal):
//!
//! - `GET /vault/secrets`: every secret's id, name, description, key and times; never a value;
//! - `POST /vault/secrets {secret, name, description}`: a new one (201);
//! - `GET /vault/secrets/<id>`: one, without its value;
//! - `PATCH /vault/secrets/<id> {secret?, name?, description?}`: what is sent changes; a new value gets a new nonce;
//! - `DELETE /vault/secrets/<id>`;
//! - `POST /vault/secrets/<id>/reveal`: its value (admins only, always in the audit log);
//! - `GET /vault/keys`: the keys (id, status, how many secrets each seals) and the rotation's progress (admins only);
//! - `POST /vault/keys/rotate`: a new active key; a worker here seals every secret again with it, then retires the old
//!   one (admins only). See "Rotation" below.
//!
//! Values are never logged and never in an error message.
//!
//! ## Rotation
//!
//! Keys are `active` (one: new values are sealed with it), `retiring` (its secrets are being moved) or `retired` (no
//! secret uses it, and its pads are overwritten with nothing). `begin` makes the active key retiring and a new one
//! active, in one transaction. `run` then pages through the secrets on retiring keys by id, `BATCH` at a time, and
//! calls `vault._reseal(id, active)` for each: one row, one statement, a no-op for a row already on the active key. So
//! all the progress is in the rows themselves: a worker stopped halfway (a crash, a restart) loses nothing, and `start`
//! carries on with it at the next start. When no secret is left on a retiring key, `retire` retires it. Reads keep
//! working all along: `vault.decrypted_secrets` opens each row with its own `key_id`.

use crate::App;
use crate::studio::service;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use fb_auth::{Fail, Res};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PREFIX: &str = crate::studio::PREFIX;
/// The largest value the API takes (SQL itself has no limit; the cipher's work grows with the size).
pub const MAX_SECRET: usize = 64 * 1024;
pub const MAX_NAME: usize = 256;
pub const MAX_DESCRIPTION: usize = 1024;
/// What the HMAC subkeys are derived from the instance key with.
const ENC_LABEL: &[u8] = b"forkbase vault encryption";
const MAC_LABEL: &[u8] = b"forkbase vault authentication";

pub fn router(app: App) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/vault/secrets"), get(list).post(create))
        .route(&format!("{PREFIX}/vault/secrets/{{id}}"), get(one).patch(change).delete(remove))
        .route(&format!("{PREFIX}/vault/secrets/{{id}}/reveal"), post(reveal))
        .route(&format!("{PREFIX}/vault/keys"), get(keys))
        .route(&format!("{PREFIX}/vault/keys/rotate"), post(rotate))
        .with_state(app.clone())
        .layer(axum::middleware::from_fn_with_state(app.auth.clone(), fb_auth::cors))
}

// ---- the key ------------------------------------------------------------------------------------------------------

/// HMAC-SHA256's inner and outer pads of a key of at most 64 bytes.
pub fn pads(key: &[u8]) -> ([u8; 64], [u8; 64]) {
    assert!(key.len() <= 64, "an HMAC-SHA256 key this long is hashed first; ours are 32 bytes");
    let (mut i, mut o) = ([0x36u8; 64], [0x5cu8; 64]);
    for (n, b) in key.iter().enumerate() {
        i[n] ^= b;
        o[n] ^= b;
    }
    (i, o)
}

/// HMAC-SHA256 from a key's pads, as `vault._hmac` computes it.
pub fn hmac(ipad: &[u8; 64], opad: &[u8; 64], msg: &[u8]) -> [u8; 32] {
    let inner = Sha256::new().chain_update(ipad).chain_update(msg).finalize();
    let outer = Sha256::new().chain_update(opad).chain_update(inner).finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer);
    out
}

/// A new instance key's four pads: encryption's inner and outer, then authentication's.
fn new_key() -> [[u8; 64]; 4] {
    let mut master = [0u8; 32];
    rand::fill(&mut master);
    let (mi, mo) = pads(&master);
    let enc = hmac(&mi, &mo, ENC_LABEL);
    let mac = hmac(&mi, &mo, MAC_LABEL);
    // the master key itself is not kept: the pads are all the database needs
    master.fill(0);
    let ((ei, eo), (ai, ao)) = (pads(&enc), pads(&mac));
    [ei, eo, ai, ao]
}

/// A random version 4 UUID, as text.
fn uuid4() -> String {
    let mut b = [0u8; 16];
    rand::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// Makes the instance's vault key if it has none, and grants `service_role` the vault (the roles are made by the REST
/// API's `prepare`, after the migrations). Run at start. A grant that fails is logged: the vault still works for the
/// database's own user.
pub async fn prepare(db: &fb_db::Db) -> Result<(), String> {
    let c = db.conn().await.map_err(|e| e.to_string())?;
    let have =
        c.query_opt("select 1 from vault.keys where status = 'active'", &[]).await.map_err(|e| fb_db::sql_words(&e))?.is_some();
    if !have {
        let [ei, eo, ai, ao] = new_key();
        let (ei, eo, ai, ao) = (ei.to_vec(), eo.to_vec(), ai.to_vec(), ao.to_vec());
        match c.execute(INSERT_KEY, &[&uuid4(), &ei, &eo, &ai, &ao]).await {
            Ok(_) => tracing::info!("made the vault's key"),
            // another server starting on this database made it first: theirs is the one
            Err(e) if e.code().map(|c| c.code()) == Some("23505") => {}
            Err(e) => return Err(format!("the vault's key: {}", fb_db::sql_words(&e))),
        }
    }
    for q in [
        "grant usage on schema vault to service_role",
        "grant select, delete on vault.secrets to service_role",
        "grant select on vault.decrypted_secrets to service_role",
        "grant execute on function vault.create_secret(text, text, text, uuid) to service_role",
        "grant execute on function vault.update_secret(uuid, text, text, text, uuid) to service_role",
    ] {
        if let Err(e) = c.batch_execute(q).await {
            tracing::warn!("{q}: {}", fb_db::sql_words(&e));
        }
    }
    Ok(())
}

const INSERT_KEY: &str = "insert into vault.keys (id, enc_ipad, enc_opad, mac_ipad, mac_opad, created_at, status) \
                          values ($1::text::uuid, $2, $3, $4, $5, now(), 'active')";

// ---- rotation -----------------------------------------------------------------------------------------------------

/// Secrets sealed again per page of the rotation.
pub const BATCH: i64 = 100;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// What this process's rotation worker for one instance has done (the rows say the rest).
#[derive(Clone, Default, Debug, serde::Serialize)]
pub struct Work {
    pub running: bool,
    /// Secrets sealed again since this worker started.
    pub resealed: u64,
    /// Secrets their own key can't open (changed outside the vault's functions): they keep their old key retiring.
    pub unreadable: Vec<String>,
    pub error: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

/// Each instance's worker, by instance id (several servers in one process, as the tests run, each have their own).
static WORK: LazyLock<Mutex<HashMap<String, Work>>> = LazyLock::new(Default::default);

pub fn work(instance: &str) -> Work {
    WORK.lock().unwrap().get(instance).cloned().unwrap_or_default()
}

/// Marks this instance's worker running; false when one is already.
fn claim(instance: &str) -> bool {
    let mut all = WORK.lock().unwrap();
    let w = all.entry(instance.to_string()).or_default();
    if w.running {
        return false;
    }
    *w = Work { running: true, started_at: Some(now_ms()), ..Default::default() };
    true
}

fn update(instance: &str, f: impl FnOnce(&mut Work)) {
    f(WORK.lock().unwrap().entry(instance.to_string()).or_default());
}

/// Why a rotation didn't begin.
#[derive(Debug)]
pub enum Refused {
    /// Another rotation is moving secrets still.
    Busy,
    Db(String),
}

/// Makes the active key retiring and a new key active, at once. The new key's id.
pub async fn begin(db: &fb_db::Db) -> Result<String, Refused> {
    let words = |e: fb_db::tokio_postgres::Error| match e.code().map(|c| c.code()) {
        // another rotation began at the same moment and made its key active first
        Some("23505") => Refused::Busy,
        _ => Refused::Db(fb_db::sql_words(&e)),
    };
    let mut c = db.conn().await.map_err(|e| Refused::Db(e.to_string()))?;
    let tx = c.transaction().await.map_err(words)?;
    if tx.query_opt("select 1 from vault.keys where status = 'retiring' limit 1", &[]).await.map_err(words)?.is_some() {
        return Err(Refused::Busy);
    }
    tx.execute("update vault.keys set status = 'retiring' where status = 'active'", &[]).await.map_err(words)?;
    let id = uuid4();
    let [ei, eo, ai, ao] = new_key();
    let (ei, eo, ai, ao) = (ei.to_vec(), eo.to_vec(), ai.to_vec(), ao.to_vec());
    tx.execute(INSERT_KEY, &[&id, &ei, &eo, &ai, &ao]).await.map_err(words)?;
    tx.commit().await.map_err(words)?;
    tracing::info!(key = %id, "vault: a new active key; moving the secrets to it");
    Ok(id)
}

/// One page of a rotation's work.
#[derive(Debug, Default)]
pub struct Batch {
    pub resealed: u64,
    /// Ids of the secrets their key couldn't open.
    pub unreadable: Vec<String>,
    /// The last id looked at: the next page starts after it. None: no secret after `after` is on a retiring key.
    pub last: Option<String>,
}

/// Seals again with the active key up to `n` of the secrets on retiring keys whose id (as text) is after `after`.
pub async fn reseal_batch(db: &fb_db::Db, after: &str, n: i64) -> Result<Batch, String> {
    let c = db.conn().await.map_err(|e| e.to_string())?;
    let active: String = c
        .query_opt("select id::text from vault.keys where status = 'active'", &[])
        .await
        .map_err(|e| fb_db::sql_words(&e))?
        .ok_or("the vault has no active key")?
        .get(0);
    let rows = c
        .query(
            "select s.id::text from vault.secrets as s join vault.keys as k on k.id = s.key_id \
             where k.status = 'retiring' and s.id::text > $1 order by 1 limit $2",
            &[&after, &n],
        )
        .await
        .map_err(|e| fb_db::sql_words(&e))?;
    let mut b = Batch::default();
    for r in &rows {
        let id: String = r.get(0);
        match c.query_one("select vault._reseal($1::text::uuid, $2::text::uuid)", &[&id, &active]).await {
            Ok(r) => b.resealed += u64::from(r.get::<_, bool>(0)),
            // the function's own refusal: this row's key can't open it (its words name the id, never a value)
            Err(e) if e.code().map(|c| c.code()) == Some("P0001") && fb_db::sql_words(&e).contains("can't be decrypted") => {
                b.unreadable.push(id.clone())
            }
            Err(e) => return Err(fb_db::sql_words(&e)),
        }
        b.last = Some(id);
    }
    Ok(b)
}

/// Retires every retiring key no secret uses any more: status retired, its pads overwritten with nothing. Their ids.
pub async fn retire(db: &fb_db::Db) -> Result<Vec<String>, String> {
    let c = db.conn().await.map_err(|e| e.to_string())?;
    let ids: Vec<String> = c
        .query("select id::text from vault.keys where status = 'retiring' order by created_at, id", &[])
        .await
        .map_err(|e| fb_db::sql_words(&e))?
        .iter()
        .map(|r| r.get(0))
        .collect();
    let mut done = vec![];
    for id in ids {
        let n = c
            .execute(
                "update vault.keys set status = 'retired', retired_at = now(), enc_ipad = ''::bytea, enc_opad = ''::bytea, \
                 mac_ipad = ''::bytea, mac_opad = ''::bytea \
                 where id = $1::text::uuid and status = 'retiring' \
                 and not exists (select 1 from vault.secrets where key_id = $1::text::uuid)",
                &[&id],
            )
            .await
            .map_err(|e| fb_db::sql_words(&e))?;
        if n > 0 {
            tracing::info!(key = %id, "vault: retired a key no secret uses");
            done.push(id);
        }
    }
    Ok(done)
}

/// Moves every secret on a retiring key to the active key, then retires the keys left with none. One pass; what is
/// done is in the rows, so this is safe to run again (and at once with another server's: each row is locked).
async fn pass(db: &fb_db::Db, instance: &str) -> Result<(), String> {
    let mut after = String::new();
    loop {
        let b = reseal_batch(db, &after, BATCH).await?;
        update(instance, |w| {
            w.resealed += b.resealed;
            w.unreadable.extend(b.unreadable.iter().cloned());
        });
        match b.last {
            Some(last) => after = last,
            None => break,
        }
    }
    retire(db).await?;
    let stuck = work(instance).unreadable.len();
    if stuck > 0 {
        return Err(format!(
            "{stuck} secret(s) can't be decrypted with their key, so it stays retiring: delete or rewrite them \
             (vault.update_secret with a new value), then rotate again to finish"
        ));
    }
    Ok(())
}

/// This instance's rotation worker, when there is work and none runs here yet: one pass, its progress in `work`.
pub fn spawn(db: fb_db::Db, instance: String) -> Option<tokio::task::JoinHandle<()>> {
    if !claim(&instance) {
        return None;
    }
    Some(tokio::spawn(async move {
        // marked finished however this ends, even aborted (a stop): the next start or request may begin again
        struct Done(String);
        impl Drop for Done {
            fn drop(&mut self) {
                update(&self.0, |w| {
                    w.running = false;
                    w.finished_at = Some(now_ms());
                });
            }
        }
        let _done = Done(instance.clone());
        if let Err(e) = pass(&db, &instance).await {
            tracing::warn!("vault rotation: {e}");
            update(&instance, |w| w.error = Some(e));
        }
    }))
}

/// At start: carries on with a rotation a stop or a crash left halfway. Its handle, so stopping the server stops it.
pub fn start(app: &App) -> tokio::task::JoinHandle<()> {
    let (db, instance) = (app.db.clone(), app.instance.clone());
    tokio::spawn(async move {
        let busy = match db.conn().await {
            Ok(c) => c.query_opt("select 1 from vault.keys where status = 'retiring' limit 1", &[]).await.map(|r| r.is_some()),
            Err(_) => return,
        };
        match busy {
            Ok(true) => {
                tracing::info!("vault: carrying on with the key rotation the last run left");
                if let Some(h) = spawn(db, instance) {
                    let _ = h.await;
                }
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("vault rotation: {}", fb_db::sql_words(&e)),
        }
    })
}

// ---- the API ------------------------------------------------------------------------------------------------------

/// A UUID's text form (any case), so a malformed id is a 404 rather than a database error.
pub fn uuid_ok(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { *c == b'-' } else { c.is_ascii_hexdigit() })
}

const COLS: &str = "id::text, name, description, key_id::text, floor(extract(epoch from created_at) * 1000)::bigint, \
                    floor(extract(epoch from updated_at) * 1000)::bigint";

fn show(r: &fb_db::tokio_postgres::Row) -> Value {
    json!({
        "id": r.get::<_, String>(0), "name": r.get::<_, Option<String>>(1), "description": r.get::<_, String>(2),
        "key_id": r.get::<_, Option<String>>(3), "created_at": r.get::<_, i64>(4), "updated_at": r.get::<_, i64>(5),
    })
}

fn sql_fail(e: &fb_db::tokio_postgres::Error) -> Fail {
    match e.code().map(|c| c.code()) {
        Some("23505") => Fail::conflict("a secret with that name is there already: names are unique"),
        // vault.create_secret / update_secret's own refusals (no key, nothing to decrypt): their words, no value in them
        Some("P0001") => Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "vault", fb_db::sql_words(e)),
        Some("3F000" | "42P01" | "42883") => {
            Fail::new(StatusCode::SERVICE_UNAVAILABLE, "vault", "the vault schema is missing: restart Forkbase to set it up")
        }
        _ => Fail::internal(fb_db::sql_words(e)),
    }
}

fn body(b: &Bytes) -> Res<Value> {
    if b.is_empty() {
        return Ok(json!({}));
    }
    let v: Value = serde_json::from_slice(b).map_err(|e| Fail::bad(format!("send JSON: {e}")))?;
    if !v.is_object() {
        return Err(Fail::bad("send a JSON object"));
    }
    Ok(v)
}

/// A text field: absent (None), or a string within `max` bytes. `null` counts as absent.
fn text(v: &Value, key: &str, max: usize) -> Res<Option<String>> {
    match &v[key] {
        Value::Null => Ok(None),
        Value::String(s) if s.len() <= max => Ok(Some(s.clone())),
        Value::String(_) => Err(Fail::bad(format!("{key}: at most {max} bytes"))),
        _ => Err(Fail::bad(format!("{key}: a string"))),
    }
}

fn name_of(v: &Value) -> Res<Option<String>> {
    let n = text(v, "name", MAX_NAME)?.map(|n| n.trim().to_string());
    match n {
        Some(n) if n.is_empty() => Err(Fail::bad("name: not empty (leave it out for no name)")),
        Some(n) if n.chars().any(char::is_control) => Err(Fail::bad("name: no control characters")),
        n => Ok(n),
    }
}

fn id_of(id: &str) -> Res<String> {
    if uuid_ok(id) { Ok(id.to_ascii_lowercase()) } else { Err(Fail::not_found(format!("no secret {id}"))) }
}

async fn find(app: &App, id: &str) -> Res<Value> {
    let c = app.db.conn().await?;
    let row = c
        .query_opt(&format!("select {COLS} from vault.secrets where id = $1::text::uuid"), &[&id])
        .await
        .map_err(|e| sql_fail(&e))?;
    row.map(|r| show(&r)).ok_or_else(|| Fail::not_found(format!("no secret {id}")))
}

async fn list(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let c = app.db.conn().await?;
    let rows = c
        .query(&format!("select {COLS} from vault.secrets order by name, created_at, id"), &[])
        .await
        .map_err(|e| sql_fail(&e))?;
    Ok(Json(json!({ "secrets": rows.iter().map(show).collect::<Vec<_>>() })))
}

async fn one(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    Ok(Json(find(&app, &id_of(&id)?).await?))
}

async fn create(State(app): State<App>, h: HeaderMap, b: Bytes) -> Response {
    match make(&app, &h, &b).await {
        Ok(v) => (StatusCode::CREATED, Json(v)).into_response(),
        Err(f) => f.into_response(),
    }
}

async fn make(app: &App, h: &HeaderMap, b: &Bytes) -> Res<Value> {
    service(app, h).await?;
    let v = body(b)?;
    let secret = text(&v, "secret", MAX_SECRET)?.ok_or_else(|| Fail::bad("secret: the value to keep, a string"))?;
    let name = name_of(&v)?;
    let description = text(&v, "description", MAX_DESCRIPTION)?.unwrap_or_default();
    let c = app.db.conn().await?;
    let row = c
        .query_one("select vault.create_secret($1, $2, $3)::text", &[&secret, &name, &description])
        .await
        .map_err(|e| sql_fail(&e))?;
    let id: String = row.get(0);
    drop(c);
    find(app, &id).await
}

async fn change(State(app): State<App>, h: HeaderMap, Path(id): Path<String>, b: Bytes) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let id = id_of(&id)?;
    let v = body(&b)?;
    let secret = text(&v, "secret", MAX_SECRET)?;
    let name = name_of(&v)?;
    let description = text(&v, "description", MAX_DESCRIPTION)?;
    if secret.is_none() && name.is_none() && description.is_none() {
        return Err(Fail::bad("send what changes: secret, name or description"));
    }
    // 404 before the function's own exception, for a plain answer
    find(&app, &id).await?;
    let c = app.db.conn().await?;
    c.execute("select vault.update_secret($1::text::uuid, $2, $3, $4)", &[&id, &secret, &name, &description])
        .await
        .map_err(|e| sql_fail(&e))?;
    drop(c);
    Ok(Json(find(&app, &id).await?))
}

async fn remove(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<StatusCode> {
    service(&app, &h).await?;
    let id = id_of(&id)?;
    let c = app.db.conn().await?;
    let n = c.execute("delete from vault.secrets where id = $1::text::uuid", &[&id]).await.map_err(|e| sql_fail(&e))?;
    if n == 0 {
        return Err(Fail::not_found(format!("no secret {id}")));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The value, read through `vault.decrypted_secrets` as the database's own user. Admins only (`team::admin_only`).
async fn reveal(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Res<Json<Value>> {
    service(&app, &h).await?;
    let id = id_of(&id)?;
    let c = app.db.conn().await?;
    let row = c
        .query_opt("select id::text, name, decrypted_secret from vault.decrypted_secrets where id = $1::text::uuid", &[&id])
        .await
        .map_err(|e| sql_fail(&e))?
        .ok_or_else(|| Fail::not_found(format!("no secret {id}")))?;
    let value: Option<String> = row.get(2);
    let Some(value) = value else {
        return Err(Fail::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "vault",
            format!("secret {id} can't be decrypted: its key is gone or its row was changed outside vault.update_secret"),
        ));
    };
    Ok(Json(json!({ "id": row.get::<_, String>(0), "name": row.get::<_, Option<String>>(1), "decrypted_secret": value })))
}

/// The keys, how many secrets each seals, and the rotation's progress.
pub async fn status(app: &App) -> Res<Value> {
    // the worker's state is read before the keys as well as after: a worker that ends between the keys' query and a
    // read after it alone would give keys from before its last step (a key still retiring, with no secret) beside a
    // worker already finished, so "stopped" where the rotation is done. A worker marks itself finished only after its
    // writes are committed, so one not running before the query has nothing the query misses.
    let before = work(&app.instance);
    let c = app.db.conn().await?;
    let rows = c
        .query(
            "select k.id::text, k.status, floor(extract(epoch from k.created_at) * 1000)::bigint, \
             floor(extract(epoch from k.retired_at) * 1000)::bigint, count(s.id) \
             from vault.keys as k left join vault.secrets as s on s.key_id = k.id \
             group by k.id, k.status, k.created_at, k.retired_at order by k.created_at, k.id",
            &[],
        )
        .await
        .map_err(|e| sql_fail(&e))?;
    let keys: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<_, String>(0), "status": r.get::<_, String>(1), "created_at": r.get::<_, i64>(2),
                "retired_at": r.get::<_, Option<i64>>(3), "secrets": r.get::<_, i64>(4),
            })
        })
        .collect();
    let remaining: i64 = keys.iter().filter(|k| k["status"] == "retiring").map(|k| k["secrets"].as_i64().unwrap_or(0)).sum();
    let retiring = keys.iter().any(|k| k["status"] == "retiring");
    let w = work(&app.instance);
    // running here (when the keys were read, or since); or begun and not finished (a worker that stopped, or one on
    // another server); or nothing to do
    let state = if before.running || w.running {
        "running"
    } else if retiring {
        "stopped"
    } else {
        "idle"
    };
    Ok(json!({
        "keys": keys,
        "rotation": {
            "state": state, "remaining": remaining, "resealed": w.resealed, "unreadable": w.unreadable,
            "error": w.error, "started_at": w.started_at, "finished_at": w.finished_at,
        },
    }))
}

async fn keys(State(app): State<App>, h: HeaderMap) -> Res<Json<Value>> {
    service(&app, &h).await?;
    Ok(Json(status(&app).await?))
}

/// Begins a rotation (or carries on with one that stopped) and answers 202 with the progress; 409 while one runs.
async fn rotate(State(app): State<App>, h: HeaderMap) -> Response {
    let go = async {
        service(&app, &h).await?;
        let resumed = match begin(&app.db).await {
            Ok(_) => false,
            Err(Refused::Busy) if work(&app.instance).running => {
                return Err(Fail::conflict("a key rotation is running: see GET /platform/v1/vault/keys for its progress"));
            }
            // begun before (a stop, a crash, secrets that couldn't be opened): carry on with it
            Err(Refused::Busy) => true,
            Err(Refused::Db(e)) => return Err(Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "vault", e)),
        };
        // a worker here may be ending (it has retired the last key and not yet said so): give it a moment
        let mut tries = 0;
        while spawn(app.db.clone(), app.instance.clone()).is_none() {
            tries += 1;
            if resumed || tries > 20 {
                return Err(Fail::conflict("a key rotation is running: see GET /platform/v1/vault/keys for its progress"));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let mut v = status(&app).await?;
        v["resumed"] = resumed.into();
        Ok::<_, Fail>(v)
    };
    match go.await {
        Ok(v) => (StatusCode::ACCEPTED, Json(v)).into_response(),
        Err(f) => f.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    /// `vault._seal` in Rust, to check the SQL against: the same bytes from the same key, id, nonce and text.
    fn seal(enc: &[u8], mac: &[u8], id: &str, nonce: &[u8], plain: &str) -> String {
        let ((ei, eo), (mi, mo)) = (pads(enc), pads(mac));
        let p = plain.as_bytes();
        let mut stream = vec![];
        for block in 0..p.len().div_ceil(32) {
            let mut m = nonce.to_vec();
            m.extend_from_slice(&(block as u32).to_be_bytes());
            stream.extend_from_slice(&hmac(&ei, &eo, &m));
        }
        let ct: Vec<u8> = p.iter().zip(&stream).map(|(a, b)| a ^ b).collect();
        let mut m = id.as_bytes().to_vec();
        m.extend_from_slice(nonce);
        m.extend_from_slice(&ct);
        let mut out = ct.clone();
        out.extend_from_slice(&hmac(&mi, &mo, &m));
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        // test case 2: key "Jefe"
        let (i, o) = pads(b"Jefe");
        assert_eq!(
            hex::encode(hmac(&i, &o, b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn the_sql_cipher_is_this_one() {
        // computed by vault._seal on Postgres 16 and on the Chronos engine 0.9.3 (both gave this)
        let nonce = hex::decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let got = seal(&[0xab; 32], &[0xcd; 32], "22222222-2222-4222-8222-222222222222", &nonce, "hello, vault! this is more than 32 bytes long");
        assert_eq!(got, "/cOt3UHo0dfMfTJSucHR+Clq5r0q7+peXzQ0C3pPPkB96iJB0S34qAsxGQ150V0CFR8XqxLn/N60UX+YmGgg8ue4fmLKWquLzwHurJA=");
    }

    #[test]
    fn keys_are_new_each_time_and_padded() {
        let (a, b) = (new_key(), new_key());
        assert_ne!(a, b);
        // the pads of one key differ by 0x36 ^ 0x5c in every byte
        for k in [0, 2] {
            assert!(a[k].iter().zip(&a[k + 1]).all(|(i, o)| i ^ o == 0x36 ^ 0x5c));
            // a 32-byte key leaves the last 32 bytes as the bare pad
            assert!(a[k][32..].iter().all(|b| *b == 0x36));
        }
    }

    #[test]
    fn ids() {
        let u = uuid4();
        assert!(uuid_ok(&u), "{u}");
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
        assert!(!uuid_ok("not-a-uuid"));
        assert!(!uuid_ok("22222222-2222-4222-8222-22222222222g"));
        assert!(!uuid_ok("2222222222224222822222222222222222222"));
        assert!(uuid_ok("ABCDEF00-2222-4222-8222-222222222222"));
    }

    #[test]
    fn fields() {
        let v = json!({ "name": "  stripe  ", "secret": "x", "description": null, "n": 3 });
        assert_eq!(name_of(&v).unwrap().as_deref(), Some("stripe"));
        assert_eq!(text(&v, "description", 10).unwrap(), None);
        assert!(text(&v, "n", 10).is_err());
        assert!(text(&json!({ "s": "abc" }), "s", 2).is_err());
        assert!(name_of(&json!({ "name": " " })).is_err());
        assert!(name_of(&json!({ "name": "a\nb" })).is_err());
        assert_eq!(name_of(&json!({})).unwrap(), None);
    }
}
