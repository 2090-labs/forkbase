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
//! - `POST /vault/secrets/<id>/reveal`: its value (admins only, always in the audit log).
//!
//! Values are never logged and never in an error message.

use crate::App;
use crate::studio::service;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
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
    let have = c.query_opt("select 1 from vault.keys limit 1", &[]).await.map_err(|e| fb_db::sql_words(&e))?.is_some();
    if !have {
        let [ei, eo, ai, ao] = new_key();
        let (ei, eo, ai, ao) = (ei.to_vec(), eo.to_vec(), ai.to_vec(), ao.to_vec());
        c.execute(
            "insert into vault.keys (id, enc_ipad, enc_opad, mac_ipad, mac_opad, created_at) values ($1::text::uuid, $2, $3, $4, $5, now())",
            &[&uuid4(), &ei, &eo, &ai, &ao],
        )
        .await
        .map_err(|e| format!("the vault's key: {}", fb_db::sql_words(&e)))?;
        tracing::info!("made the vault's key");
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
