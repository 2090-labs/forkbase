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

/// A table a template makes, read from its SQL, so the page that offers it can't say anything else.
pub struct Table {
    pub name: &'static str,
    pub columns: Vec<Column>,
    /// sample rows it comes with
    pub rows: usize,
}

pub struct Column {
    pub name: &'static str,
    pub kind: &'static str,
    /// part of the primary key
    pub key: bool,
    /// the table it points at
    pub to: Option<&'static str>,
}

impl Template {
    pub fn tables(&self) -> Vec<Table> {
        let mut out: Vec<Table> = vec![];
        let mut lines = self.sql.lines();
        while let Some(line) = lines.next() {
            if let Some(name) = line.strip_prefix("create table ").and_then(|l| l.strip_suffix(" (")) {
                let mut columns: Vec<Column> = vec![];
                for line in lines.by_ref().map(str::trim).take_while(|l| *l != ");") {
                    let mut words = line.trim_end_matches(',').split(' ');
                    let (Some(name), Some(kind)) = (words.next(), words.next()) else { continue };
                    if name == "primary" {
                        let keys = line.split(['(', ')']).nth(1).unwrap_or("");
                        for c in columns.iter_mut().filter(|c| keys.split(", ").any(|k| k == c.name)) {
                            c.key = true;
                        }
                        continue;
                    }
                    columns.push(Column {
                        name,
                        kind,
                        key: line.contains("primary key"),
                        to: line.split("references ").nth(1).and_then(|r| r.split(' ').next()),
                    });
                }
                out.push(Table { name, columns, rows: 0 });
            } else if let Some(rest) = line.strip_prefix("insert into ") {
                // one row for `insert … select`, one for each line of values
                let mut rows = 1;
                if line.ends_with(" values") {
                    while lines.next().is_some_and(|l| !l.ends_with(';')) {
                        rows += 1;
                    }
                }
                let name = rest.split(' ').next().unwrap_or("");
                if let Some(t) = out.iter_mut().find(|t| t.name == name) {
                    t.rows += rows;
                }
            }
        }
        out
    }

    /// The functions it makes, by name.
    pub fn functions(&self) -> impl Iterator<Item = &'static str> {
        self.sql.lines().filter_map(|l| l.strip_prefix("create function ")?.split('(').next())
    }

    /// Whether signed-in people can read any of it. If not, only the server and agents do.
    pub fn has_policies(&self) -> bool {
        self.sql.contains("\ncreate policy ")
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offer_is_what_the_sql_makes() {
        let seen = |key: &str| {
            let t = find(key).unwrap();
            t.tables().iter().map(|t| (t.name, t.columns.len(), t.rows)).collect::<Vec<_>>()
        };
        assert_eq!(seen("agent"), [("tasks", 8, 3), ("task_notes", 5, 0)]);
        assert_eq!(seen("support"), [("customers", 4, 2), ("tickets", 8, 2), ("ticket_messages", 5, 2)]);
        assert_eq!(seen("rag"), [("documents", 4, 0), ("document_chunks", 5, 0)]);
        assert_eq!(seen("saas"), [("teams", 4, 0), ("team_members", 4, 0), ("projects", 5, 0)]);

        let saas = find("saas").unwrap();
        assert!(saas.has_policies() && !find("agent").unwrap().has_policies());
        let members = &saas.tables()[1].columns;
        assert_eq!(members.iter().filter(|c| c.key).map(|c| c.name).collect::<Vec<_>>(), ["team_id", "user_id"]);
        assert_eq!((members[0].kind, members[0].to), ("uuid", Some("teams")));
        assert_eq!(find("rag").unwrap().functions().collect::<Vec<_>>(), ["match_chunks"]);
        for t in &TEMPLATES {
            assert_eq!(t.tables().len(), t.sql.matches("create table ").count(), "{}", t.key);
        }
    }
}
