//! What a declared agent (a file run by Forkbase's built-in loop) needs from agents: its identity, and a database
//! role holding only the grants its file lists, which the loop runs its SQL under.

use crate::{Agents, Fail, Res, Who, now_ms, plain_name};
use fb_core::DbMode;

/// A role's or a table's name, quoted. A table may be `schema.table`.
fn quoted(name: &str) -> String {
    name.split('.').map(|p| format!("\"{}\"", p.replace('"', "\"\""))).collect::<Vec<_>>().join(".")
}

impl Agents {
    /// The agent named `name`, made (without a token: a declared agent's runs are opened by the server) when there is
    /// none; its merge policy set to `policy` when the file names one.
    pub async fn ensure_agent(&self, name: &str, policy: Option<&str>) -> Res<()> {
        if !plain_name(name) {
            return Err(Fail::bad(format!("agent {name}: letters, digits and _")));
        }
        if policy.is_some_and(|p| !plain_name(p)) {
            return Err(Fail::bad("policy: a merge policy's name"));
        }
        let c = self.db().conn().await?;
        let rows = c.query("select policy, disabled from agents.agents where name = $1", &[&name]).await?;
        match rows.first() {
            Some(r) => {
                if r.get::<_, bool>(1) {
                    return Err(Fail::bad(format!("agent {name} is disabled")));
                }
                if let Some(p) = policy
                    && r.get::<_, Option<String>>(0).as_deref() != Some(p)
                {
                    c.execute("update agents.agents set policy = $2 where name = $1", &[&name, &p]).await?;
                }
            }
            None => {
                // nobody holds a token for it: the hash of a token nobody was given
                let hash = fb_core::sha256_hex(&fb_core::token("fba_"));
                let r = c
                    .execute(
                        "insert into agents.agents (id, name, token_hash, policy, created_at) values ($1, $2, $3, $4, $5)",
                        &[&fb_core::id("agt_"), &name, &hash, &policy, &now_ms()],
                    )
                    .await;
                if let Err(e) = r
                    && e.as_db_error().map(|d| d.code().code()) != Some("23505")
                {
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }

    /// Makes `role` (when it isn't there) and grants it reading `read` and changing `write` on main, before a run's
    /// world is made from main: the world has them from its start. A table main doesn't have is left for `tool_grants`
    /// in the world.
    pub async fn tool_role(&self, role: &str, read: &[String], write: &[String]) -> Res<()> {
        if !role.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(Fail::bad(format!("role {role}: letters, digits and _")));
        }
        // postgres mode: the engine attached to your tables as they are now (as the run's world will be), so the
        // grants are made on its main
        if let Some(ws) = self.ws() {
            ws.ensure(self).await?;
        }
        match self.engine().sql(&format!("create role {} nologin", quoted(role)), vec![], None).await {
            Ok(_) => {}
            Err(e) if e.code.as_deref() == Some("42710") || e.message.contains("already exists") => {}
            Err(e) => return Err(Fail::bad(format!("making role {role}: {}", e.message))),
        }
        for (t, privs) in grants(read, write) {
            // granted already: granting again would change main's catalog for nothing
            if self.granted(None, role, t, privs).await {
                continue;
            }
            let _ = self.engine().sql(&format!("grant {privs} on {} to {}", quoted(t), quoted(role)), vec![], None).await;
        }
        let _ = self.engine().sql(&format!("grant usage, select on all sequences in schema public to {}", quoted(role)), vec![], None).await;
        // chronos mode: the engine holds its role to your tables' row-level security, where no policy names it, so
        // it would read nothing of a table with RLS on. Its grants already say which tables it reads and changes, as
        // in postgres mode (whose attached copy has no RLS): a policy for it alone matches them. Whose rows a run
        // sees is its `tenant`'s; what merges is judged as `act_as`.
        if self.mode() == DbMode::Chronos {
            let tag = &fb_core::sha256_hex(role)[..16];
            for t in read {
                let (name, rule) = if write.contains(t) {
                    (format!("fbagent_{tag}_w"), "for all to {r} using (true) with check (true)")
                } else {
                    (format!("fbagent_{tag}_r"), "for select to {r} using (true)")
                };
                let rule = rule.replace("{r}", &quoted(role));
                let made = self.engine().sql(&format!("create policy {} on {} {rule}", quoted(&name), quoted(t)), vec![], None).await;
                if let Err(e) = made
                    && !(e.code.as_deref() == Some("42710") || e.message.contains("already exists"))
                {
                    tracing::warn!(role, table = %t, "a declared agent's policy: {}", e.message);
                }
            }
        }
        Ok(())
    }

    /// The grants `tool_role` couldn't make on main, made in run `run`'s world. Only what is missing is granted:
    /// a grant made in the world and on main would be a change on both sides, and the merge would conflict.
    pub async fn tool_grants(&self, run: &str, role: &str, read: &[String], write: &[String]) -> Res<()> {
        let r = self.run_for(&Who::Service, run).await?;
        let world = Some(r.world.as_str());
        // main had no role yet (postgres mode, before the engine first attached your tables): made here
        match self.engine().sql(&format!("create role {} nologin", quoted(role)), vec![], world).await {
            Ok(_) => {}
            Err(e) if e.code.as_deref() == Some("42710") || e.message.contains("already exists") => {}
            Err(e) => return Err(Fail::bad(format!("making role {role}: {}", e.message))),
        }
        for (t, privs) in grants(read, write) {
            if self.granted(world, role, t, privs).await {
                continue;
            }
            self.engine()
                .sql(&format!("grant {privs} on {} to {}", quoted(t), quoted(role)), vec![], world)
                .await
                .map_err(|e| Fail::bad(format!("grant {privs} on {t}: {}", e.message)))?;
        }
        Ok(())
    }

    /// Whether `role` holds every privilege in `privs` on table `t`, on `branch`.
    async fn granted(&self, branch: Option<&str>, role: &str, t: &str, privs: &str) -> bool {
        let lit = |x: &str| format!("'{}'", x.replace('\'', "''"));
        let checks: Vec<String> = privs.split(", ").map(|p| format!("has_table_privilege({}, {}, {})", lit(role), lit(t), lit(p))).collect();
        let q = format!("select ({}) as ok", checks.join(" and "));
        match self.engine().sql(&q, vec![], branch).await {
            Ok(rows) => rows.first().and_then(|r| r["ok"].as_bool()).unwrap_or(false),
            Err(_) => false,
        }
    }
}

/// Each table and the privileges a declared agent's role gets on it.
fn grants<'a>(read: &'a [String], write: &'a [String]) -> Vec<(&'a str, &'static str)> {
    let mut out: Vec<(&str, &str)> = read.iter().map(|t| (t.as_str(), "select")).collect();
    out.extend(write.iter().map(|t| (t.as_str(), "insert, update, delete")));
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn quotes_names() {
        assert_eq!(super::quoted("public.claims"), "\"public\".\"claims\"");
        assert_eq!(super::quoted("a\"b"), "\"a\"\"b\"");
    }
}

