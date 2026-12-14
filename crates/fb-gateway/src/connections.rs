//! Connections (`gateway.connections`): a credential and where it is used, by name.
//!
//! Each kind has a fixed set of fields, some secret (sealed, never returned) and some not (`meta`, returned as they
//! are). An unknown field is refused, so a secret put under the wrong name is never stored in the clear.

use crate::net;
use fb_agents::{Fail, Res};
use fb_auth::keys::Sealer;
use fb_db::Db;
use serde_json::{Map, Value, json};
use std::time::Duration;

/// The kinds of connection.
pub const KINDS: [&str; 12] = [
    "anthropic",
    "openai",
    "openai_compatible",
    "slack",
    "smtp",
    "http",
    "mcp",
    "oauth_google",
    "oauth_microsoft",
    "oauth_github",
    "oauth_slack",
    "oauth2",
];

/// The kinds that are an OAuth app people link their own accounts through (`/gateway/v1/accounts`).
pub const OAUTH_KINDS: [&str; 5] = ["oauth_google", "oauth_microsoft", "oauth_github", "oauth_slack", "oauth2"];

/// A field: its name, whether it must be given, and what it holds.
#[derive(Clone, Copy, PartialEq)]
enum Is {
    Text,
    Url,
    Port,
    Flag,
    /// A list of scopes: words without spaces or commas.
    Scopes,
}

struct Field(&'static str, bool, Is);

/// A kind's secret fields and its other fields.
fn fields(kind: &str) -> Option<(&'static [Field], &'static [Field])> {
    use Is::*;
    Some(match kind {
        "anthropic" => (&[Field("api_key", true, Text)], &[Field("base_url", false, Url), Field("allow_private", false, Flag)]),
        "openai" => (
            &[Field("api_key", true, Text)],
            &[Field("base_url", false, Url), Field("organization", false, Text), Field("allow_private", false, Flag)],
        ),
        "openai_compatible" => (
            &[Field("api_key", false, Text)],
            &[Field("base_url", true, Url), Field("organization", false, Text), Field("allow_private", false, Flag)],
        ),
        "slack" => (
            // `app_token` (xapp-, connections:write) and `approvals_channel` turn on the Slack app: held runs posted
            // there with Approve and Reject, over Socket Mode
            &[Field("bot_token", true, Text), Field("signing_secret", false, Text), Field("app_token", false, Text)],
            &[
                Field("team_id", false, Text),
                Field("default_channel", false, Text),
                Field("approvals_channel", false, Text),
                Field("base_url", false, Url),
                Field("allow_private", false, Flag),
            ],
        ),
        "smtp" => (
            &[Field("password", false, Text)],
            &[
                Field("host", true, Text),
                Field("port", true, Port),
                Field("username", false, Text),
                Field("from", true, Text),
                Field("tls", false, Text),
            ],
        ),
        "http" => (
            &[Field("header_value", true, Text)],
            &[Field("base_url", true, Url), Field("header_name", false, Text), Field("allow_private", false, Flag)],
        ),
        "mcp" => (&[Field("bearer_token", false, Text)], &[Field("url", true, Url), Field("allow_private", false, Flag)]),
        // an OAuth app: its endpoints have defaults per provider, which a field given replaces (a GitHub Enterprise
        // server, a stand-in in tests)
        "oauth_google" | "oauth_github" => (
            &[Field("client_secret", true, Text)],
            &[
                Field("client_id", true, Text),
                Field("scopes", false, Scopes),
                Field("auth_url", false, Url),
                Field("token_url", false, Url),
                Field("api_base_url", false, Url),
                Field("userinfo_url", false, Url),
                Field("revoke_url", false, Url),
                Field("allow_private", false, Flag),
            ],
        ),
        "oauth_microsoft" => (
            &[Field("client_secret", true, Text)],
            &[
                Field("client_id", true, Text),
                Field("tenant", false, Text),
                Field("scopes", false, Scopes),
                Field("auth_url", false, Url),
                Field("token_url", false, Url),
                Field("api_base_url", false, Url),
                Field("userinfo_url", false, Url),
                Field("allow_private", false, Flag),
            ],
        ),
        "oauth_slack" => (
            &[Field("client_secret", true, Text)],
            &[
                Field("client_id", true, Text),
                Field("user_scopes", false, Scopes),
                Field("auth_url", false, Url),
                Field("token_url", false, Url),
                Field("api_base_url", false, Url),
                Field("allow_private", false, Flag),
            ],
        ),
        "oauth2" => (
            &[Field("client_secret", true, Text)],
            &[
                Field("client_id", true, Text),
                Field("auth_url", true, Url),
                Field("token_url", true, Url),
                Field("api_base_url", true, Url),
                Field("userinfo_url", false, Url),
                Field("revoke_url", false, Url),
                Field("scopes", false, Scopes),
                Field("pkce", false, Flag),
                Field("allow_private", false, Flag),
            ],
        ),
        _ => return None,
    })
}

/// Default base URLs, where a kind has one.
fn default_base(kind: &str) -> Option<&'static str> {
    match kind {
        "anthropic" => Some("https://api.anthropic.com"),
        "openai" => Some("https://api.openai.com"),
        "slack" | "oauth_slack" => Some("https://slack.com/api"),
        _ => None,
    }
}

fn check(kind: &str, given: &Value, list: &[Field], what: &str, partial: bool) -> Res<Map<String, Value>> {
    let obj = match given {
        Value::Null => Map::new(),
        Value::Object(m) => m.clone(),
        _ => return Err(Fail::bad(format!("{what}: an object of fields"))),
    };
    for k in obj.keys() {
        if !list.iter().any(|f| f.0 == k) {
            let names: Vec<&str> = list.iter().map(|f| f.0).collect();
            return Err(Fail::bad(format!("{what}.{k} isn't a field of a {kind} connection (its {what}: {})", names.join(", "))));
        }
    }
    let mut out = Map::new();
    for Field(name, required, is) in list {
        let v = obj.get(*name).cloned().unwrap_or(Value::Null);
        if v.is_null() {
            if *required && !partial {
                return Err(Fail::bad(format!("{what}.{name} is missing: a {kind} connection needs it")));
            }
            continue;
        }
        let v = match is {
            Is::Text => {
                let s = v.as_str().ok_or_else(|| Fail::bad(format!("{what}.{name}: text")))?;
                if s.is_empty() || s.len() > 8192 || s.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
                    return Err(Fail::bad(format!("{what}.{name}: one line of text, at most 8192 bytes")));
                }
                Value::String(s.to_string())
            }
            Is::Url => {
                let s = v.as_str().ok_or_else(|| Fail::bad(format!("{what}.{name}: a URL")))?;
                net::base_url(s).map_err(|e| Fail::bad(format!("{what}.{name}: {e}")))?;
                Value::String(s.trim().trim_end_matches('/').to_string())
            }
            Is::Port => match v.as_u64() {
                Some(p) if (1..=65535).contains(&p) => json!(p),
                _ => return Err(Fail::bad(format!("{what}.{name}: a port, 1 to 65535"))),
            },
            Is::Flag => Value::Bool(v.as_bool().ok_or_else(|| Fail::bad(format!("{what}.{name}: true or false")))?),
            Is::Scopes => {
                let bad = || Fail::bad(format!("{what}.{name}: a list of scopes, each without spaces or commas"));
                let list = v.as_array().ok_or_else(bad)?;
                if list.len() > 100 {
                    return Err(bad());
                }
                let mut out = vec![];
                for x in list {
                    let s = x.as_str().ok_or_else(bad)?;
                    if s.is_empty() || s.len() > 300 || s.chars().any(|c| c.is_whitespace() || c == ',' || c.is_control()) {
                        return Err(bad());
                    }
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
                json!(out)
            }
        };
        out.insert(name.to_string(), v);
    }
    if kind == "smtp"
        && let Some(t) = out.get("tls").and_then(Value::as_str)
        && !matches!(t, "starttls" | "tls" | "none")
    {
        return Err(Fail::bad("meta.tls: starttls (the default), tls or none"));
    }
    if kind == "smtp"
        && let Some(f) = out.get("from").and_then(Value::as_str)
        && f.parse::<lettre::message::Mailbox>().is_err()
    {
        return Err(Fail::bad(format!("meta.from {f:?} isn't an address")));
    }
    if kind == "http"
        && let Some(h) = out.get("header_name").and_then(Value::as_str)
        && !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(Fail::bad(format!("meta.header_name {h:?} isn't a header's name")));
    }
    Ok(out)
}

/// What a read shows of a secret: `••••` and its last 4 characters (none of a short one).
pub fn hint(secret: &str) -> String {
    let n = secret.chars().count();
    if n < 12 { "••••".into() } else { format!("••••{}", secret.chars().skip(n - 4).collect::<String>()) }
}

/// A connection, opened.
#[derive(Debug, Clone)]
pub struct Conn {
    pub name: String,
    pub kind: String,
    pub meta: Value,
    pub secret: Value,
}

impl Conn {
    /// A meta field as text.
    pub fn meta_str(&self, k: &str) -> Option<&str> {
        self.meta[k].as_str()
    }
    /// A secret field as text.
    pub fn secret_str(&self, k: &str) -> Option<&str> {
        self.secret[k].as_str()
    }
    /// Its base URL: the one it holds, or its kind's default.
    pub fn base(&self) -> Option<String> {
        self.meta_str("base_url").or(default_base(&self.kind)).map(|s| s.trim_end_matches('/').to_string())
    }
}

/// The connections store. Cheap to clone.
#[derive(Clone)]
pub struct Connections {
    db: Db,
    sealer: Sealer,
    allow_private: bool,
    pub(crate) managed: bool,
}

impl Connections {
    pub fn new(db: Db, secret: &str, allow_private: bool) -> Connections {
        Connections { db, sealer: Sealer::from_secret(&format!("{secret}:gateway-connections")), allow_private, managed: false }
    }

    /// Whether requests made with `c` may reach private addresses.
    pub fn allow_private(&self, c: &Conn) -> bool {
        self.allow_private || (!self.managed && c.meta["allow_private"] == true)
    }

    // Check stored rows too. Old projects may have opted into a private address before migration.
    fn check_destination(&self, kind: &str, meta: &Map<String, Value>) -> Res<()> {
        if !self.managed {
            return Ok(());
        }
        if meta.get("allow_private") == Some(&Value::Bool(true)) {
            return Err(Fail::bad("hosted connections cannot enable private network access"));
        }
        if kind == "smtp" && meta.get("tls").and_then(Value::as_str) == Some("none") {
            return Err(Fail::bad("hosted SMTP requires TLS or STARTTLS"));
        }
        if !self.allow_private {
            for (name, value) in meta {
                if (name == "url" || name.ends_with("_url")) && let Some(raw) = value.as_str() {
                    let url = net::base_url(raw).map_err(Fail::bad)?;
                    if url.scheme() != "https" {
                        return Err(Fail::bad("hosted connections require HTTPS"));
                    }
                    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
                    if host.eq_ignore_ascii_case("localhost") || host.parse().is_ok_and(net::private) {
                        return Err(Fail::bad("hosted connections require a public destination"));
                    }
                }
            }
        }
        Ok(())
    }

    fn open(&self, name: &str, kind: &str, sealed: &str, meta: &str) -> Res<Conn> {
        let secret = self
            .sealer
            .open(sealed)
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .ok_or_else(|| Fail::internal(format!("connection {name}: its secret can't be opened (was the instance secret changed?)")))?;
        let meta: Map<String, Value> = serde_json::from_str(meta).map_err(|_| Fail::internal("invalid connection metadata"))?;
        self.check_destination(kind, &meta)?;
        Ok(Conn { name: name.into(), kind: kind.into(), meta: Value::Object(meta), secret })
    }

    /// Connection `name`, opened.
    pub async fn get(&self, name: &str) -> Res<Option<Conn>> {
        let c = self.db.conn().await?;
        let rows = c.query("select name, kind, sealed, meta from gateway.connections where name = $1", &[&name]).await?;
        rows.first().map(|r| self.open(&r.get::<_, String>(0), &r.get::<_, String>(1), &r.get::<_, String>(2), &r.get::<_, String>(3))).transpose()
    }

    /// The connection an action uses: the one it names, or else the only one of `kind`. Why not, when there is none.
    pub async fn pick(&self, name: Option<&str>, kind: &str) -> Res<Result<Conn, String>> {
        if let Some(n) = name {
            return Ok(match self.get(n).await? {
                Some(c) if c.kind == kind => Ok(c),
                Some(c) => Err(format!("connection {n} is a {} connection, not {kind}", c.kind)),
                None => Err(format!("there is no connection {n}")),
            });
        }
        let c = self.db.conn().await?;
        let rows = c.query("select name from gateway.connections where kind = $1 order by name limit 2", &[&kind]).await?;
        Ok(match rows.len() {
            1 => self.get(&rows[0].get::<_, String>(0)).await?.ok_or_else(|| "the connection was deleted".to_string()),
            0 => Err(format!("there is no {kind} connection: add one")),
            _ => Err(format!("there are several {kind} connections: name one in the payload's connection")),
        })
    }

    /// Notes that `name` was used: at most once a minute.
    pub async fn touch(&self, name: &str) {
        let now = crate::now_ms();
        if let Ok(c) = self.db.conn().await {
            let _ = c
                .execute(
                    "update gateway.connections set last_used_at = $2 where name = $1 and (last_used_at is null or last_used_at < $3)",
                    &[&name, &now, &(now - 60_000)],
                )
                .await;
        }
    }

    /// A connection as reads show it: no secret, only hints.
    fn shown(&self, r: &tokio_postgres::Row) -> Value {
        let (name, kind, sealed, meta): (String, String, String, String) = (r.get(1), r.get(2), r.get(3), r.get(4));
        let hints: Map<String, Value> = match self.open(&name, &kind, &sealed, &meta) {
            Ok(c) => c.secret.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), json!(hint(v.as_str().unwrap_or(""))))).collect(),
            Err(_) => Map::new(),
        };
        json!({
            "id": r.get::<_, String>(0), "name": name, "kind": kind,
            "meta": serde_json::from_str::<Value>(&meta).unwrap_or_else(|_| json!({})),
            "secret_hint": hints,
            "created_at": r.get::<_, i64>(5), "updated_at": r.get::<_, i64>(6), "last_used_at": r.get::<_, Option<i64>>(7),
        })
    }

    const COLUMNS: &str = "id, name, kind, sealed, meta, created_at, updated_at, last_used_at";

    /// Every connection, as reads show them.
    pub async fn list(&self) -> Res<Vec<Value>> {
        let c = self.db.conn().await?;
        let rows = c.query(&format!("select {} from gateway.connections order by name", Self::COLUMNS), &[]).await?;
        Ok(rows.iter().map(|r| self.shown(r)).collect())
    }

    /// One connection, as reads show it.
    pub async fn show(&self, name: &str) -> Res<Value> {
        let c = self.db.conn().await?;
        let rows = c.query(&format!("select {} from gateway.connections where name = $1", Self::COLUMNS), &[&name]).await?;
        rows.first().map(|r| self.shown(r)).ok_or_else(|| Fail::not_found(format!("there is no connection {name}")))
    }

    /// `POST /connections {name, kind, meta, secret}`.
    pub async fn create(&self, body: &Value) -> Res<Value> {
        let name = body["name"].as_str().unwrap_or_default();
        if !fb_agents::actions::valid_name(name) {
            return Err(Fail::bad("name: a lowercase letter, then 1 to 40 lowercase letters, digits or _"));
        }
        let kind = body["kind"].as_str().unwrap_or_default();
        let (secret_fields, meta_fields) =
            fields(kind).ok_or_else(|| Fail::bad(format!("kind: one of {}", KINDS.join(", "))))?;
        for k in body.as_object().into_iter().flatten().map(|(k, _)| k) {
            if !matches!(k.as_str(), "name" | "kind" | "meta" | "secret") {
                return Err(Fail::bad(format!("{k} isn't a field of a connection (name, kind, meta, secret)")));
            }
        }
        let meta = check(kind, &body["meta"], meta_fields, "meta", false)?;
        self.check_destination(kind, &meta)?;
        let secret = check(kind, &body["secret"], secret_fields, "secret", false)?;
        let sealed = self.sealer.seal(Value::Object(secret).to_string().as_bytes());
        let now = crate::now_ms();
        let c = self.db.conn().await?;
        let n = c
            .execute(
                "insert into gateway.connections (id, name, kind, sealed, meta, created_at, updated_at) values ($1, $2, $3, $4, $5, $6, $6) \
                 on conflict (name) do nothing",
                &[&fb_core::id("conn_"), &name, &kind, &sealed, &Value::Object(meta).to_string(), &now],
            )
            .await?;
        if n == 0 {
            return Err(Fail::conflict("exists", format!("there is already a connection {name}")));
        }
        self.show(name).await
    }

    /// `PATCH /connections/:name {meta?, secret?}`: meta fields given replace theirs (null removes one); a secret given
    /// replaces the whole secret.
    pub async fn update(&self, name: &str, body: &Value) -> Res<Value> {
        let cur = self.get(name).await?.ok_or_else(|| Fail::not_found(format!("there is no connection {name}")))?;
        let (secret_fields, meta_fields) = fields(&cur.kind).ok_or_else(|| Fail::internal("a connection of an unknown kind"))?;
        for k in body.as_object().into_iter().flatten().map(|(k, _)| k) {
            if !matches!(k.as_str(), "meta" | "secret") {
                return Err(Fail::bad(format!("{k} can't be changed: only meta and secret (to rename, add a new one)")));
            }
        }
        let mut meta = cur.meta.as_object().cloned().unwrap_or_default();
        if let Some(m) = body["meta"].as_object() {
            for (k, v) in m {
                if v.is_null() {
                    meta.remove(k);
                } else {
                    meta.insert(k.clone(), v.clone());
                }
            }
        } else if !body["meta"].is_null() {
            return Err(Fail::bad("meta: an object of fields"));
        }
        let meta = check(&cur.kind, &Value::Object(meta), meta_fields, "meta", false)?;
        self.check_destination(&cur.kind, &meta)?;
        if self.managed
            && ["url", "host", "port", "base_url", "api_base_url", "token_url", "auth_url", "userinfo_url", "revoke_url"]
                .iter().any(|k| meta.get(*k) != cur.meta.get(*k))
        {
            return Err(Fail::bad("create a new connection when changing a hosted destination"));
        }
        let sealed = match &body["secret"] {
            Value::Null => None,
            s => Some(self.sealer.seal(Value::Object(check(&cur.kind, s, secret_fields, "secret", false)?).to_string().as_bytes())),
        };
        let c = self.db.conn().await?;
        c.execute(
            "update gateway.connections set meta = $2, sealed = coalesce($3, sealed), updated_at = $4 where name = $1",
            &[&name, &Value::Object(meta).to_string(), &sealed, &crate::now_ms()],
        )
        .await?;
        self.show(name).await
    }

    /// Deletes connection `name`.
    pub async fn delete(&self, name: &str) -> Res<()> {
        let c = self.db.conn().await?;
        let n = c.execute("delete from gateway.connections where name = $1", &[&name]).await?;
        if n == 0 {
            return Err(Fail::not_found(format!("there is no connection {name}")));
        }
        c.execute("delete from gateway.bindings where connection = $1", &[&name]).await?;
        Ok(())
    }

    /// The functions bound to `name`.
    pub async fn bound_functions(&self, name: &str) -> Res<Vec<String>> {
        let c = self.db.conn().await?;
        let rows = c.query("select function_name from gateway.bindings where connection = $1 order by 1", &[&name]).await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// Binds `function` to exactly these connections (each must exist).
    pub async fn bind(&self, function: &str, names: &[String]) -> Res<()> {
        let c = self.db.conn().await?;
        for n in names {
            if c.query("select 1 from gateway.connections where name = $1", &[n]).await?.is_empty() {
                return Err(Fail::bad(format!("connections: there is no connection {n}")));
            }
        }
        c.execute("delete from gateway.bindings where function_name = $1", &[&function]).await?;
        for n in names {
            c.execute(
                "insert into gateway.bindings (function_name, connection) values ($1, $2) on conflict do nothing",
                &[&function, n],
            )
            .await?;
        }
        Ok(())
    }

    /// The connections `function` is bound to.
    pub async fn bindings(&self, function: &str) -> Res<Vec<String>> {
        let c = self.db.conn().await?;
        let rows = c.query("select connection from gateway.bindings where function_name = $1 order by 1", &[&function]).await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    /// What a run of `function` gets in its environment: `FORKBASE_CONNECTION_<NAME>` = its secret and meta fields as
    /// JSON, for each connection it is bound to.
    pub async fn env_for(&self, function: &str) -> Res<Vec<(String, String)>> {
        let mut out = vec![];
        for name in self.bindings(function).await? {
            let Some(conn) = self.get(&name).await? else { continue };
            let mut v = conn.meta.as_object().cloned().unwrap_or_default();
            if let Some(b) = conn.base() {
                v.entry("base_url").or_insert(json!(b));
            }
            for (k, s) in conn.secret.as_object().into_iter().flatten() {
                v.insert(k.clone(), s.clone());
            }
            v.insert("kind".into(), json!(conn.kind));
            out.push((format!("FORKBASE_CONNECTION_{}", name.to_ascii_uppercase()), Value::Object(v).to_string()));
            self.touch(&name).await;
        }
        Ok(out)
    }

    /// `POST /connections/:name/test`: one cheap call with it, `{ok, detail}`. The detail never holds a secret or what
    /// the far end sent back beyond a status.
    pub async fn test(&self, name: &str) -> Res<Value> {
        let conn = self.get(name).await?.ok_or_else(|| Fail::not_found(format!("there is no connection {name}")))?;
        let r = tokio::time::timeout(Duration::from_secs(10), self.try_test(&conn)).await.unwrap_or_else(|_| Err("no answer in 10 s".into()));
        Ok(match r {
            Ok(detail) => {
                self.touch(name).await;
                json!({ "ok": true, "detail": detail })
            }
            Err(detail) => json!({ "ok": false, "detail": detail }),
        })
    }

    async fn try_test(&self, conn: &Conn) -> Result<String, String> {
        let timeout = Duration::from_secs(10);
        let status = |s: reqwest::StatusCode| -> Result<String, String> {
            if s.is_success() { Ok(format!("HTTP {}", s.as_u16())) } else { Err(format!("HTTP {}", s.as_u16())) }
        };
        let get_url = |u: &str| url::Url::parse(u).map_err(|e| e.to_string());
        match conn.kind.as_str() {
            "anthropic" => {
                let u = get_url(&format!("{}/v1/models", conn.base().unwrap_or_default()))?;
                let client = net::client_for(&u, self.allow_private(conn), timeout).await?;
                let res = client
                    .get(u)
                    .header("x-api-key", conn.secret_str("api_key").unwrap_or_default())
                    .header("anthropic-version", "2023-06-01")
                    .send()
                    .await
                    .map_err(|e| net_words(&e))?;
                status(res.status())
            }
            "openai" | "openai_compatible" => {
                let base = conn.base().unwrap_or_default();
                let u = get_url(&if base.ends_with("/v1") { format!("{base}/models") } else { format!("{base}/v1/models") })?;
                let client = net::client_for(&u, self.allow_private(conn), timeout).await?;
                let mut req = client.get(u);
                if let Some(k) = conn.secret_str("api_key") {
                    req = req.bearer_auth(k);
                }
                if let Some(o) = conn.meta_str("organization") {
                    req = req.header("OpenAI-Organization", o);
                }
                status(req.send().await.map_err(|e| net_words(&e))?.status())
            }
            "slack" => {
                let u = get_url(&format!("{}/auth.test", conn.base().unwrap_or_default()))?;
                let client = net::client_for(&u, self.allow_private(conn), timeout).await?;
                let res = client
                    .post(u)
                    .bearer_auth(conn.secret_str("bot_token").unwrap_or_default())
                    .send()
                    .await
                    .map_err(|e| net_words(&e))?;
                status(res.status())?;
                let v: Value = res.json().await.map_err(|_| "Slack's answer isn't JSON".to_string())?;
                if v["ok"] == true {
                    Ok(format!("signed in to Slack as {}", v["user"].as_str().unwrap_or("the bot")))
                } else {
                    Err(format!("Slack says {}", v["error"].as_str().unwrap_or("not ok")))
                }
            }
            "smtp" => {
                let t = crate::send::smtp_transport(conn, self.managed).await?;
                match t.test_connection().await {
                    Ok(true) => Ok("the SMTP server answered".into()),
                    Ok(false) => Err("the SMTP server didn't answer NOOP".into()),
                    Err(e) => Err(format!("SMTP: {}", crate::send::smtp_words(&e))),
                }
            }
            "http" => {
                let u = get_url(&conn.base().unwrap_or_default())?;
                let client = net::client_for(&u, self.allow_private(conn), timeout).await?;
                let header = conn.meta_str("header_name").unwrap_or("Authorization");
                let res = client
                    .head(u)
                    .header(header, conn.secret_str("header_value").unwrap_or_default())
                    .send()
                    .await
                    .map_err(|e| net_words(&e))?;
                let s = res.status();
                if s.is_server_error() || s == reqwest::StatusCode::UNAUTHORIZED || s == reqwest::StatusCode::FORBIDDEN {
                    Err(format!("HTTP {}", s.as_u16()))
                } else {
                    Ok(format!("reached it: HTTP {}", s.as_u16()))
                }
            }
            "mcp" => {
                let u = get_url(conn.meta_str("url").unwrap_or_default())?;
                let client = net::client_for(&u, self.allow_private(conn), timeout).await?;
                let mut req = client
                    .post(u)
                    .header("accept", "application/json, text/event-stream")
                    .json(&json!({
                        "jsonrpc": "2.0", "id": 1, "method": "initialize",
                        "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": { "name": "forkbase", "version": fb_core::VERSION } },
                    }));
                if let Some(t) = conn.secret_str("bearer_token") {
                    req = req.bearer_auth(t);
                }
                status(req.send().await.map_err(|e| net_words(&e))?.status())
            }
            k if OAUTH_KINDS.contains(&k) => {
                // the token endpoint answers a request with no grant with a 4xx: it is there
                let ep = crate::accounts::Endpoints::of(conn)?;
                let u = get_url(&ep.token)?;
                let client = net::client_for(&u, self.allow_private(conn), timeout).await?;
                let res = client.post(u).header("accept", "application/json").form(&[("grant_type", "authorization_code")]).send().await.map_err(|e| net_words(&e))?;
                let s = res.status();
                if s.is_server_error() {
                    Err(format!("the token endpoint answered HTTP {}", s.as_u16()))
                } else {
                    Ok(format!("the token endpoint answers (HTTP {}); people link accounts with it at /gateway/v1/accounts/link", s.as_u16()))
                }
            }
            k => Err(format!("{k} connections can't be tested")),
        }
    }
}

/// A request error, without the URL (whose query or path could hold something private).
pub fn net_words(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "it took too long".into()
    } else if e.is_connect() {
        "couldn't connect".into()
    } else {
        // the error's own words name the URL; its cause doesn't
        let what = if e.is_body() || e.is_decode() { "the answer broke off" } else if e.is_redirect() { "it redirected" } else { "the request failed" };
        match std::error::Error::source(e) {
            Some(cause) => format!("{what}: {cause}"),
            None => what.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_have_fixed_fields() {
        let (s, m) = fields("http").unwrap();
        assert!(check("http", &json!({"header_value": "Bearer x"}), s, "secret", false).is_ok());
        assert!(check("http", &json!({"token": "x"}), s, "secret", false).is_err());
        assert!(check("http", &json!({}), s, "secret", false).is_err());
        assert!(check("http", &json!({"base_url": "https://api.x.com/"}), m, "meta", false).unwrap()["base_url"] == "https://api.x.com");
        assert!(check("http", &json!({"base_url": "https://u:p@x.com"}), m, "meta", false).is_err());
        let (_, m) = fields("smtp").unwrap();
        assert!(check("smtp", &json!({"host": "h", "port": 0, "from": "a@b.com"}), m, "meta", false).is_err());
        assert!(check("smtp", &json!({"host": "h", "port": 25, "from": "a@b.com", "tls": "x"}), m, "meta", false).is_err());
        assert!(check("smtp", &json!({"host": "h", "port": 25, "from": "Ops <a@b.com>"}), m, "meta", false).is_ok());
        assert!(fields("nope").is_none());
        for k in KINDS {
            assert!(fields(k).is_some(), "{k}");
        }
    }

    #[test]
    fn hints_keep_four() {
        assert_eq!(hint("sk-ant-0123456789abcd"), "••••abcd");
        assert_eq!(hint("short"), "••••");
    }
}
