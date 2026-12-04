//! The `/gateway/v1` routes. Every one takes the service key.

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
