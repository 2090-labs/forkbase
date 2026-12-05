//! Who may do what on a private channel, decided by the database as the person asking, like Supabase: in a
//! transaction that is always rolled back, with their role, their claims (`request.jwt.claims`) and `realtime.topic`
//! set to the channel's name,
//!
//! - **read**: a `broadcast` and a `presence` row of the topic are written (as Forkbase), then selected as the
//!   person: the rows their select policies show are what they may receive (and either lets them join);
//! - **write**: a row of each kind is inserted as the person: their insert policies decide whether they may send
//!   broadcasts and track presence.
//!
//! The service key may do everything. Nothing is kept: every row is rolled back.

use crate::Realtime;
use fb_auth::{Caller, Role};
use fb_db::tokio_postgres::error::SqlState;

/// What a person may do on one private channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Access {
    pub read_broadcast: bool,
    pub read_presence: bool,
    pub write_broadcast: bool,
    pub write_presence: bool,
}

impl Access {
    pub const ALL: Access = Access { read_broadcast: true, read_presence: true, write_broadcast: true, write_presence: true };

    pub fn can_join(&self) -> bool {
        self.read_broadcast || self.read_presence
    }
}

fn now_ms() -> i64 {
    crate::now_ms()
}

/// Sets the person and the topic on `tx`.
async fn as_person(tx: &fb_db::tokio_postgres::Transaction<'_>, caller: &Caller, topic: &str) -> Result<(), String> {
    let (role, claims) = fb_rest::role_and_claims(caller);
    let w = |e: fb_db::tokio_postgres::Error| fb_db::sql_words(&e);
    tx.batch_execute(&format!("set local role {role}")).await.map_err(w)?;
    tx.execute("select set_config('request.jwt.claims', $1, true)", &[&claims]).await.map_err(w)?;
    tx.execute("select set_config('realtime.topic', $1, true)", &[&topic]).await.map_err(w)?;
    Ok(())
}

const INSERT: &str = "insert into realtime.messages (id, topic, extension, private, inserted_at, updated_at) \
                      values ($1, $2, $3, true, $4, $4)";

/// What `caller` may do on the private channel `topic` (the name, without `realtime:`).
pub(crate) async fn authorize(rt: &Realtime, caller: &Caller, topic: &str) -> Result<Access, String> {
    if caller.role == Role::Service {
        return Ok(Access::ALL);
    }
    let db = rt.rest().db();
    let w = |e: fb_db::tokio_postgres::Error| fb_db::sql_words(&e);
    let mut c = db.conn().await.map_err(|e| e.to_string())?;
    let at = now_ms();
    // read: rows written as Forkbase (the table's owner), selected as the person
    let (read_broadcast, read_presence) = {
        let tx = c.transaction().await.map_err(w)?;
        let (b, p) = (fb_core::id("rtm_"), fb_core::id("rtm_"));
        tx.execute(INSERT, &[&b, &topic, &"broadcast", &at]).await.map_err(w)?;
        tx.execute(INSERT, &[&p, &topic, &"presence", &at]).await.map_err(w)?;
        as_person(&tx, caller, topic).await?;
        let rows = match tx.query("select id from realtime.messages where id = $1 or id = $2", &[&b, &p]).await {
            Ok(r) => r,
            Err(e) if e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE) => vec![],
            Err(e) => return Err(format!("realtime.messages' select policies: {}", w(e))),
        };
        let ids: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
        // dropping the transaction rolls it back
        (ids.contains(&b), ids.contains(&p))
    };
    let mut write = [false, false];
    for (i, ext) in ["broadcast", "presence"].into_iter().enumerate() {
        let tx = c.transaction().await.map_err(w)?;
        as_person(&tx, caller, topic).await?;
        write[i] = match tx.execute(INSERT, &[&fb_core::id("rtm_"), &topic, &ext, &at]).await {
            Ok(_) => true,
            Err(e) if e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE) => false,
            Err(e) => return Err(format!("realtime.messages' insert policies: {}", w(e))),
        };
    }
    Ok(Access { read_broadcast, read_presence, write_broadcast: write[0], write_presence: write[1] })
}

/// Whether `caller` may send a broadcast to the private channel `topic`.
pub(crate) async fn may_send(rt: &Realtime, caller: &Caller, topic: &str) -> Result<bool, String> {
    if caller.role == Role::Service {
        return Ok(true);
    }
    let w = |e: fb_db::tokio_postgres::Error| fb_db::sql_words(&e);
    let mut c = rt.rest().db().conn().await.map_err(|e| e.to_string())?;
    let tx = c.transaction().await.map_err(w)?;
    as_person(&tx, caller, topic).await?;
    match tx.execute(INSERT, &[&fb_core::id("rtm_"), &topic, &"broadcast", &now_ms()]).await {
        Ok(_) => Ok(true),
        Err(e) if e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE) => Ok(false),
        Err(e) => Err(format!("realtime.messages' insert policies: {}", w(e))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_read_lets_a_person_join() {
        let none = Access { read_broadcast: false, read_presence: false, write_broadcast: true, write_presence: true };
        assert!(!none.can_join(), "sending alone is not joining");
        assert!(Access { read_presence: true, ..none }.can_join());
        assert!(Access::ALL.can_join());
    }
}
