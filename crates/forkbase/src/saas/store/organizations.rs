use super::*;

#[derive(Clone)]
pub struct Org {
    pub id: i64,
    pub name: String,
    pub owner: i64,
    pub role: String,
}

impl Org {
    pub fn admin(&self) -> bool {
        matches!(self.role.as_str(), "owner" | "admin")
    }
}

/// Someone asked to join an organization who hasn't yet.
#[derive(Clone)]
pub struct Invite {
    pub id: i64,
    pub email: String,
    pub role: String,
    pub created_at: u64,
    pub expires_at: u64,
}

/// What came of adding someone by email.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    /// they have a confirmed account: they're in
    Joined,
    /// they're asked, and join once they confirm that address
    Invited,
    /// they're in already (the owner is too), or this isn't the owner's organization
    Refused,
    /// too many people asked who haven't joined
    Full,
}

/// The most people one organization can have asked who haven't joined.
const MAX_INVITES: i64 = 50;

impl Store {
    pub fn organizations(&self, account: i64) -> Result<Vec<Org>> {
        let mut q = self.db.prepare(
            "select o.id,o.name,o.owner,case when o.owner=?1 then 'owner' else m.role end
             from organizations o left join org_members m on m.org=o.id and m.account=?1
             where o.owner=?1 or m.account=?1 order by (o.owner=?1) desc,o.id desc",
        )?;
        let rows = q.query_map([account], |r| {
            Ok(Org {
                id: r.get(0)?,
                name: r.get(1)?,
                owner: r.get(2)?,
                role: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn new_org(&self, owner: i64, name: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "insert or ignore into organizations(owner,name) values (?1,?2) returning id",
                params![owner, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The account's own organization, made when it has none.
    pub fn first_org(&self, owner: i64, name: &str) -> Result<Org> {
        self.new_org(owner, name)?;
        self.organizations(owner)?
            .into_iter()
            .find(|o| o.owner == owner)
            .context("the organization wasn't made")
    }

    pub fn rename_org(&self, owner: i64, org: i64, name: &str) -> Result<bool> {
        Ok(self.db.execute(
            "update or ignore organizations set name=?3 where id=?2 and owner=?1",
            params![owner, org, name],
        )? == 1)
    }

    pub fn members(&self, org: i64) -> Result<Vec<(i64, String, String)>> {
        let mut q = self.db.prepare(
            "select a.id,a.email,'owner' from accounts a join organizations o on o.owner=a.id where o.id=?1
            union all select a.id,a.email,m.role from org_members m join accounts a on a.id=m.account where m.org=?1",
        )?;
        let rows = q.query_map([org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_member(&self, owner: i64, org: i64, email: &str, role: &str) -> Result<bool> {
        Ok(self.db.execute(
            "insert or ignore into org_members(org,account,role)
            select o.id,a.id,?4 from organizations o join accounts a on a.email=?3
            where o.id=?2 and o.owner=?1 and a.id<>?1 and a.verified_at is not null",
            params![owner, org, email, role],
        )? == 1)
    }

    /// Adds the person with this email to the owner's organization, or asks them to join. Asking again changes the
    /// role and starts the time over.
    pub fn invite(&self, owner: i64, org: i64, email: &str, role: &str, now: u64, ttl: u64) -> Result<Added> {
        if self.add_member(owner, org, email, role)? {
            self.db
                .execute("delete from org_invites where org=?1 and email=?2", params![org, email])?;
            return Ok(Added::Joined);
        }
        if self.members(org)?.iter().any(|(_, member, _)| member == email) {
            return Ok(Added::Refused);
        }
        let waiting: i64 = self.db.query_row(
            "select count(*) from org_invites where org=?1 and email<>?2 and expires_at>?3",
            params![org, email, i64::try_from(now)?],
            |r| r.get(0),
        )?;
        if waiting >= MAX_INVITES {
            return Ok(Added::Full);
        }
        let made = self.db.execute(
            "insert into org_invites(org,email,role,created_at,expires_at)
            select id,?3,?4,?5,?6 from organizations where id=?2 and owner=?1
            on conflict(org,email) do update set role=?4, created_at=?5, expires_at=?6",
            params![owner, org, email, role, i64::try_from(now)?, i64::try_from(now + ttl)?],
        )?;
        Ok(if made == 1 { Added::Invited } else { Added::Refused })
    }

    /// Who was asked to join and hasn't, newest first. One past its time stays listed, so it can be sent again.
    pub fn invites(&self, org: i64) -> Result<Vec<Invite>> {
        let mut q = self
            .db
            .prepare("select id,email,role,created_at,expires_at from org_invites where org=?1 order by id desc")?;
        let rows = q.query_map([org], |r| {
            Ok(Invite {
                id: r.get(0)?,
                email: r.get(1)?,
                role: r.get(2)?,
                created_at: r.get::<_, i64>(3)? as u64,
                expires_at: r.get::<_, i64>(4)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn cancel_invite(&self, owner: i64, org: i64, invite: i64) -> Result<bool> {
        Ok(self.db.execute(
            "delete from org_invites where id=?3 and org=?2
            and exists(select 1 from organizations where id=?2 and owner=?1)",
            params![owner, org, invite],
        )? == 1)
    }

    /// Joins an account to every organization that asked its email. Only for an account whose email is confirmed:
    /// holding the address is what the invite asks for.
    pub fn accept_invites(&self, account: i64, now: u64) -> Result<usize> {
        let waiting: bool = self.db.query_row(
            "select exists(select 1 from org_invites i join accounts a on a.email=i.email
             where a.id=?1 and a.verified_at is not null)",
            [account],
            |r| r.get(0),
        )?;
        if !waiting {
            return Ok(0);
        }
        let tx = self.db.unchecked_transaction()?;
        let joined = tx.execute(
            "insert or ignore into org_members(org,account,role)
            select i.org,a.id,i.role from org_invites i join accounts a on a.email=i.email
            join organizations o on o.id=i.org
            where a.id=?1 and a.verified_at is not null and o.owner<>a.id and i.expires_at>?2",
            params![account, i64::try_from(now)?],
        )?;
        tx.execute(
            "delete from org_invites where email=(select email from accounts where id=?1 and verified_at is not null)",
            [account],
        )?;
        tx.commit()?;
        Ok(joined)
    }

    pub fn remove_member(&self, owner: i64, org: i64, member: i64) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let changed = tx.execute(
            "delete from org_members where account=?3 and org=?2
            and exists(select 1 from organizations where id=?2 and owner=?1)",
            params![owner, org, member],
        )?;
        if changed == 1 {
            // Old grants must not spring back to life on rejoining.
            tx.execute("delete from mcp_access where org=?1 and account=?2", params![org, member])?;
            tx.execute("delete from oauth_tokens where org=?1 and account=?2", params![org, member])?;
            tx.execute("delete from oauth_codes where org=?1 and account=?2", params![org, member])?;
            tx.execute(
                "delete from dashboard_access where project in (select ref from projects where org_id=?1)
                and session_hash in (select token_hash from sessions where account_id=?2)",
                params![org, member],
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn org_projects(&self, account: i64, org: i64) -> Result<Vec<Project>> {
        let mut st = self.db.prepare(&format!(
            "select {COLS} from projects where org_id=?2 and state<>'deleted'
            and (owner_account=?1 or exists(select 1 from org_members where org=?2 and account=?1)) order by id desc"
        ))?;
        let rows = st.query_map(params![account, org], row)?;
        rows.map(|r| finish(r?)).collect()
    }

    pub fn quota_used(&self, owner: i64) -> Result<usize> {
        Ok(self.db.query_row(
            "select count(*) from projects where owner_account=?1 and state not in ('failed','deleted')",
            [owner],
            |r| r.get::<_, i64>(0),
        )? as usize)
    }

    pub fn profile(&self, account: i64) -> Result<String> {
        Ok(self
            .db
            .query_row("select name from profiles where account=?1", [account], |r| r.get(0))
            .optional()?
            .unwrap_or_default())
    }

    pub fn set_profile(&self, account: i64, name: &str) -> Result<()> {
        self.db.execute(
            "insert into profiles(account,name) values (?1,?2) on conflict(account) do update set name=?2",
            params![account, name],
        )?;
        Ok(())
    }

    pub fn rename_project(&self, account: i64, reference: &str, name: &str) -> Result<bool> {
        Ok(self.db.execute(
            "update projects set name=?3 where owner_account=?1 and ref=?2 and state<>'deleted'",
            params![account, reference, name],
        )? == 1)
    }

    pub fn set_member_role(&self, owner: i64, org: i64, member: i64, role: &str) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let changed = tx.execute(
            "update org_members set role=?4 where org=?2 and account=?3 and role<>?4
           and exists(select 1 from organizations where id=?2 and owner=?1)",
            params![owner, org, member, role],
        )?;
        if changed == 1 {
            tx.execute("delete from mcp_access where org=?1 and account=?2", params![org, member])?;
            tx.execute("delete from oauth_tokens where org=?1 and account=?2", params![org, member])?;
            tx.execute("delete from oauth_codes where org=?1 and account=?2", params![org, member])?;
            tx.execute(
                "delete from dashboard_access where project in (select ref from projects where org_id=?1)
                and session_hash in (select token_hash from sessions where account_id=?2)",
                params![org, member],
            )?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn active_sessions(&self, account: i64, now: u64, current: &str) -> Result<Vec<(i64, u64, u64, bool)>> {
        let mut q = self.db.prepare(
            "select rowid,created_at,expires_at,token_hash=?3 from sessions
            where account_id=?1 and expires_at>?2 order by 4 desc,created_at desc",
        )?;
        let rows = q.query_map(params![account, i64::try_from(now)?, current], |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64, r.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn revoke_session(&self, account: i64, row: i64, current: &str) -> Result<bool> {
        Ok(self.db.execute(
            "delete from sessions where account_id=?1 and rowid=?2 and token_hash<>?3",
            params![account, row, current],
        )? == 1)
    }

    pub fn save_hours(&self, hours: &std::collections::HashMap<(String, u64), (u64, u64)>, now: u64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        {
            let mut st = tx.prepare(
                "insert into request_hours values (?1,?2,?3,?4)
              on conflict(project,hour) do update set requests=requests+excluded.requests, errors=errors+excluded.errors",
            )?;
            for ((reference, hour), (requests, errors)) in hours {
                st.execute(params![
                    reference,
                    i64::try_from(*hour)?,
                    i64::try_from(*requests)?,
                    i64::try_from(*errors)?
                ])?;
            }
        }
        tx.execute(
            "delete from request_hours where hour<?1",
            [i64::try_from((now / 3600).saturating_sub(30 * 24))?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn traffic(&self, account: i64, org: i64, reference: Option<&str>, start: u64) -> Result<Vec<(u64, u64, u64)>> {
        let mut q = self.db.prepare(
            "select h.hour,sum(h.requests),sum(h.errors) from request_hours h
           join projects p on p.ref=h.project join organizations o on o.id=p.org_id
           where o.id=?2 and (o.owner=?1 or exists(select 1 from org_members where org=?2 and account=?1))
           and (?3 is null or p.ref=?3) and h.hour>=?4 group by h.hour order by h.hour",
        )?;
        let rows = q.query_map(params![account, org, reference, i64::try_from(start)?], |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, i64>(2)? as u64,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn end_others(&self, account: i64, session: &str) -> Result<()> {
        self.db.execute(
            "delete from sessions where account_id=?1 and token_hash<>?2",
            params![account, session],
        )?;
        Ok(())
    }
}
