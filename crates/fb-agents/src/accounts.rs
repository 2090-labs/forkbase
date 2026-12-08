//! A run's use of people's own accounts (`gateway.accounts`, which the gateway links and keeps): the person a run acts
//! for, and the account an `account.http` action or a read acts as. An account is used only in a run that acts for
//! its own person (`act_as`); nothing else reaches it, the service key included.

use crate::actions::{ACCOUNT_HTTP, Action, payload_of};
use crate::runs::Run;
use crate::{Agents, Res};
use serde_json::{Value, json};

/// The person a run acts for: its `act_as` user's id (from a person's access token, or the service key's settings).
/// Never `meta.user_id`, which whoever starts the run writes.
pub fn person_of(act_as: &Option<Value>) -> Option<String> {
    act_as
        .as_ref()
        .and_then(|a| a["settings"]["request.jwt.claim.sub"].as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// A linked account, as a run sees it: never a token.
#[derive(Debug, Clone)]
pub struct Linked {
    pub id: String,
    pub user_id: String,
    pub provider: String,
    /// Who the account is at the provider (an email, a login): what the approval view shows it acts as.
    pub account: String,
    pub status: String,
}

/// `person`'s account at `provider`: account `id` when given (theirs, there), else their only one there. Why not,
/// in words, when there is none to use.
pub async fn resolve(c: &fb_db::Conn, person: &str, provider: &str, id: Option<&str>) -> Res<Result<Linked, String>> {
    let rows = c
        .query(
            "select id, user_id, provider, account, status from gateway.accounts \
             where user_id = $1 and provider = $2 and ($3::text is null or id = $3) order by linked_at, id",
            &[&person, &provider, &id],
        )
        .await?;
    let mut list: Vec<Linked> = rows
        .iter()
        .map(|r| Linked { id: r.get(0), user_id: r.get(1), provider: r.get(2), account: r.get(3), status: r.get(4) })
        .collect();
    Ok(match (list.len(), id) {
        (0, Some(id)) => Err(format!("account {id} isn't the run's person's {provider} account")),
        (0, None) => Err(format!("the run's person has no {provider} account linked")),
        (1, _) => {
            let a = list.remove(0);
            if a.status == "ok" { Ok(a) } else { Err(format!("{provider} account {} needs linking again", a.account)) }
        }
        (n, _) => Err(format!("the run's person has {n} {provider} accounts: the action names one with account")),
    })
}

impl Agents {
    /// The person run `id` acts for.
    pub async fn run_person(&self, id: &str) -> Res<Option<String>> {
        Ok(person_of(&self.run(id).await?.act_as))
    }

    /// Why the run's `account.http` actions hold it beyond its policy's rules (no person, no such account, one that
    /// needs linking again), and on each the account it would act as (`acts_as`), for the approval view.
    pub(crate) async fn account_problems(&self, run: &Run, actions: &mut [Value]) -> Res<Vec<String>> {
        let mut out: Vec<String> = vec![];
        if !actions.iter().any(|a| a["channel"] == ACCOUNT_HTTP) {
            return Ok(out);
        }
        let person = person_of(&run.act_as);
        let c = self.db().conn().await?;
        for a in actions.iter_mut().filter(|a| a["channel"] == ACCOUNT_HTTP) {
            let Ok(Action::Account { provider, account, .. }) = Action::parse(ACCOUNT_HTTP, &payload_of(&a["payload"])) else { continue };
            let Some(person) = &person else {
                let why = "an account.http needs a run that acts for a person (act_as)".to_string();
                if !out.contains(&why) {
                    out.push(why);
                }
                continue;
            };
            match resolve(&c, person, &provider, account.as_deref()).await? {
                Ok(l) => a["acts_as"] = json!({ "id": l.id, "provider": l.provider, "account": l.account, "user_id": l.user_id }),
                Err(why) => {
                    if a["problem"].is_null() {
                        a["problem"] = json!(why);
                    }
                    if !out.contains(&why) {
                        out.push(why);
                    }
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_acts_for_its_act_as_person_only() {
        assert_eq!(person_of(&Some(json!({ "role": "authenticated", "settings": { "request.jwt.claim.sub": "u1" } }))), Some("u1".into()));
        assert_eq!(person_of(&Some(json!({ "role": "authenticated", "settings": {} }))), None);
        assert_eq!(person_of(&Some(json!({ "settings": { "request.jwt.claim.sub": "" } }))), None);
        assert_eq!(person_of(&None), None);
    }
}
