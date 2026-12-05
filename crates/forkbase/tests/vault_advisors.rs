//! The vault (`/platform/v1/vault/secrets`, the `vault` schema) and the advisors (`/platform/v1/advisors`), the same
//! flow in both database modes: secrets made over the API and in SQL, kept encrypted, read back through
//! `vault.decrypted_secrets` by the roles granted it only, changed, refused when tampered with, revealed by admins only
//! (and audited); then a schema with known problems, each found by the right lint, and one fixed.

use crate::common::*;
use fb_core::DbMode;
use reqwest::Method as M;
use serde_json::{Value, json};

struct T {
    base: String,
    http: reqwest::Client,
    service: String,
}

impl T {
    async fn call(&self, m: M, path: &str, key: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(m, format!("{}{path}", self.base)).header("apikey", key).bearer_auth(key);
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }
    async fn svc(&self, m: M, path: &str, body: Option<Value>) -> (u16, Value) {
        let k = self.service.clone();
        self.call(m, path, &k, body).await
    }
    /// SQL as the database's own user: the first result's rows.
    async fn sql(&self, q: &str) -> (u16, Value) {
        let (s, v) = self.svc(M::POST, "/platform/v1/sql", Some(json!({ "query": q }))).await;
        (s, if s == 200 { v["results"].as_array().unwrap().last().cloned().unwrap_or(Value::Null)["rows"].clone() } else { v })
    }
    async fn reveal(&self, id: &str) -> (u16, Value) {
        self.svc(M::POST, &format!("/platform/v1/vault/secrets/{id}/reveal"), None).await
    }
    async fn lints(&self, kind: &str) -> Vec<Value> {
        let (s, v) = self.svc(M::GET, &format!("/platform/v1/advisors?type={kind}"), None).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["type"], kind);
        assert!(v["skipped"].is_array(), "{v}");
        v["lints"].as_array().unwrap().clone()
    }
}

fn has(lints: &[Value], name: &str, object: &str) -> bool {
    lints.iter().any(|l| l["name"] == name && l["metadata"]["name"] == object)
}

async fn vault(t: &T) {
    // ---- made over the API ----
    let (s, a) = t
        .svc(M::POST, "/platform/v1/vault/secrets", Some(json!({ "secret": "sk_test_first-value", "name": "stripe", "description": "test key" })))
        .await;
    assert_eq!(s, 201, "{a}");
    let id = a["id"].as_str().unwrap().to_string();
    assert_eq!((a["name"].as_str(), a["description"].as_str()), (Some("stripe"), Some("test key")), "{a}");
    assert!(!a.to_string().contains("first-value"), "no value in the answer: {a}");
    assert!(a["created_at"].as_i64().unwrap() > 1_700_000_000_000, "{a}");
    assert_eq!(t.svc(M::POST, "/platform/v1/vault/secrets", Some(json!({ "secret": "x", "name": "stripe" }))).await.0, 409, "names are unique");
    assert_eq!(t.svc(M::POST, "/platform/v1/vault/secrets", Some(json!({ "name": "nothing" }))).await.0, 400);
    assert_eq!(t.svc(M::POST, "/platform/v1/vault/secrets", Some(json!({ "secret": "x".repeat(70_000) }))).await.0, 400);
    let (s, list) = t.svc(M::GET, "/platform/v1/vault/secrets", None).await;
    assert_eq!(s, 200, "{list}");
    assert_eq!(list["secrets"].as_array().unwrap().len(), 1, "{list}");
    assert!(!list.to_string().contains("first-value"), "{list}");
    let (s, v) = t.reveal(&id).await;
    assert_eq!((s, v["decrypted_secret"].as_str()), (200, Some("sk_test_first-value")), "{v}");

    // ---- kept encrypted; decrypted by the view ----
    let (s, rows) = t.sql(&format!("select secret, nonce is not null, key_id is not null from vault.secrets where id = '{id}'")).await;
    assert_eq!(s, 200, "{rows}");
    let sealed = rows[0][0].as_str().unwrap();
    assert!(!sealed.contains("first-value") && sealed.len() >= 44, "{rows}");
    assert_eq!((rows[0][1].as_str(), rows[0][2].as_str()), (Some("t"), Some("t")), "{rows}");
    let (_, rows) = t.sql("select decrypted_secret from vault.decrypted_secrets where name = 'stripe'").await;
    assert_eq!(rows[0][0], "sk_test_first-value", "{rows}");

    // ---- made and changed in SQL, as in Supabase ----
    let (s, rows) = t.sql("select vault.create_secret('from SQL: ünïcode and more than thirty-two bytes', 'sql_made', 'made in SQL')::text").await;
    assert_eq!(s, 200, "{rows}");
    let sql_id = rows[0][0].as_str().unwrap().to_string();
    let (_, v) = t.reveal(&sql_id).await;
    assert_eq!(v["decrypted_secret"], "from SQL: ünïcode and more than thirty-two bytes", "{v}");
    let (s, e) = t.sql(&format!("select vault.update_secret('{sql_id}', '')")).await;
    assert_eq!(s, 200, "{e}");
    assert_eq!(t.reveal(&sql_id).await.1["decrypted_secret"], "", "an empty value is a value");

    // ---- who may read it in SQL ----
    for role in ["anon", "authenticated"] {
        for q in ["select count(*) from vault.secrets", "select count(*) from vault.decrypted_secrets", "select vault.create_secret('x')", "select count(*) from vault.keys"] {
            let (s, e) = t.sql(&format!("set role {role}; {q}")).await;
            assert_eq!(s, 400, "{role} must not run {q}: {e}");
        }
    }
    let (s, rows) = t.sql("set role service_role; select count(*) from vault.decrypted_secrets where decrypted_secret is not null").await;
    assert_eq!((s, rows[0][0].as_str()), (200, Some("2")), "the service role reads the vault: {rows}");
    let (s, e) = t.sql("set role service_role; select count(*) from vault.keys").await;
    assert_eq!(s, 400, "never the key: {e}");
    // and may be granted to another role, as in Supabase
    // (roles are the whole Postgres server's: a name of its own, dropped after)
    let reader = fb_core::id("vault_reader_");
    let (s, e) = t
        .sql(&format!("create role {reader} nologin; grant {reader} to current_user; grant usage on schema vault to {reader}; grant select on vault.decrypted_secrets to {reader}"))
        .await;
    assert_eq!(s, 200, "{e}");
    let (s, rows) = t.sql(&format!("set role {reader}; select decrypted_secret from vault.decrypted_secrets where name = 'stripe'")).await;
    assert_eq!((s, rows[0][0].as_str()), (200, Some("sk_test_first-value")), "{rows}");
    let (s, e) = t.sql(&format!("set role {reader}; select count(*) from vault.secrets")).await;
    assert_eq!(s, 400, "granted the view only: {e}");
    let (s, e) = t
        .sql(&format!("revoke select on vault.decrypted_secrets from {reader}; revoke usage on schema vault from {reader}; drop role {reader}"))
        .await;
    assert_eq!(s, 200, "{e}");

    // ---- changed over the API ----
    let (s, v) = t.svc(M::PATCH, &format!("/platform/v1/vault/secrets/{id}"), Some(json!({ "secret": "sk_test_second" }))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["name"], "stripe", "{v}");
    let (_, after) = t.sql(&format!("select secret from vault.secrets where id = '{id}'")).await;
    assert_ne!(after[0][0].as_str(), Some(sealed), "a new value, a new seal");
    assert_eq!(t.reveal(&id).await.1["decrypted_secret"], "sk_test_second");
    let (s, v) = t.svc(M::PATCH, &format!("/platform/v1/vault/secrets/{id}"), Some(json!({ "name": "stripe_test", "description": "rotated" }))).await;
    assert_eq!((s, v["name"].as_str(), v["description"].as_str()), (200, Some("stripe_test"), Some("rotated")), "{v}");
    assert_eq!(t.reveal(&id).await.1["decrypted_secret"], "sk_test_second", "a rename keeps the value");
    assert_eq!(t.svc(M::PATCH, &format!("/platform/v1/vault/secrets/{id}"), Some(json!({}))).await.0, 400);
    assert_eq!(t.svc(M::PATCH, "/platform/v1/vault/secrets/00000000-0000-4000-8000-000000000000", Some(json!({ "name": "x" }))).await.0, 404);
    assert_eq!(t.svc(M::GET, "/platform/v1/vault/secrets/not-an-id", None).await.0, 404);

    // ---- a ciphertext moved to another row doesn't open there ----
    let (s, e) = t.sql(&format!("update vault.secrets set secret = (select secret from vault.secrets where id = '{id}') where id = '{sql_id}'")).await;
    assert_eq!(s, 200, "{e}");
    let (s, v) = t.reveal(&sql_id).await;
    assert_eq!(s, 500, "{v}");
    assert!(v["message"].as_str().unwrap().contains("can't be decrypted"), "{v}");
    let (_, rows) = t.sql(&format!("select decrypted_secret is null from vault.decrypted_secrets where id = '{sql_id}'")).await;
    assert_eq!(rows[0][0], "t", "{rows}");

    // ---- members: everyone lists, admins change and reveal ----
    let add = |email: &str, role: &str| json!({ "email": email, "role": role });
    let (_, v) = t.svc(M::POST, "/platform/v1/members", Some(add("vv@example.com", "viewer"))).await;
    let viewer = v["key"].as_str().unwrap().to_string();
    let (_, v) = t.svc(M::POST, "/platform/v1/members", Some(add("vo@example.com", "operator"))).await;
    let operator = v["key"].as_str().unwrap().to_string();
    let (_, v) = t.svc(M::POST, "/platform/v1/members", Some(add("va@example.com", "admin"))).await;
    let admin = v["key"].as_str().unwrap().to_string();
    assert_eq!(t.call(M::GET, "/platform/v1/vault/secrets", &viewer, None).await.0, 200);
    for k in [&viewer, &operator] {
        assert_eq!(t.call(M::POST, &format!("/platform/v1/vault/secrets/{id}/reveal"), k, None).await.0, 403);
        assert_eq!(t.call(M::POST, "/platform/v1/vault/secrets", k, Some(json!({ "secret": "x" }))).await.0, 403);
        assert_eq!(t.call(M::DELETE, &format!("/platform/v1/vault/secrets/{id}"), k, None).await.0, 403);
    }
    let (s, v) = t.call(M::POST, &format!("/platform/v1/vault/secrets/{id}/reveal"), &admin, None).await;
    assert_eq!((s, v["decrypted_secret"].as_str()), (200, Some("sk_test_second")), "{v}");
    let (_, log) = t.svc(M::GET, "/platform/v1/audit?limit=200", None).await;
    let entries = log["entries"].as_array().unwrap();
    let logged = |actor: &str, status: u16| {
        entries.iter().any(|e| e["actor"] == actor && e["path"].as_str().is_some_and(|p| p.ends_with("/reveal")) && e["status"] == status)
    };
    assert!(logged("va@example.com", 200), "{log}");
    assert!(logged("vv@example.com", 403), "{log}");
    assert!(logged("service key", 200), "{log}");
    assert!(!log.to_string().contains("sk_test_second"), "no value in the audit log");

    // ---- deleted ----
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/vault/secrets/{id}"), None).await.0, 204);
    assert_eq!(t.svc(M::DELETE, &format!("/platform/v1/vault/secrets/{id}"), None).await.0, 404);
    assert_eq!(t.reveal(&id).await.0, 404);
    let (_, list) = t.svc(M::GET, "/platform/v1/vault/secrets", None).await;
    assert_eq!(list["secrets"].as_array().unwrap().len(), 1, "{list}");
}

async fn advisors(t: &T) {
    let setup = "create table public.open_notes (id integer primary key, owner text);
        grant select, insert on public.open_notes to anon;
        create table public.no_key (x integer);
        create table public.parent (id integer primary key);
        create table public.child (id integer primary key, parent_id integer references public.parent (id), n integer);
        create index child_n_a on public.child (n);
        create index child_n_b on public.child (n);
        create table public.mine (id integer primary key, owner text);
        alter table public.mine enable row level security;
        grant select on public.mine to authenticated;
        create policy own on public.mine for select to authenticated using (owner = auth.uid());
        create policy also_own on public.mine for select to authenticated using (owner = (select auth.uid()));
        create table public.locked (id integer primary key);
        alter table public.locked enable row level security;
        create function public.elevated() returns integer language sql security definer as $$ select 1 $$;";
    let (s, e) = t.sql(setup).await;
    assert_eq!(s, 200, "{e}");

    let sec = t.lints("security").await;
    assert!(has(&sec, "rls_disabled_in_public", "open_notes"), "{sec:?}");
    assert!(has(&sec, "anon_write_grants", "open_notes"), "{sec:?}");
    assert!(has(&sec, "rls_enabled_no_policy", "locked"), "{sec:?}");
    assert!(has(&sec, "security_definer_function", "elevated()"), "{sec:?}");
    assert!(has(&sec, "function_search_path_mutable", "elevated()"), "{sec:?}");
    assert!(!has(&sec, "rls_disabled_in_public", "no_key"), "granted to no API role: only the service key reaches it");
    let first = &sec[0];
    for k in ["name", "title", "level", "facing", "categories", "description", "detail", "remediation", "metadata", "cache_key"] {
        assert!(!first[k].is_null(), "{k}: {first}");
    }
    assert_eq!(first["level"], "ERROR", "errors first: {sec:?}");
    for l in &sec {
        let schema = l["metadata"]["schema"].as_str().unwrap_or("");
        assert!(!["vault", "auth", "storage", "forkbase"].contains(&schema), "Forkbase's own schemas are not the app's to fix: {l}");
    }

    let perf = t.lints("performance").await;
    assert!(has(&perf, "no_primary_key", "no_key"), "{perf:?}");
    assert!(has(&perf, "unindexed_foreign_keys", "child.child_parent_id_fkey"), "{perf:?}");
    assert!(has(&perf, "duplicate_index", "child_n_b"), "{perf:?}");
    assert!(has(&perf, "auth_rls_initplan", "mine.own"), "{perf:?}");
    assert!(!has(&perf, "auth_rls_initplan", "mine.also_own"), "{perf:?}");
    assert!(has(&perf, "multiple_permissive_policies", "mine.authenticated.select"), "{perf:?}");
    let fk = perf.iter().find(|l| l["name"] == "unindexed_foreign_keys").unwrap();
    assert!(fk["remediation_sql"].as_str().unwrap().contains("(parent_id)"), "{fk}");

    // the remediation fixes it
    let fix = sec.iter().find(|l| l["name"] == "rls_disabled_in_public" && l["metadata"]["name"] == "open_notes").unwrap();
    let first_statement = fix["remediation_sql"].as_str().unwrap().split(';').next().unwrap().to_string();
    let (s, e) = t.sql(&first_statement).await;
    assert_eq!(s, 200, "{e}");
    let (s, e) = t.sql(fk["remediation_sql"].as_str().unwrap()).await;
    assert_eq!(s, 200, "{e}");
    let sec = t.lints("security").await;
    assert!(!has(&sec, "rls_disabled_in_public", "open_notes"), "{sec:?}");
    assert!(has(&sec, "rls_enabled_no_policy", "open_notes"), "on, with no policy yet: {sec:?}");
    assert!(!has(&t.lints("performance").await, "unindexed_foreign_keys", "child.child_parent_id_fkey"));

    // both kinds at once, the per-kind paths, and a bad kind
    let (s, all) = t.svc(M::GET, "/platform/v1/advisors", None).await;
    assert_eq!((s, all["type"].as_str()), (200, Some("all")), "{all}");
    assert!(all["counts"]["error"].is_u64(), "{all}");
    let (s, v) = t.svc(M::GET, "/platform/v1/advisors/performance", None).await;
    assert_eq!((s, v["type"].as_str()), (200, Some("performance")), "{v}");
    assert_eq!(t.svc(M::GET, "/platform/v1/advisors?type=style", None).await.0, 400);
    let anon = t.svc(M::GET, "/platform/v1/project", None).await.1["keys"]["anon"].as_str().unwrap().to_string();
    assert_eq!(t.call(M::GET, "/platform/v1/advisors", &anon, None).await.0, 403, "the dashboard's API needs the service key");
}

async fn flow(r: &forkbase::Running) {
    let t = T { base: format!("http://{}", r.addr), http: reqwest::Client::new(), service: r.keys.service_role.clone() };
    vault(&t).await;
    advisors(&t).await;
}

#[tokio::test]
async fn vault_advisors_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("vault-pg");
    let r = forkbase::start(config(DbMode::Postgres, data.clone(), Some(pg.url.clone()))).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn vault_advisors_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("vault-chronos");
    let r = forkbase::start(config(DbMode::Chronos, data.clone(), None)).await.expect("started");
    flow(&r).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
