//! The `/gateway/v1` routes. Every one takes the service key, but `/accounts`: a person's token works there too, for
//! their own accounts, and the callback takes none (the browser comes back from the provider with a sealed state).
//! `/accounts/request` takes a run's token (or its agent's, or the service key) for a run that acts for a person.

use crate::Gateway;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use fb_agents::{Fail, Res};
use serde_json::{Value, json};
use std::collections::HashMap;

pub fn router(g: Gateway) -> Router {
    let p = crate::PREFIX;
    Router::new()
        .route(&format!("{p}/connections"), get(list).post(create))
        .route(&format!("{p}/connections/{{name}}"), get(show).patch(update).delete(delete))
        .route(&format!("{p}/connections/{{name}}/test"), post(test))
        .route(&format!("{p}/actions"), get(actions))
        .route(&format!("{p}/actions/{{id}}/{{what}}"), post(decide))
        .route(&format!("{p}/prices"), get(prices))
        .route(&format!("{p}/prices/{{model}}"), axum::routing::put(put_price).delete(delete_price))
        .route(&format!("{p}/slack"), get(slack_status))
        .route(&format!("{p}/slack/manifest"), get(slack_manifest))
        .route(&format!("{p}/slack/link"), post(slack_link))
        .route(&format!("{p}/slack/test"), post(slack_test))
        .route(&format!("{p}/slack/users/{{id}}"), axum::routing::delete(slack_unlink))
        .route(&format!("{p}/mcp-servers"), get(mcp_servers))
        .route(&format!("{p}/mcp-servers/{{name}}/sync"), post(mcp_sync))
        .route(&format!("{p}/tools"), get(tools_list))
        .route(&format!("{p}/tools/{{id}}"), get(tool_show).patch(tool_patch))
        .route(&format!("{p}/agents/{{name}}/tools"), get(agent_tools).put(agent_tools_put))
        .route(&format!("{p}/accounts"), get(accounts_list))
        .route(&format!("{p}/accounts/link"), post(accounts_link))
        .route(&format!("{p}/accounts/request"), post(accounts_request))
        .route(&format!("{p}/accounts/callback"), get(accounts_callback).post(accounts_confirm))
        .route(&format!("{p}/accounts/{{id}}"), get(accounts_show).delete(accounts_unlink))
        .route(&format!("{p}/accounts/{{id}}/test"), post(accounts_test))
        .with_state(g)
}

type Out = Result<Response, Fail>;

fn body(b: &axum::body::Bytes) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(b).map_err(|e| Fail::bad(format!("the body isn't JSON: {e}")))
}

impl Gateway {
    /// Who uses connection `name`: bound functions (`functions.<name>`), policies whose `http.request` actions name it
    /// (`policies.<name>`), and actions not sent yet that name it (`actions.<id>`).
    async fn used_by(&self, name: &str) -> Res<Vec<String>> {
        let mut out: Vec<String> = self.connections().bound_functions(name).await?.into_iter().map(|f| format!("functions.{f}")).collect();
        if let Ok(rd) = std::fs::read_dir(self.policies_dir()) {
            let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).collect();
            files.sort();
            for p in files {
                let Ok(text) = std::fs::read_to_string(&p) else { continue };
                let Ok(rules) = fb_agents::actions::Rules::parse(&text) else { continue };
                let names = rules.actions.as_ref().and_then(|a| a.get("http.request")).cloned().unwrap_or_default();
                if names.iter().any(|t| t.split_once(':').is_some_and(|(c, _)| c == name)) {
                    out.push(format!("policies.{}", p.file_stem().and_then(|s| s.to_str()).unwrap_or_default()));
                }
            }
        }
        let c = self.db().conn().await?;
        for r in c.query("select effect_id, payload from gateway.actions where status in ('pending', 'running', 'failed')", &[]).await? {
            let payload: Value = serde_json::from_str(&r.get::<_, String>(1)).unwrap_or(Value::Null);
            if payload["connection"] == name {
                out.push(format!("actions.{}", r.get::<_, String>(0)));
            }
        }
        Ok(out)
    }
}

async fn list(State(g): State<Gateway>, h: HeaderMap) -> Out {
    g.service(&h).await?;
    let mut list = g.connections().list().await?;
    for c in &mut list {
        let name = c["name"].as_str().unwrap_or_default().to_string();
        c["used_by"] = json!(g.used_by(&name).await?);
    }
    Ok(Json(json!({ "connections": list, "kinds": crate::KINDS })).into_response())
}

async fn create(State(g): State<Gateway>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    g.service(&h).await?;
    let v = g.connections().create(&body(&b)?).await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn show(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>) -> Out {
    g.service(&h).await?;
    let mut v = g.connections().show(&name).await?;
    v["used_by"] = json!(g.used_by(&name).await?);
    Ok(Json(v).into_response())
}

async fn update(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Out {
    g.service(&h).await?;
    Ok(Json(g.connections().update(&name, &body(&b)?).await?).into_response())
}

async fn delete(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>, Query(q): Query<HashMap<String, String>>) -> Out {
    g.service(&h).await?;
    g.connections().show(&name).await?;
    let force = q.get("force").is_some_and(|f| f == "true" || f == "1");
    let users = g.used_by(&name).await?;
    if !users.is_empty() && !force {
        return Err(Fail::conflict("in_use", format!("connection {name} is used by {}: delete with ?force=true to delete it anyway", users.join(", ")))
            .with(json!({ "used_by": users })));
    }
    g.connections().delete(&name).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.connections().test(&name).await?).into_response())
}

async fn actions(State(g): State<Gateway>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    g.service(&h).await?;
    let limit = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(100);
    Ok(Json(g.list_actions(q.get("status").map(String::as_str), q.get("run").map(String::as_str), limit).await?).into_response())
}

async fn decide(State(g): State<Gateway>, h: HeaderMap, Path((id, what)): Path<(String, String)>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.decide_action(&id, &what).await?).into_response())
}

async fn prices(State(g): State<Gateway>, h: HeaderMap) -> Out {
    g.service(&h).await?;
    Ok(Json(g.list_prices().await?).into_response())
}

async fn put_price(State(g): State<Gateway>, h: HeaderMap, Path(model): Path<String>, b: axum::body::Bytes) -> Out {
    g.service(&h).await?;
    Ok(Json(g.put_price(&model, &body(&b)?).await?).into_response())
}

async fn delete_price(State(g): State<Gateway>, h: HeaderMap, Path(model): Path<String>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.delete_price(&model).await?).into_response())
}

async fn slack_status(State(g): State<Gateway>, h: HeaderMap) -> Out {
    g.service(&h).await?;
    Ok(Json(g.slack_status().await?).into_response())
}

async fn slack_manifest(State(g): State<Gateway>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    g.service(&h).await?;
    let name = q.get("name").map(|n| n.trim()).filter(|n| !n.is_empty() && n.len() <= 35).unwrap_or("Forkbase");
    Ok(Json(crate::slack::manifest(name)).into_response())
}

/// The member the team gate let through (`x-forkbase-member`), by email.
fn member_email(h: &HeaderMap) -> Option<String> {
    h.get(fb_core::MEMBER_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|m| m["email"].as_str().map(String::from))
}

async fn slack_link(State(g): State<Gateway>, h: HeaderMap) -> Out {
    g.service(&h).await?;
    Ok(Json(g.slack_link_code(member_email(&h).as_deref()).await?).into_response())
}

async fn slack_test(State(g): State<Gateway>, h: HeaderMap) -> Out {
    g.service(&h).await?;
    Ok(Json(g.slack_test().await?).into_response())
}

async fn slack_unlink(State(g): State<Gateway>, h: HeaderMap, Path(id): Path<String>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.slack_unlink(&id).await?).into_response())
}

async fn mcp_servers(State(g): State<Gateway>, h: HeaderMap) -> Out {
    g.service(&h).await?;
    Ok(Json(g.tools().servers().await?).into_response())
}

async fn mcp_sync(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.tools().sync(&name).await?).into_response())
}

async fn tools_list(State(g): State<Gateway>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.tools().list(q.get("server").map(String::as_str)).await?).into_response())
}

async fn tool_show(State(g): State<Gateway>, h: HeaderMap, Path(id): Path<String>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.tools().show(&id).await?).into_response())
}

async fn tool_patch(State(g): State<Gateway>, h: HeaderMap, Path(id): Path<String>, b: axum::body::Bytes) -> Out {
    g.service(&h).await?;
    let by = member_email(&h).unwrap_or_else(|| "service".into());
    Ok(Json(g.tools().patch(&id, &body(&b)?, &by).await?).into_response())
}

async fn agent_tools(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>) -> Out {
    g.service(&h).await?;
    Ok(Json(g.tools().assigned(&name).await?).into_response())
}

async fn agent_tools_put(State(g): State<Gateway>, h: HeaderMap, Path(name): Path<String>, b: axum::body::Bytes) -> Out {
    g.service(&h).await?;
    Ok(Json(g.tools().assign(&name, &body(&b)?).await?).into_response())
}

/// Who manages accounts: a person (their own) or the service key (anyone's).
enum Who {
    Person(String),
    Service,
}

impl Who {
    /// The person whose accounts a call may reach (None: anyone's).
    fn only(&self) -> Option<&str> {
        match self {
            Who::Person(u) => Some(u),
            Who::Service => None,
        }
    }
}

async fn who(g: &Gateway, h: &HeaderMap) -> Res<Who> {
    let caller = g.auth().caller(h).await.map_err(|e| Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", e.message))?;
    if caller.role == fb_auth::Role::Service {
        return Ok(Who::Service);
    }
    match caller.user_id() {
        Some(u) => Ok(Who::Person(u.to_string())),
        None => Err(Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "accounts take a person's token, or the service key")),
    }
}

/// This server's address for the provider to send the browser back to: `<external_url>/gateway/v1/accounts/callback`.
fn callback_url(g: &Gateway) -> String {
    let base = g.auth().issuer().trim_end_matches('/').trim_end_matches(fb_auth::PREFIX).trim_end_matches('/').to_string();
    format!("{base}{}/accounts/callback", crate::PREFIX)
}

async fn accounts_list(State(g): State<Gateway>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Out {
    let w = who(&g, &h).await?;
    let user = match &w {
        Who::Person(u) => {
            if q.get("user_id").is_some_and(|x| x != u) {
                return Err(Fail::forbidden("a person sees only their own accounts"));
            }
            Some(u.as_str())
        }
        Who::Service => q.get("user_id").map(String::as_str),
    };
    let list = g.accounts().list(user, q.get("provider").map(String::as_str)).await?;
    Ok(Json(json!({ "accounts": list })).into_response())
}

async fn accounts_link(State(g): State<Gateway>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let w = who(&g, &h).await?;
    let v = body(&b)?;
    for k in v.as_object().into_iter().flatten().map(|(k, _)| k) {
        if !matches!(k.as_str(), "provider" | "scopes" | "redirect_to" | "user_id") {
            return Err(Fail::bad(format!("{k} isn't a field of a link (provider, scopes, redirect_to, user_id)")));
        }
    }
    let user = match (&w, v["user_id"].as_str()) {
        (Who::Person(u), Some(x)) if x != u => return Err(Fail::forbidden("a person links accounts only for themselves")),
        (Who::Person(u), _) => u.clone(),
        (Who::Service, Some(x)) => {
            let c = g.db().conn().await?;
            if c.query("select 1 from auth.users where id = $1", &[&x]).await?.is_empty() {
                return Err(Fail::bad(format!("user_id: there is no person {x}")));
            }
            x.to_string()
        }
        (Who::Service, None) => return Err(Fail::bad("user_id: the person the account is for (with the service key)")),
    };
    let provider = v["provider"].as_str().filter(|p| !p.is_empty()).ok_or_else(|| Fail::bad("provider: the OAuth connection's name"))?;
    let to = fb_auth::redirect_for(g.auth(), v["redirect_to"].as_str()).map_err(|e| Fail::bad(e.message))?;
    let to = to.ok_or_else(|| Fail::bad("redirect_to: none given, and auth.site_url isn't set"))?;
    let out = g.accounts().link(&user, provider, v.get("scopes"), &to, &callback_url(&g)).await?;
    Ok(Json(out).into_response())
}

/// A read with a person's account, for a run that acts for them: the run's token, its agent's, or the service key.
async fn accounts_request(State(g): State<Gateway>, h: HeaderMap, b: axum::body::Bytes) -> Out {
    let agents = g.agents().ok_or_else(|| Fail::conflict("agents_off", "agents are off on this server: an account is used in a run"))?;
    let who = agents.who(&h).await?;
    Ok(Json(g.accounts().request(agents, &who, &body(&b)?).await?).into_response())
}

async fn accounts_callback(State(g): State<Gateway>, Query(back): Query<crate::accounts::Back>) -> Out {
    let next = g.accounts().callback(&back, &callback_url(&g)).await?;
    Ok(answer(&g, next).await)
}

/// The confirm page's form: yes keeps the account.
async fn accounts_confirm(State(g): State<Gateway>, axum::Form(form): axum::Form<crate::accounts::Confirm>) -> Out {
    let next = g.accounts().confirm(&form).await?;
    Ok(answer(&g, next).await)
}

async fn answer(g: &Gateway, next: crate::accounts::Next) -> axum::response::Response {
    use axum::http::header;
    match next {
        crate::accounts::Next::Redirect(to, linked) => {
            if let (Some(a), Some(agents)) = (&linked, g.agents()) {
                agents
                    .emit_event("account.linked", None, json!({ "id": a["id"], "user_id": a["user_id"], "provider": a["provider"], "account": a["account"], "scopes": a["scopes"] }))
                    .await;
            }
            (StatusCode::SEE_OTHER, [(header::LOCATION, to), (header::CACHE_CONTROL, "no-store".to_string())]).into_response()
        }
        crate::accounts::Next::Confirm(page) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
                (header::CACHE_CONTROL, "no-store".to_string()),
                (header::X_FRAME_OPTIONS, "DENY".to_string()),
                (header::REFERRER_POLICY, "no-referrer".to_string()),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'".to_string(),
                ),
            ],
            page,
        )
            .into_response(),
    }
}

async fn accounts_show(State(g): State<Gateway>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let w = who(&g, &h).await?;
    Ok(Json(g.accounts().show(&id, w.only()).await?).into_response())
}

async fn accounts_unlink(State(g): State<Gateway>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let w = who(&g, &h).await?;
    let out = g.accounts().unlink(&id, w.only()).await?;
    if let Some(agents) = g.agents() {
        agents
            .emit_event("account.unlinked", None, json!({ "id": out["id"], "user_id": out["user_id"], "provider": out["provider"], "account": out["account"], "revoked": out["revoked"] }))
            .await;
    }
    Ok(Json(out).into_response())
}

async fn accounts_test(State(g): State<Gateway>, h: HeaderMap, Path(id): Path<String>) -> Out {
    let w = who(&g, &h).await?;
    Ok(Json(g.accounts().test(&id, w.only(), g.agents()).await?).into_response())
}
