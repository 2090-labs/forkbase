//! What a new project can start with. A template is one migration: its tables show up in the project's migration
//! history, and a branch made from migrations has them too.

use anyhow::{Context, Result, bail};
use serde_json::json;
use std::time::Duration;

pub struct Template {
    pub key: &'static str,
    pub name: &'static str,
    /// what it makes, for the form
    pub summary: &'static str,
    sql: &'static str,
}

pub const TEMPLATES: [Template; 4] = [
    Template {
        key: "agent",
        name: "Agent backend",
        summary: "A task queue and notes, with sample tasks",
        sql: include_str!("../../assets/saas/templates/agent.sql"),
    },
    Template {
        key: "support",
        name: "Support desk",
        summary: "Customers, tickets and messages, with samples",
        sql: include_str!("../../assets/saas/templates/support.sql"),
    },
    Template {
        key: "rag",
        name: "Knowledge base",
        summary: "Documents and chunks, searchable by meaning",
        sql: include_str!("../../assets/saas/templates/rag.sql"),
    },
    Template {
        key: "saas",
        name: "SaaS app",
        summary: "Teams, members and projects, with access rules",
        sql: include_str!("../../assets/saas/templates/saas.sql"),
    },
];

pub fn find(key: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.key == key)
}

/// Makes the template's tables in the project listening on `port`, through its own migrations API. That API is the
/// same whichever runtime or image the project runs. All of it is made, or none.
pub async fn apply(port: u16, service_key: &str, t: &Template) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()?;
    let res = client
        .post(format!("http://127.0.0.1:{port}/platform/v1/migrations"))
        .header("apikey", service_key)
        .bearer_auth(service_key)
        .json(&json!({ "version": "0001", "name": format!("template_{}", t.key), "sql": t.sql }))
        .send()
        .await
        .context("asking the project")?;
    let status = res.status();
    if !status.is_success() {
        let body: String = res.text().await.unwrap_or_default().chars().take(500).collect();
        bail!("the project answered {status}: {body}");
    }
    Ok(())
}
