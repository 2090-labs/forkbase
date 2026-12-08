//! Forkbase's own schemas, made and changed by numbered migrations kept in the binary (`migrations/*.sql`). Each
//! runs once, in a transaction, and is recorded in `forkbase.migrations` with a hash of its text: a migration that
//! was applied and later edited is refused, never re-run, so a database never silently drifts from the code.
//!
//! The SQL must run on Postgres 16 and on the Chronos engine: plain DDL, no extensions, ids made by Forkbase.

use crate::{Db, DbError, Kind};

pub struct Migration {
    pub version: i32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Every migration, in order. Append only: never edit or reorder one that has shipped.
pub const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, name: "instance", sql: include_str!("../migrations/0001_instance.sql") },
    Migration { version: 2, name: "auth", sql: include_str!("../migrations/0002_auth.sql") },
    Migration { version: 3, name: "rest_realtime", sql: include_str!("../migrations/0003_rest_realtime.sql") },
    Migration { version: 4, name: "storage", sql: include_str!("../migrations/0004_storage.sql") },
    Migration { version: 5, name: "agents", sql: include_str!("../migrations/0005_agents.sql") },
    Migration { version: 6, name: "jobs", sql: include_str!("../migrations/0006_jobs.sql") },
    Migration { version: 7, name: "mcp", sql: include_str!("../migrations/0007_mcp.sql") },
    Migration { version: 8, name: "auth_settings", sql: include_str!("../migrations/0008_auth_settings.sql") },
    Migration { version: 9, name: "team", sql: include_str!("../migrations/0009_team.sql") },
    Migration { version: 10, name: "observe", sql: include_str!("../migrations/0010_observe.sql") },
    Migration { version: 11, name: "team_login", sql: include_str!("../migrations/0011_team_login.sql") },
    Migration { version: 12, name: "mcp_members", sql: include_str!("../migrations/0012_mcp_members.sql") },
    Migration { version: 13, name: "trials", sql: include_str!("../migrations/0013_trials.sql") },
    Migration { version: 14, name: "gateway", sql: include_str!("../migrations/0014_gateway.sql") },
    Migration { version: 15, name: "llm", sql: include_str!("../migrations/0015_llm.sql") },
    Migration { version: 16, name: "declared_agents", sql: include_str!("../migrations/0016_declared_agents.sql") },
    Migration { version: 17, name: "slack", sql: include_str!("../migrations/0017_slack.sql") },
    Migration { version: 18, name: "tools", sql: include_str!("../migrations/0018_tools.sql") },
    Migration { version: 19, name: "evals", sql: include_str!("../migrations/0019_evals.sql") },
    Migration { version: 20, name: "chat", sql: include_str!("../migrations/0020_chat.sql") },
    Migration { version: 21, name: "vectors", sql: include_str!("../migrations/0021_vectors.sql") },
    Migration { version: 22, name: "http_functions", sql: include_str!("../migrations/0022_http_functions.sql") },
    Migration { version: 23, name: "app_migrations", sql: include_str!("../migrations/0023_app_migrations.sql") },
    Migration { version: 24, name: "guardrails", sql: include_str!("../migrations/0024_guardrails.sql") },
    Migration { version: 25, name: "auth_mfa", sql: include_str!("../migrations/0025_auth_mfa.sql") },
    Migration { version: 26, name: "auth_sso_phone", sql: include_str!("../migrations/0026_auth_sso_phone.sql") },
    Migration { version: 27, name: "realtime_private", sql: include_str!("../migrations/0027_realtime_private.sql") },
    Migration { version: 28, name: "storage_more", sql: include_str!("../migrations/0028_storage_more.sql") },
    Migration { version: 29, name: "vault", sql: include_str!("../migrations/0029_vault.sql") },
    Migration { version: 30, name: "snippets", sql: include_str!("../migrations/0030_snippets.sql") },
    Migration { version: 31, name: "rest_ops", sql: include_str!("../migrations/0031_rest_ops.sql") },
    Migration { version: 32, name: "instance_one", sql: include_str!("../migrations/0032_instance_one.sql") },
    Migration { version: 33, name: "vault_rotation", sql: include_str!("../migrations/0033_vault_rotation.sql") },
    Migration { version: 34, name: "version_graph", sql: include_str!("../migrations/0034_version_graph.sql") },
    Migration { version: 35, name: "member_projects", sql: include_str!("../migrations/0035_member_projects.sql") },
    Migration { version: 36, name: "memory", sql: include_str!("../migrations/0036_memory.sql") },
    Migration { version: 37, name: "memory_applied", sql: include_str!("../migrations/0037_memory_applied.sql") },
    Migration { version: 38, name: "checkpoints", sql: include_str!("../migrations/0038_checkpoints.sql") },
    Migration { version: 39, name: "conversations", sql: include_str!("../migrations/0039_conversations.sql") },
    Migration { version: 40, name: "accounts", sql: include_str!("../migrations/0040_accounts.sql") },
];

const LEDGER: &str = "create schema if not exists forkbase;
create table if not exists forkbase.migrations (
    version integer primary key,
    name text not null,
    hash text not null,
    applied_at timestamptz not null default now()
)";

/// Postgres only: one migrating process at a time (another Forkbase on the same database waits here).
const LOCK_KEY: i64 = 0x6368_726f_6e6f_6201; // "chronob" + 1

/// Applies every migration not yet applied; returns the versions it applied now.
pub async fn run(db: &Db) -> Result<Vec<i32>, DbError> {
    let mut conn = db.conn().await?;
    let locked = db.kind() == Kind::Postgres;
    if locked {
        // before the ledger too: two processes creating it at once can collide on Postgres's catalog
        conn.execute("select pg_advisory_lock($1)", &[&LOCK_KEY]).await?;
    }
    let result = match conn.batch_execute(LEDGER).await {
        Ok(()) => apply(&mut conn).await,
        Err(e) => Err(e.into()),
    };
    if locked {
        // (a failure to unlock is no reason to report the migration failed: the lock goes with the connection)
        let _ = conn.execute("select pg_advisory_unlock($1)", &[&LOCK_KEY]).await;
    }
    result
}

async fn apply(conn: &mut crate::Conn) -> Result<Vec<i32>, DbError> {
    let rows = conn.query("select version, hash from forkbase.migrations", &[]).await?;
    let applied: Vec<(i32, String)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    let mut done = vec![];
    for m in MIGRATIONS {
        let hash = fb_core::sha256_hex(m.sql);
        match applied.iter().find(|(v, _)| *v == m.version) {
            Some((_, h)) if *h == hash => continue,
            Some(_) => {
                return Err(DbError::Migration(
                    format!("{:04}_{}", m.version, m.name),
                    "was applied to this database with different SQL: migrations are never edited once shipped".into(),
                ));
            }
            None => {}
        }
        let tx = conn.transaction().await?;
        tx.batch_execute(m.sql).await.map_err(|e| DbError::Migration(format!("{:04}_{}", m.version, m.name), e.to_string()))?;
        tx.execute(
            "insert into forkbase.migrations (version, name, hash) values ($1, $2, $3)",
            &[&m.version, &m.name, &hash],
        )
        .await?;
        tx.commit().await?;
        tracing::info!(version = m.version, name = m.name, "applied migration");
        done.push(m.version);
    }
    if let Some(newest) = applied.iter().map(|(v, _)| *v).max() {
        let known = MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0);
        if newest > known {
            return Err(DbError::Migration(
                format!("{newest:04}"),
                format!("this database was set up by a newer Forkbase (migration {newest}, this one knows up to {known})"),
            ));
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_numbered_in_order_from_one() {
        for (i, m) in MIGRATIONS.iter().enumerate() {
            assert_eq!(m.version, i as i32 + 1, "{}", m.name);
            assert!(!m.sql.trim().is_empty());
        }
    }

    #[test]
    fn migrations_use_nothing_the_engine_lacks() {
        for m in MIGRATIONS {
            let sql = m.sql.to_lowercase();
            for word in ["create extension", "gen_random_uuid", "uuid_generate", "language c", "pg_cron"] {
                assert!(!sql.contains(word), "{}: {word}", m.name);
            }
        }
    }
}
