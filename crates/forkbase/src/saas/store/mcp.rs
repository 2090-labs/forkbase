use super::*;
use crate::saas::util;

#[derive(Clone, Debug)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct OAuthCode {
    pub client_id: String,
    pub account: i64,
    pub org: i64,
    pub writable: bool,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub scope: String,
}

#[derive(Clone, Debug)]
pub struct OAuthGrantRow {
    pub id: i64,
    pub client_id: String,
    pub client_name: String,
    pub writable: bool,
    pub scope: String,
    pub created_at: u64,
    pub last_used_at: Option<u64>,
    pub expires_at: u64,
}

impl Store {
    /// Only verified organization administrators can issue or use a workspace credential.
    pub fn issue_mcp(&self, account: i64, org: i64, name: &str, writable: bool, now: u64) -> Result<Option<String>> {
        let token = format!("fbmc_{}", util::token());
        self.db.execute("delete from mcp_access where expires_at<=?1", [now as i64])?;
        let created = self.db.execute(
            "insert into mcp_access(token_hash,account,org,name,writable,expires_at)
             select ?1,a.id,o.id,?4,?5,?6 from accounts a join organizations o on o.id=?3
             where a.id=?2 and a.verified_at is not null and (o.owner=a.id or exists
             (select 1 from org_members where org=o.id and account=a.id and role='admin'))",
            params![util::sha256_hex(&token), account, org, name, writable, now as i64 + 30 * 86400],
        )?;
        Ok((created == 1).then_some(token))
    }

    pub fn mcp_access(&self, hash: &str, now: u64) -> Result<Option<(i64, i64, bool)>> {
        if let Some(hit) = self
            .db
            .query_row(
                "select t.account,t.org,t.writable from mcp_access t
                 join organizations o on o.id=t.org join accounts a on a.id=t.account
                 where t.token_hash=?1 and t.expires_at>?2 and a.verified_at is not null
                 and (o.owner=a.id or exists
                 (select 1 from org_members where org=t.org and account=t.account and role='admin'))",
                params![hash, now as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        {
            return Ok(Some(hit));
        }
        self.oauth_access(hash, now)
    }

    pub fn mcp_tokens(&self, account: i64, org: i64, now: u64) -> Result<Vec<(i64, String, bool, u64)>> {
        let mut q = self.db.prepare(
            "select id,name,writable,expires_at from mcp_access where account=?1 and org=?2 and expires_at>?3 order by id desc",
        )?;
        let rows = q.query_map(params![account, org, now as i64], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? as u64))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn revoke_mcp(&self, account: i64, org: i64, id: i64) -> Result<bool> {
        Ok(self.db.execute(
            "delete from mcp_access where account=?1 and org=?2 and id=?3",
            params![account, org, id],
        )? == 1)
    }

    // ---- OAuth 2.1 for SaaS MCP ----

    pub fn register_oauth_client(&self, client_name: &str, redirect_uris: &[String], now: u64) -> Result<OAuthClient> {
        let client_id = format!("fbc_{}", &util::token()[..32]);
        let uris_json = serde_json::to_string(redirect_uris)?;
        self.db.execute(
            "insert into oauth_clients(client_id,client_name,redirect_uris,created_at) values(?1,?2,?3,?4)",
            params![client_id, client_name, uris_json, now as i64],
        )?;
        Ok(OAuthClient {
            client_id,
            client_name: client_name.to_owned(),
            redirect_uris: redirect_uris.to_vec(),
        })
    }

    pub fn oauth_client(&self, client_id: &str) -> Result<Option<OAuthClient>> {
        let row = self
            .db
            .query_row(
                "select client_id,client_name,redirect_uris from oauth_clients where client_id=?1",
                [client_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            )
            .optional()?;
        let Some((client_id, client_name, uris_json)) = row else {
            return Ok(None);
        };
        let redirect_uris: Vec<String> = serde_json::from_str(&uris_json).unwrap_or_default();
        Ok(Some(OAuthClient {
            client_id,
            client_name,
            redirect_uris,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn issue_oauth_code(
        &self,
        client_id: &str,
        account: i64,
        org: i64,
        writable: bool,
        redirect_uri: &str,
        code_challenge: &str,
        scope: &str,
        now: u64,
    ) -> Result<Option<String>> {
        self.db.execute("delete from oauth_codes where expires_at<=?1", [now as i64])?;
        let code = format!("fboc_{}", util::token());
        let created = self.db.execute(
            "insert into oauth_codes(code_hash,client_id,account,org,writable,redirect_uri,code_challenge,scope,expires_at)
             select ?1,?2,a.id,o.id,?5,?6,?7,?8,?9
             from accounts a join organizations o on o.id=?4
             where a.id=?3 and a.verified_at is not null
             and (o.owner=a.id or exists(select 1 from org_members where org=o.id and account=a.id and role='admin'))",
            params![
                util::sha256_hex(&code),
                client_id,
                account,
                org,
                writable,
                redirect_uri,
                code_challenge,
                scope,
                now as i64 + 600
            ],
        )?;
        Ok((created == 1).then_some(code))
    }

    pub fn take_oauth_code(&self, code_hash: &str, now: u64) -> Result<Option<OAuthCode>> {
        let tx = self.db.unchecked_transaction()?;
        let row = tx
            .query_row(
                "select client_id,account,org,writable,redirect_uri,code_challenge,scope from oauth_codes
                 where code_hash=?1 and expires_at>?2",
                params![code_hash, now as i64],
                |r| {
                    Ok(OAuthCode {
                        client_id: r.get(0)?,
                        account: r.get(1)?,
                        org: r.get(2)?,
                        writable: r.get(3)?,
                        redirect_uri: r.get(4)?,
                        code_challenge: r.get(5)?,
                        scope: r.get(6)?,
                    })
                },
            )
            .optional()?;
        tx.execute("delete from oauth_codes where code_hash=?1", [code_hash])?;
        tx.commit()?;
        Ok(row)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn issue_oauth_tokens(
        &self,
        client_id: &str,
        client_name: &str,
        account: i64,
        org: i64,
        writable: bool,
        scope: &str,
        offline: bool,
        now: u64,
    ) -> Result<Option<(String, Option<String>)>> {
        self.db.execute(
            "delete from oauth_tokens where access_expires_at<=?1 and (refresh_expires_at is null or refresh_expires_at<=?1)",
            [now as i64],
        )?;
        let access = format!("fbmo_{}", util::token());
        let refresh = offline.then(|| format!("fbmr_{}", util::token()));
        let access_exp = now as i64 + 3600;
        let refresh_exp = refresh.as_ref().map(|_| now as i64 + 30 * 86400);
        let refresh_hash = refresh.as_deref().map(util::sha256_hex);
        let created = self.db.execute(
            "insert into oauth_tokens(client_id,client_name,account,org,writable,scope,access_hash,refresh_hash,access_expires_at,refresh_expires_at,created_at)
             select ?1,?2,a.id,o.id,?5,?6,?7,?8,?9,?10,?11
             from accounts a join organizations o on o.id=?4
             where a.id=?3 and a.verified_at is not null
             and (o.owner=a.id or exists(select 1 from org_members where org=o.id and account=a.id and role='admin'))",
            params![
                client_id,
                client_name,
                account,
                org,
                writable,
                scope,
                util::sha256_hex(&access),
                refresh_hash,
                access_exp,
                refresh_exp,
                now as i64
            ],
        )?;
        Ok((created == 1).then_some((access, refresh)))
    }

    pub fn rotate_oauth_refresh(
        &self,
        refresh_hash: &str,
        client_id: &str,
        now: u64,
    ) -> Result<Option<(String, String, String)>> {
        let tx = self.db.unchecked_transaction()?;
        let row: Option<(i64, String)> = tx
            .query_row(
                "select t.id,t.scope from oauth_tokens t
                 join organizations o on o.id=t.org join accounts a on a.id=t.account
                 where t.refresh_hash=?1 and t.client_id=?2 and t.refresh_expires_at>?3
                 and a.verified_at is not null
                 and (o.owner=a.id or exists(select 1 from org_members where org=t.org and account=t.account and role='admin'))",
                params![refresh_hash, client_id, now as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((id, scope)) = row else {
            tx.commit()?;
            return Ok(None);
        };
        let access = format!("fbmo_{}", util::token());
        let refresh = format!("fbmr_{}", util::token());
        tx.execute(
            "update oauth_tokens set access_hash=?2, refresh_hash=?3, access_expires_at=?4, refresh_expires_at=?5, last_used_at=?6 where id=?1",
            params![
                id,
                util::sha256_hex(&access),
                util::sha256_hex(&refresh),
                now as i64 + 3600,
                now as i64 + 30 * 86400,
                now as i64
            ],
        )?;
        tx.commit()?;
        Ok(Some((access, refresh, scope)))
    }

    pub fn oauth_access(&self, access_hash: &str, now: u64) -> Result<Option<(i64, i64, bool)>> {
        let row: Option<(i64, i64, i64, bool)> = self
            .db
            .query_row(
                "select t.id,t.account,t.org,t.writable from oauth_tokens t
                 join organizations o on o.id=t.org join accounts a on a.id=t.account
                 where t.access_hash=?1 and t.access_expires_at>?2 and a.verified_at is not null
                 and (o.owner=a.id or exists(select 1 from org_members where org=t.org and account=t.account and role='admin'))",
                params![access_hash, now as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((id, account, org, writable)) = row {
            let _ = self.db.execute(
                "update oauth_tokens set last_used_at=?2 where id=?1",
                params![id, now as i64],
            );
            return Ok(Some((account, org, writable)));
        }
        Ok(None)
    }

    pub fn oauth_grants(&self, account: i64, org: i64, now: u64) -> Result<Vec<OAuthGrantRow>> {
        let mut q = self.db.prepare(
            "select id,client_id,client_name,writable,scope,created_at,last_used_at,coalesce(refresh_expires_at,access_expires_at)
             from oauth_tokens
             where account=?1 and org=?2 and coalesce(refresh_expires_at,access_expires_at)>?3
             order by id desc",
        )?;
        let rows = q.query_map(params![account, org, now as i64], |r| {
            Ok(OAuthGrantRow {
                id: r.get(0)?,
                client_id: r.get(1)?,
                client_name: r.get(2)?,
                writable: r.get(3)?,
                scope: r.get(4)?,
                created_at: r.get::<_, i64>(5)? as u64,
                last_used_at: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                expires_at: r.get::<_, i64>(7)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn revoke_oauth_grant(&self, account: i64, org: i64, id: i64) -> Result<bool> {
        Ok(self.db.execute(
            "delete from oauth_tokens where account=?1 and org=?2 and id=?3",
            params![account, org, id],
        )? == 1)
    }

    pub fn revoke_oauth_token_hash(&self, hash: &str) -> Result<()> {
        self.db.execute(
            "delete from oauth_tokens where access_hash=?1 or refresh_hash=?1",
            [hash],
        )?;
        Ok(())
    }
}
