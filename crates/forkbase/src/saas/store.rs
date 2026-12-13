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
pub use organizations::Org;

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

    pub fn insert_session(&self, token_hash: &str, account: i64, csrf: &str, now: u64, ttl: u64) -> Result<()> {
        self.db.execute(
            "insert into sessions (token_hash, account_id, csrf, created_at, expires_at) values (?1, ?2, ?3, ?4, ?5)",
            params![token_hash, account, csrf, now as i64, (now + ttl) as i64],
        )?;
        Ok(())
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
