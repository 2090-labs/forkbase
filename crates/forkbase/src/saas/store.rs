//! The project registry: one row per project, in SQLite. Only lasting states are kept here; a project part way
//! through waking or pausing is that only in memory (see `service::Phase`), and is put right at the next start
//! (`Cloud::reconcile`).

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Being made: its first start hasn't finished.
    Creating,
    /// Its container runs.
    Awake,
    /// No container; its data is on the server. The next request wakes it.
    Asleep,
    /// Its data is in the archive only. Its owner restores it.
    Paused,
    /// Gone.
    Deleted,
    /// Its first start failed.
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Creating => "creating",
            State::Awake => "awake",
            State::Asleep => "asleep",
            State::Paused => "paused",
            State::Deleted => "deleted",
            State::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Result<State> {
        Ok(match s {
            "creating" => State::Creating,
            "awake" => State::Awake,
            "asleep" => State::Asleep,
            "paused" => State::Paused,
            "deleted" => State::Deleted,
            "failed" => State::Failed,
            _ => bail!("unknown state {s:?}"),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: i64,
    pub reference: String,
    pub name: String,
    pub owner_email: String,
    pub plan: String,
    pub state: State,
    pub port: u16,
    pub image: String,
    pub created_at: u64,
    /// The last request that counts (see `router`), in seconds since 1970.
    pub last_active: u64,
    pub paused_at: Option<u64>,
    /// When the owner was told it would pause (cleared when it's used again), and that it would be deleted.
    pub warned_pause_at: Option<u64>,
    pub warned_delete_at: Option<u64>,
    /// Its archive's key while paused.
    pub archive_key: Option<String>,
    /// The console account that owns it (None: made with the admin API or the CLI).
    pub owner_account: Option<i64>,
    pub org_id: Option<i64>,
    /// The secret its auth hooks are signed with (`v1,whsec_<base64>`): fbcloud sends its emails (see `hooks`).
    pub hook_secret: Option<String>,
}

mod mcp;
mod organizations;
pub use mcp::{OAuthClient, OAuthCode, OAuthGrantRow};
pub use organizations::{Added, Invite, Org};

pub struct Store {
    db: Connection,
}

const SCHEMA: &str = "
create table if not exists projects (
    id integer primary key autoincrement,
    ref text not null unique,
    name text not null,
    owner_email text not null,
    plan text not null,
    state text not null,
    port integer not null,
    image text not null,
    created_at integer not null,
    last_active integer not null,
    paused_at integer,
    warned_pause_at integer,
    warned_delete_at integer,
    archive_key text
);
create index if not exists projects_owner on projects (owner_email);
create unique index if not exists projects_port on projects (port) where state <> 'deleted';
create table if not exists accounts (
    id integer primary key autoincrement,
    email text not null unique,
    password_hash text not null,
    created_at integer not null,
    verified_at integer
);
-- a session's and a one-time token's sha256 only: the registry never holds one that works
create table if not exists sessions (
    token_hash text primary key,
    account_id integer not null,
    csrf text not null,
    created_at integer not null,
    expires_at integer not null
);
create index if not exists sessions_account on sessions (account_id);
create table if not exists organizations (
    id integer primary key autoincrement, owner integer not null, name text not null collate nocase, unique(owner,name)
);
create table if not exists org_members (
    org integer not null, account integer not null, role text not null check(role in ('viewer','admin')), primary key(org,account)
);
create index if not exists memberships on org_members(account);
-- people asked to join by email. They join when an account with that address, confirmed, next opens the console
create table if not exists org_invites (
    id integer primary key autoincrement, org integer not null, email text not null,
    role text not null check(role in ('viewer','admin')), created_at integer not null, expires_at integer not null,
    unique(org,email)
);
create index if not exists org_invites_email on org_invites(email);
create table if not exists request_hours (
    project text not null, hour integer not null, requests integer not null, errors integer not null,
    primary key(project,hour)
);
create index if not exists request_hours_expire on request_hours(hour);
create table if not exists mcp_access (
    id integer primary key autoincrement, token_hash text not null unique,
    account integer not null, org integer not null, name text not null, writable integer not null,
    expires_at integer not null
);
create index if not exists mcp_by_account on mcp_access(account,org);
create table if not exists oauth_clients (
    client_id text primary key,
    client_name text not null,
    redirect_uris text not null,
    created_at integer not null
);
create table if not exists oauth_codes (
    code_hash text primary key,
    client_id text not null,
    account integer not null,
    org integer not null,
    writable integer not null,
    redirect_uri text not null,
    code_challenge text not null,
    scope text not null,
    expires_at integer not null
);
create table if not exists oauth_tokens (
    id integer primary key autoincrement,
    client_id text not null,
    client_name text not null,
    account integer not null,
    org integer not null,
    writable integer not null,
    scope text not null,
    access_hash text not null unique,
    refresh_hash text unique,
    access_expires_at integer not null,
    refresh_expires_at integer,
    created_at integer not null,
    last_used_at integer
);
create index if not exists oauth_tokens_account on oauth_tokens(account,org);
create table if not exists profiles (account integer primary key, name text not null);
create table if not exists dashboard_access (
    digest text primary key,
    session_hash text not null,
    project text not null,
    expires integer not null,
    pending integer not null
);
create table if not exists tokens (
    token_hash text primary key,
    account_id integer not null,
    kind text not null,
    expires_at integer not null
);
create table if not exists admin_audit (
    id integer primary key autoincrement,
    admin_email text not null,
    action text not null,
    target text not null,
    detail text not null,
    created_at integer not null
);
create index if not exists admin_audit_created on admin_audit(created_at desc);
";

/// Columns added since the first release, each added to a registry that hasn't it.
const ADDED: [(&str, &str); 3] = [("owner_account", "integer"), ("hook_secret", "text"), ("org_id", "integer")];

const COLS: &str = "id, ref, name, owner_email, plan, state, port, image, created_at, last_active, paused_at, \
                    warned_pause_at, warned_delete_at, archive_key, owner_account, hook_secret, org_id";

fn row(r: &Row) -> rusqlite::Result<(Project, String)> {
    let state: String = r.get(5)?;
    let port: i64 = r.get(6)?;
    let p = Project {
        id: r.get(0)?,
        reference: r.get(1)?,
        name: r.get(2)?,
        owner_email: r.get(3)?,
        plan: r.get(4)?,
        state: State::Creating,
        port: port as u16,
        image: r.get(7)?,
        created_at: r.get::<_, i64>(8)? as u64,
        last_active: r.get::<_, i64>(9)? as u64,
        paused_at: r.get::<_, Option<i64>>(10)?.map(|x| x as u64),
        warned_pause_at: r.get::<_, Option<i64>>(11)?.map(|x| x as u64),
        warned_delete_at: r.get::<_, Option<i64>>(12)?.map(|x| x as u64),
        archive_key: r.get(13)?,
        owner_account: r.get(14)?,
        hook_secret: r.get(15)?,
        org_id: r.get(16)?,
    };
    Ok((p, state))
}

fn finish(x: (Project, String)) -> Result<Project> {
    let (mut p, s) = x;
    p.state = State::parse(&s)?;
    Ok(p)
}

pub struct NewProject<'a> {
    pub reference: &'a str,
    pub name: &'a str,
    pub owner_email: &'a str,
    pub plan: &'a str,
    pub port: u16,
    pub image: &'a str,
    pub now: u64,
    pub owner_account: Option<i64>,
    pub org_id: Option<i64>,
    pub hook_secret: &'a str,
}

/// A console account.
#[derive(Clone, Debug)]
pub struct Account {
    pub id: i64,
    pub email: String,
    pub password_hash: String,
    pub created_at: u64,
    pub verified_at: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct AdminSummary {
    pub total_accounts: u64,
    pub verified_accounts: u64,
    pub total_orgs: u64,
    pub total_projects: u64,
    pub awake: u64,
    pub asleep: u64,
    pub paused: u64,
    pub failed: u64,
    pub active_sessions: u64,
    pub req_24h: u64,
    pub err_24h: u64,
    pub req_7d: u64,
    pub err_7d: u64,
}

#[derive(Clone, Debug)]
pub struct AdminAccount {
    pub id: i64,
    pub email: String,
    pub name: String,
    pub clerk_user_id: Option<String>,
    pub created_at: u64,
    pub verified_at: Option<u64>,
    pub suspended_at: Option<u64>,
    pub max_projects_override: Option<usize>,
    pub org_count: u64,
    pub project_count: u64,
    pub active_sessions: u64,
}

#[derive(Clone, Debug)]
pub struct AdminOrg {
    pub id: i64,
    pub name: String,
    pub owner_email: String,
    pub member_count: u64,
    pub project_count: u64,
}

#[derive(Clone, Debug)]
pub struct AdminAuditRow {
    pub id: i64,
    pub admin_email: String,
    pub action: String,
    pub target: String,
    pub detail: String,
    pub created_at: u64,
}

#[derive(Clone, Debug)]
pub struct AdminMcpGrant {
    pub kind: &'static str,
    pub id: i64,
    pub client_name: String,
    pub account_email: String,
    pub org_name: String,
    pub writable: bool,
    pub expires_at: u64,
}

fn account_row(r: &Row) -> rusqlite::Result<Account> {
    Ok(Account {
        id: r.get(0)?,
        email: r.get(1)?,
        password_hash: r.get(2)?,
        created_at: r.get::<_, i64>(3)? as u64,
        verified_at: r.get::<_, Option<i64>>(4)?.map(|x| x as u64),
    })
}

const ACCOUNT_COLS: &str = "id, email, password_hash, created_at, verified_at";

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        }
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "wal")?;
        db.pragma_update(None, "synchronous", "full")?;
        db.execute_batch(SCHEMA)?;
        let have: Vec<String> = db
            .prepare("select name from pragma_table_info('projects')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for (col, ty) in ADDED {
            if !have.iter().any(|h| h == col) {
                db.execute_batch(&format!("alter table projects add column {col} {ty}"))?;
            }
        }
        let acct_cols: Vec<String> = db
            .prepare("select name from pragma_table_info('accounts')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if !acct_cols.iter().any(|c| c == "clerk_user_id") {
            db.execute_batch("alter table accounts add column clerk_user_id text")?;
        }
        if !acct_cols.iter().any(|c| c == "suspended_at") {
            db.execute_batch("alter table accounts add column suspended_at integer")?;
        }
        if !acct_cols.iter().any(|c| c == "max_projects_override") {
            db.execute_batch("alter table accounts add column max_projects_override integer")?;
        }
        if !acct_cols.iter().any(|c| c == "tour_done_at") {
            db.execute_batch("alter table accounts add column tour_done_at integer")?;
        }
        db.execute_batch(
            "create unique index if not exists accounts_clerk_user on accounts(clerk_user_id) where clerk_user_id is not null",
        )?;
        // Older registries only gain owner_account in the migration above.
        db.execute_batch(
            "create index if not exists projects_by_account on projects(owner_account, id) where state <> 'deleted'",
        )?;
        // Backfill existing console projects without ever claiming CLI projects by email.
        db.execute_batch(
            "begin immediate;
            insert or ignore into organizations(owner,name)
            select distinct owner_account,'Personal' from projects
            where owner_account is not null and org_id is null;
            update projects set org_id=(select id from organizations where owner=projects.owner_account and name='Personal')
            where owner_account is not null and org_id is null;
            create index if not exists projects_by_org on projects(org_id,id);
            commit;",
        )?;
        Ok(Store { db })
    }

    pub fn insert(&self, n: &NewProject) -> Result<Project> {
        self.db.execute(
            "insert into projects (ref, name, owner_email, plan, state, port, image, created_at, last_active, \
             owner_account, hook_secret, org_id) values (?1, ?2, ?3, ?4, 'creating', ?5, ?6, ?7, ?7, ?8, ?9, ?10)",
            params![
                n.reference,
                n.name,
                n.owner_email,
                n.plan,
                n.port as i64,
                n.image,
                n.now as i64,
                n.owner_account,
                n.hook_secret,
                n.org_id
            ],
        )?;
        self.get(n.reference)?.context("the project just made is missing")
    }

    pub fn get(&self, reference: &str) -> Result<Option<Project>> {
        let x = self
            .db
            .query_row(&format!("select {COLS} from projects where ref = ?1"), [reference], row)
            .optional()?;
        x.map(finish).transpose()
    }

    /// Every project not deleted, or (with `owner`) that owner's.
    pub fn list(&self, owner: Option<&str>) -> Result<Vec<Project>> {
        let (q, args): (String, Vec<&str>) = match owner {
            Some(o) => (
                format!("select {COLS} from projects where owner_email = ?1 and state <> 'deleted' order by id"),
                vec![o],
            ),
            None => (
                format!("select {COLS} from projects where state <> 'deleted' order by id"),
                vec![],
            ),
        };
        let mut st = self.db.prepare(&q)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), row)?;
        rows.map(|r| finish(r?)).collect()
    }

    pub fn ref_taken(&self, reference: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row("select count(*) from projects where ref = ?1", [reference], |r| {
                r.get::<_, i64>(0)
            })?
            > 0)
    }

    /// The lowest port of the range no project that isn't deleted has.
    pub fn free_port(&self, base: u16, count: u16) -> Result<Option<u16>> {
        let mut st = self
            .db
            .prepare("select port from projects where state <> 'deleted' order by port")?;
        let used: Vec<i64> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut next = i64::from(base);
        for p in used {
            if p < next {
                continue;
            }
            if p > next {
                break;
            }
            next += 1;
        }
        Ok((next < i64::from(base) + i64::from(count)).then_some(next as u16))
    }

    pub fn set_state(&self, reference: &str, s: State) -> Result<()> {
        self.db.execute(
            "update projects set state = ?2 where ref = ?1",
            params![reference, s.as_str()],
        )?;
        Ok(())
    }

    pub fn set_last_active(&self, reference: &str, t: u64) -> Result<()> {
        self.db.execute(
            "update projects set last_active = max(last_active, ?2) where ref = ?1",
            params![reference, t as i64],
        )?;
        Ok(())
    }

    pub fn set_paused(&self, reference: &str, at: u64, key: &str) -> Result<()> {
        self.db.execute(
            "update projects set state = 'paused', paused_at = ?2, archive_key = ?3, warned_delete_at = null \
             where ref = ?1",
            params![reference, at as i64, key],
        )?;
        Ok(())
    }

    /// Back from a pause: awake, used now, no warnings outstanding.
    pub fn set_restored(&self, reference: &str, now: u64) -> Result<()> {
        self.db.execute(
            "update projects set state = 'awake', paused_at = null, archive_key = null, warned_pause_at = null, \
             warned_delete_at = null, last_active = ?2 where ref = ?1",
            params![reference, now as i64],
        )?;
        Ok(())
    }

    pub fn set_warned_pause(&self, reference: &str, at: Option<u64>) -> Result<()> {
        self.db.execute(
            "update projects set warned_pause_at = ?2 where ref = ?1",
            params![reference, at.map(|x| x as i64)],
        )?;
        Ok(())
    }

    pub fn set_warned_delete(&self, reference: &str, at: u64) -> Result<()> {
        self.db.execute(
            "update projects set warned_delete_at = ?2 where ref = ?1",
            params![reference, at as i64],
        )?;
        Ok(())
    }

    pub fn set_hook_secret(&self, reference: &str, secret: &str) -> Result<()> {
        self.db.execute(
            "update projects set hook_secret = ?2 where ref = ?1",
            params![reference, secret],
        )?;
        Ok(())
    }

    /// Dashboard requests must recheck current membership, including revocation.
    pub fn accessible_project(&self, account: i64, reference: &str, admin: bool) -> Result<Option<Project>> {
        let project = self
            .db
            .query_row(
                &format!(
                    "select {COLS} from projects where ref=?2 and state <> 'deleted' and org_id in
                (select id from organizations where owner=?1 union all
                 select org from org_members where account=?1 and (?3=0 or role='admin'))"
                ),
                params![account, reference, admin],
                row,
            )
            .optional()?;
        project.map(finish).transpose()
    }

    /// The account's projects, not deleted, newest first.
    pub fn owned(&self, account: i64) -> Result<Vec<Project>> {
        let mut st = self.db.prepare(&format!(
            "select {COLS} from projects where owner_account = ?1 and state <> 'deleted' order by id desc"
        ))?;
        let rows = st.query_map([account], row)?;
        rows.map(|r| finish(r?)).collect()
    }

    // ---- accounts

    /// A new account; None when the email has one already.
    pub fn create_account(&self, email: &str, password_hash: &str, now: u64, verified: bool) -> Result<Option<i64>> {
        let n = self.db.execute(
            "insert into accounts (email, password_hash, created_at, verified_at) values (?1, ?2, ?3, ?4) \
             on conflict (email) do nothing",
            params![email, password_hash, now as i64, verified.then_some(now as i64)],
        )?;
        Ok((n == 1).then(|| self.db.last_insert_rowid()))
    }

    pub(crate) fn verified_org_owner(&self, org: i64) -> Result<Option<(i64, String)>> {
        Ok(self.db.query_row(
            "select a.id,a.email from accounts a join organizations o on o.owner=a.id
             where o.id=?1 and a.verified_at is not null", [org], |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?)
    }

    pub fn account_by_email(&self, email: &str) -> Result<Option<Account>> {
        Ok(self
            .db
            .query_row(
                &format!("select {ACCOUNT_COLS} from accounts where email = ?1"),
                [email],
                account_row,
            )
            .optional()?)
    }

    pub fn account_by_clerk_id(&self, clerk_user_id: &str) -> Result<Option<Account>> {
        Ok(self
            .db
            .query_row(
                &format!("select {ACCOUNT_COLS} from accounts where clerk_user_id = ?1"),
                [clerk_user_id],
                account_row,
            )
            .optional()?)
    }

    pub fn upsert_clerk_account(
        &self,
        clerk_user_id: &str,
        email: &str,
        name: &str,
        now: u64,
    ) -> Result<Account> {
        if let Some(a) = self.account_by_clerk_id(clerk_user_id)? {
            return Ok(a);
        }
        if let Some(mut existing) = self.account_by_email(email)? {
            self.db.execute(
                "update accounts set clerk_user_id = ?2, verified_at = coalesce(verified_at, ?3) where id = ?1",
                params![existing.id, clerk_user_id, now as i64],
            )?;
            if existing.verified_at.is_none() {
                existing.verified_at = Some(now);
            }
            if !name.trim().is_empty() {
                let _ = self.db.execute(
                    "insert or ignore into profiles(account, name) values (?1, ?2)",
                    params![existing.id, name.trim()],
                );
            }
            return Ok(existing);
        }
        self.db.execute(
            "insert into accounts (email, password_hash, created_at, verified_at, clerk_user_id) \
             values (?1, '', ?2, ?2, ?3)",
            params![email, now as i64, clerk_user_id],
        )?;
        let id = self.db.last_insert_rowid();
        if !name.trim().is_empty() {
            let _ = self.db.execute(
                "insert or ignore into profiles(account, name) values (?1, ?2)",
                params![id, name.trim()],
            );
        }
        Ok(Account {
            id,
            email: email.to_string(),
            password_hash: String::new(),
            created_at: now,
            verified_at: Some(now),
        })
    }

    pub fn set_password(&self, account: i64, password_hash: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("update accounts set password_hash = ?2 where id = ?1", params![account, password_hash])?;
        tx.execute("delete from mcp_access where account=?1", [account])?;
        tx.execute("delete from oauth_tokens where account=?1", [account])?;
        tx.execute("delete from oauth_codes where account=?1", [account])?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_verified(&self, account: i64, now: u64) -> Result<()> {
        self.db.execute(
            "update accounts set verified_at = coalesce(verified_at, ?2) where id = ?1",
            params![account, now as i64],
        )?;
        Ok(())
    }

    pub fn is_tour_done(&self, account: i64) -> bool {
        self.db
            .query_row(
                "select tour_done_at is not null from accounts where id = ?1",
                [account],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(true)
    }

    pub fn set_tour_done(&self, account: i64, done_at: Option<u64>) -> Result<()> {
        self.db.execute(
            "update accounts set tour_done_at = ?2 where id = ?1",
            params![account, done_at.map(|v| v as i64)],
        )?;
        Ok(())
    }

    pub fn insert_session(&self, token_hash: &str, account: i64, csrf: &str, now: u64, ttl: u64) -> Result<()> {
        self.db.execute(
            "insert into sessions (token_hash, account_id, csrf, created_at, expires_at) values (?1, ?2, ?3, ?4, ?5)",
            params![token_hash, account, csrf, now as i64, (now + ttl) as i64],
        )?;
        Ok(())
    }

    /// Keeps a matching `sessions` row for a Clerk session so project dashboard handoffs and revocations work identically.
    pub fn upsert_clerk_session(&self, token_hash: &str, account: i64, csrf: &str, now: u64, ttl: u64) -> Result<()> {
        self.db.execute(
            "insert into sessions (token_hash, account_id, csrf, created_at, expires_at) values (?1, ?2, ?3, ?4, ?5) \
             on conflict(token_hash) do update set expires_at = excluded.expires_at",
            params![token_hash, account, csrf, now as i64, (now + ttl) as i64],
        )?;
        Ok(())
    }

    /// Extends an active session's expiry (rolling window) so active users never hit sudden expiration.
    pub fn touch_session(&self, token_hash: &str, now: u64, ttl: u64) -> Result<()> {
        self.db.execute(
            "update sessions set expires_at = ?2 where token_hash = ?1 and expires_at > ?3",
            params![token_hash, (now + ttl) as i64, now as i64],
        )?;
        Ok(())
    }

    /// Most recent non-deleted project where `account` is owner or org admin.
    pub fn first_admin_project(&self, account: i64) -> Result<Option<Project>> {
        let project = self
            .db
            .query_row(
                &format!(
                    "select {COLS} from projects where state <> 'deleted' and (
                        owner_account = ?1 or org_id in (
                            select id from organizations where owner = ?1
                            union all
                            select org from org_members where account = ?1 and role = 'admin'
                        )
                    ) order by id desc limit 1"
                ),
                [account],
                row,
            )
            .optional()?;
        project.map(finish).transpose()
    }

    pub fn revoke_account_sessions(&self, account: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "delete from dashboard_access where session_hash in (select token_hash from sessions where account_id = ?1)",
            [account],
        )?;
        tx.execute("delete from sessions where account_id = ?1", [account])?;
        tx.commit()?;
        Ok(())
    }

    pub fn is_account_suspended(&self, account: i64) -> bool {
        self.db
            .query_row(
                "select suspended_at is not null from accounts where id = ?1",
                [account],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
    }

    pub fn set_account_suspended(&self, account: i64, suspended: bool, now: u64) -> Result<()> {
        self.db.execute(
            "update accounts set suspended_at = ?2 where id = ?1",
            params![account, suspended.then_some(now as i64)],
        )?;
        if suspended {
            self.revoke_account_sessions(account)?;
        }
        Ok(())
    }

    pub fn account_project_limit(&self, account: i64, default_limit: usize) -> usize {
        self.db
            .query_row(
                "select max_projects_override from accounts where id = ?1",
                [account],
                |r| r.get::<_, Option<i64>>(0),
            )
            .ok()
            .flatten()
            .map(|v| v.max(0) as usize)
            .unwrap_or(default_limit)
    }

    pub fn set_account_project_limit(&self, account: i64, limit: Option<usize>) -> Result<()> {
        self.db.execute(
            "update accounts set max_projects_override = ?2 where id = ?1",
            params![account, limit.map(|v| v as i64)],
        )?;
        Ok(())
    }

    pub fn log_admin_action(&self, admin_email: &str, action: &str, target: &str, detail: &str, now: u64) -> Result<()> {
        self.db.execute(
            "insert into admin_audit (admin_email, action, target, detail, created_at) values (?1, ?2, ?3, ?4, ?5)",
            params![admin_email, action, target, detail, now as i64],
        )?;
        Ok(())
    }

    pub fn admin_audit_log(&self, limit: usize) -> Result<Vec<AdminAuditRow>> {
        let mut st = self.db.prepare(
            "select id, admin_email, action, target, detail, created_at from admin_audit order by id desc limit ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| {
            Ok(AdminAuditRow {
                id: r.get(0)?,
                admin_email: r.get(1)?,
                action: r.get(2)?,
                target: r.get(3)?,
                detail: r.get(4)?,
                created_at: r.get::<_, i64>(5)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn admin_hourly_traffic(&self, now: u64, hours: u64) -> Result<Vec<(u64, u64, u64)>> {
        let cur = now / 3600;
        let start = cur.saturating_sub(hours.saturating_sub(1));
        let mut st = self.db.prepare(
            "select hour, coalesce(sum(requests),0), coalesce(sum(errors),0) from request_hours where hour >= ?1 group by hour order by hour asc",
        )?;
        let mut map = std::collections::HashMap::new();
        for row in st.query_map([start as i64], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64))
        })? {
            let (h, reqs, errs) = row?;
            map.insert(h, (reqs, errs));
        }
        Ok((start..=cur)
            .map(|h| {
                let (r, e) = map.get(&h).copied().unwrap_or((0, 0));
                (h, r, e)
            })
            .collect())
    }

    pub fn admin_mcp_grants(&self, now: u64) -> Result<Vec<AdminMcpGrant>> {
        let mut out = Vec::new();
        let mut st1 = self.db.prepare(
            "select t.id, t.client_name, coalesce(a.email,''), coalesce(o.name,''), t.writable, t.access_expires_at
             from oauth_tokens t
             left join accounts a on a.id = t.account
             left join organizations o on o.id = t.org
             where t.access_expires_at > ?1 or (t.refresh_expires_at is not null and t.refresh_expires_at > ?1)
             order by t.id desc",
        )?;
        for r in st1.query_map([now as i64], |r| {
            Ok(AdminMcpGrant {
                kind: "oauth",
                id: r.get(0)?,
                client_name: r.get(1)?,
                account_email: r.get(2)?,
                org_name: r.get(3)?,
                writable: r.get::<_, i64>(4)? != 0,
                expires_at: r.get::<_, i64>(5)? as u64,
            })
        })? {
            out.push(r?);
        }
        let mut st2 = self.db.prepare(
            "select m.id, m.name, coalesce(a.email,''), coalesce(o.name,''), m.writable, m.expires_at
             from mcp_access m
             left join accounts a on a.id = m.account
             left join organizations o on o.id = m.org
             where m.expires_at > ?1
             order by m.id desc",
        )?;
        for r in st2.query_map([now as i64], |r| {
            Ok(AdminMcpGrant {
                kind: "bearer",
                id: r.get(0)?,
                client_name: r.get(1)?,
                account_email: r.get(2)?,
                org_name: r.get(3)?,
                writable: r.get::<_, i64>(4)? != 0,
                expires_at: r.get::<_, i64>(5)? as u64,
            })
        })? {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn admin_revoke_mcp_grant(&self, kind: &str, id: i64) -> Result<()> {
        match kind {
            "oauth" => {
                self.db.execute("delete from oauth_tokens where id = ?1", [id])?;
            }
            "bearer" => {
                self.db.execute("delete from mcp_access where id = ?1", [id])?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn set_project_plan(&self, reference: &str, plan: &str) -> Result<bool> {
        Ok(self.db.execute(
            "update projects set plan = ?1 where ref = ?2 and state <> 'deleted'",
            params![plan, reference],
        )? == 1)
    }

    pub fn admin_account_detail(
        &self,
        id: i64,
        now: u64,
    ) -> Result<Option<(AdminAccount, Vec<(i64, String, String)>, Vec<Project>)>> {
        let Some(account) = self.admin_accounts(now)?.into_iter().find(|a| a.id == id) else {
            return Ok(None);
        };
        let mut orgs = Vec::new();
        {
            let mut st = self.db.prepare(
                "select o.id, o.name, 'owner' from organizations o where o.owner = ?1
                 union all
                 select o.id, o.name, m.role from org_members m join organizations o on o.id = m.org where m.account = ?1
                 order by 1 asc",
            )?;
            for r in st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
                orgs.push(r?);
            }
        }
        let mut projects = Vec::new();
        {
            let mut st = self.db.prepare(&format!(
                "select {COLS} from projects where owner_account = ?1 and state <> 'deleted' order by id desc"
            ))?;
            for r in st.query_map([id], row)? {
                projects.push(finish(r?)?);
            }
        }
        Ok(Some((account, orgs, projects)))
    }

    pub fn admin_audit_filtered(&self, prefix: &str, limit: usize) -> Result<Vec<AdminAuditRow>> {
        let pat = format!("{prefix}%");
        let mut st = self.db.prepare(
            "select id, admin_email, action, target, detail, created_at from admin_audit
             where (?1 = '' or action like ?2)
             order by id desc limit ?3",
        )?;
        let rows = st.query_map(params![prefix, pat, limit as i64], |r| {
            Ok(AdminAuditRow {
                id: r.get(0)?,
                admin_email: r.get(1)?,
                action: r.get(2)?,
                target: r.get(3)?,
                detail: r.get(4)?,
                created_at: r.get::<_, i64>(5)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Execute a strictly read-only SQLite query against the control-plane registry.
    pub fn admin_readonly_sql(&self, sql: &str, max_rows: usize) -> Result<(Vec<String>, Vec<Vec<String>>, bool)> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            anyhow::bail!("Enter a SQL query.");
        }
        if trimmed.contains(';') {
            anyhow::bail!("Only a single read-only statement is allowed.");
        }
        let mut st = self.db.prepare(trimmed)?;
        if !st.readonly() {
            anyhow::bail!("Read-only queries only (SELECT / PRAGMA / EXPLAIN / WITH).");
        }
        let cols: Vec<String> = st.column_names().into_iter().map(String::from).collect();
        let col_count = cols.len();
        let mut out = Vec::new();
        let mut truncated = false;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if out.len() >= max_rows {
                truncated = true;
                break;
            }
            let mut vals = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let s = match r.get_ref(i)? {
                    rusqlite::types::ValueRef::Null => "NULL".to_string(),
                    rusqlite::types::ValueRef::Integer(n) => n.to_string(),
                    rusqlite::types::ValueRef::Real(f) => format!("{f:.4}"),
                    rusqlite::types::ValueRef::Text(b) => String::from_utf8_lossy(b).into_owned(),
                    rusqlite::types::ValueRef::Blob(b) => format!("<{} bytes>", b.len()),
                };
                vals.push(s);
            }
            out.push(vals);
        }
        Ok((cols, out, truncated))
    }

    pub fn admin_summary(&self, now: u64) -> Result<AdminSummary> {
        let total_accounts: i64 = self.db.query_row("select count(*) from accounts", [], |r| r.get(0))?;
        let verified_accounts: i64 = self.db.query_row(
            "select count(*) from accounts where verified_at is not null",
            [],
            |r| r.get(0),
        )?;
        let total_orgs: i64 = self.db.query_row("select count(*) from organizations", [], |r| r.get(0))?;
        let active_sessions: i64 = self.db.query_row(
            "select count(*) from sessions where expires_at > ?1",
            [now as i64],
            |r| r.get(0),
        )?;
        let mut st = self
            .db
            .prepare("select state, count(*) from projects where state <> 'deleted' group by state")?;
        let mut awake = 0u64;
        let mut asleep = 0u64;
        let mut paused = 0u64;
        let mut failed = 0u64;
        let mut total_projects = 0u64;
        for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))? {
            let (s, n) = row?;
            total_projects += n;
            match s.as_str() {
                "awake" | "creating" => awake += n,
                "asleep" => asleep += n,
                "paused" => paused += n,
                "failed" => failed += n,
                _ => {}
            }
        }
        let h24 = (now / 3600).saturating_sub(24) as i64;
        let h7d = (now / 3600).saturating_sub(168) as i64;
        let (req_24h, err_24h): (i64, i64) = self.db.query_row(
            "select coalesce(sum(requests),0), coalesce(sum(errors),0) from request_hours where hour >= ?1",
            [h24],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (req_7d, err_7d): (i64, i64) = self.db.query_row(
            "select coalesce(sum(requests),0), coalesce(sum(errors),0) from request_hours where hour >= ?1",
            [h7d],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(AdminSummary {
            total_accounts: total_accounts as u64,
            verified_accounts: verified_accounts as u64,
            total_orgs: total_orgs as u64,
            total_projects,
            awake,
            asleep,
            paused,
            failed,
            active_sessions: active_sessions as u64,
            req_24h: req_24h as u64,
            err_24h: err_24h as u64,
            req_7d: req_7d as u64,
            err_7d: err_7d as u64,
        })
    }

    pub fn admin_accounts(&self, now: u64) -> Result<Vec<AdminAccount>> {
        let mut st = self.db.prepare(
            "select a.id, a.email, coalesce(p.name, ''), a.clerk_user_id, a.created_at, a.verified_at,
                a.suspended_at, a.max_projects_override,
                (select count(*) from organizations o where o.owner = a.id)
                  + (select count(*) from org_members m where m.account = a.id),
                (select count(*) from projects pr where pr.owner_account = a.id and pr.state <> 'deleted'),
                (select count(*) from sessions s where s.account_id = a.id and s.expires_at > ?1)
             from accounts a
             left join profiles p on p.account = a.id
             order by a.id desc",
        )?;
        let rows = st.query_map([now as i64], |r| {
            Ok(AdminAccount {
                id: r.get(0)?,
                email: r.get(1)?,
                name: r.get(2)?,
                clerk_user_id: r.get(3)?,
                created_at: r.get::<_, i64>(4)? as u64,
                verified_at: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
                suspended_at: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                max_projects_override: r.get::<_, Option<i64>>(7)?.map(|v| v.max(0) as usize),
                org_count: r.get::<_, i64>(8)? as u64,
                project_count: r.get::<_, i64>(9)? as u64,
                active_sessions: r.get::<_, i64>(10)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn admin_orgs(&self) -> Result<Vec<AdminOrg>> {
        let mut st = self.db.prepare(
            "select o.id, o.name, coalesce(a.email, ''),
                1 + (select count(*) from org_members m where m.org = o.id),
                (select count(*) from projects pr where pr.org_id = o.id and pr.state <> 'deleted')
             from organizations o
             left join accounts a on a.id = o.owner
             order by o.id desc",
        )?;
        let rows = st.query_map([], |r| {
            Ok(AdminOrg {
                id: r.get(0)?,
                name: r.get(1)?,
                owner_email: r.get(2)?,
                member_count: r.get::<_, i64>(3)? as u64,
                project_count: r.get::<_, i64>(4)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn admin_projects(&self, now: u64) -> Result<Vec<(Project, String, u64, u64)>> {
        let h24 = (now / 3600).saturating_sub(24) as i64;
        let mut st = self.db.prepare(&format!(
            "select {COLS},
                coalesce((select name from organizations where id = projects.org_id), ''),
                coalesce((select sum(requests) from request_hours where project = projects.ref and hour >= ?1), 0),
                coalesce((select sum(errors) from request_hours where project = projects.ref and hour >= ?1), 0)
             from projects where state <> 'deleted' order by id desc"
        ))?;
        let rows = st.query_map([h24], |r| {
            let p = row(r)?;
            let org_name: String = r.get(17)?;
            let reqs: i64 = r.get(18)?;
            let errs: i64 = r.get(19)?;
            Ok((p, org_name, reqs as u64, errs as u64))
        })?;
        let mut out = Vec::new();
        for item in rows {
            let (p, org_name, reqs, errs) = item?;
            out.push((finish(p)?, org_name, reqs, errs));
        }
        Ok(out)
    }

    /// The account and CSRF token of an unexpired session.
    pub fn session(&self, token_hash: &str, now: u64) -> Result<Option<(Account, String)>> {
        Ok(self
            .db
            .query_row(
                "select a.id, a.email, a.password_hash, a.created_at, a.verified_at, s.csrf from sessions s \
                 join accounts a on a.id = s.account_id where s.token_hash = ?1 and s.expires_at > ?2",
                params![token_hash, now as i64],
                |r| Ok((account_row(r)?, r.get::<_, String>(5)?)),
            )
            .optional()?)
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.db.execute("delete from sessions where token_hash = ?1", [token_hash])?;
        Ok(())
    }

    /// Ends every session of the account (its password changed).
    pub fn delete_sessions_of(&self, account: i64) -> Result<()> {
        self.db.execute("delete from sessions where account_id = ?1", [account])?;
        Ok(())
    }

    pub fn insert_token(&self, token_hash: &str, account: i64, kind: &str, expires_at: u64) -> Result<()> {
        self.db.execute(
            "insert into tokens (token_hash, account_id, kind, expires_at) values (?1, ?2, ?3, ?4)",
            params![token_hash, account, kind, expires_at as i64],
        )?;
        Ok(())
    }

    /// Uses a one-time token: its account, if it is of `kind` and unexpired. It can't be used again.
    pub fn take_token(&self, token_hash: &str, kind: &str, now: u64) -> Result<Option<i64>> {
        let got: Option<(i64, i64)> = self
            .db
            .query_row(
                "delete from tokens where token_hash = ?1 and kind = ?2 returning account_id, expires_at",
                params![token_hash, kind],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(got.filter(|(_, exp)| *exp > now as i64).map(|(a, _)| a))
    }

    /// Single-use launch code bound to the originating Cloud session and project.
    pub fn launch(&self, digest: &str, session: &str, project: &str, now: u64) -> Result<()> {
        self.db.execute(
            "insert into dashboard_access values (?1,?2,?3,?4,1)",
            params![digest, session, project, now as i64 + 60],
        )?;
        Ok(())
    }

    pub fn redeem(&self, digest: &str, project: &str, token: &str, now: u64) -> Result<bool> {
        Ok(self.db.execute(
            "update dashboard_access set digest=?3, pending=0, expires=?4+43200
             where digest=?1 and project=?2 and pending=1 and expires>?4
             and session_hash in (select token_hash from sessions where expires_at>?4)",
            params![digest, project, token, now as i64],
        )? == 1)
    }

    pub fn dashboard_owner(&self, digest: &str, project: &str, now: u64) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "select s.account_id from dashboard_access d join sessions s on s.token_hash=d.session_hash
             where d.digest=?1 and d.project=?2 and d.pending=0 and d.expires>?3 and s.expires_at>?3",
                params![digest, project, now as i64],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Dashboard sign-out ends exactly the Cloud browser session that launched this grant.
    pub fn sign_out_dashboard(&self, digest: &str, project: &str, now: u64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let session: Option<String> = tx.query_row(
            "delete from sessions where token_hash in
             (select session_hash from dashboard_access where digest=?1 and project=?2 and pending=0 and expires>?3)
             returning token_hash",
            params![digest,project,now as i64], |r| r.get(0),
        ).optional()?;
        if let Some(session) = session {
            tx.execute("delete from dashboard_access where session_hash=?1", [session])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn end_dashboard(&self, digest: &str) -> Result<()> {
        self.db.execute("delete from dashboard_access where digest=?1", [digest])?;
        Ok(())
    }

    pub fn sweep_expired(&self, now: u64) -> Result<()> {
        self.db
            .execute("delete from dashboard_access where expires<=?1", [now as i64])?;
        self.db.execute("delete from sessions where expires_at <= ?1", [now as i64])?;
        self.db.execute("delete from tokens where expires_at <= ?1", [now as i64])?;
        Ok(())
    }
}
