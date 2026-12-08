//! A run's use of people's own accounts (`gateway.accounts`, which the gateway links and keeps): the person a run acts
//! for, and the account an `account.http` action or a read acts as. An account is used only in a run that acts for
//! its own person (`act_as`); nothing else reaches it, the service key included.

use crate::actions::{Action, Rules, account_channel, payload_of};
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

    /// The accounts at `provider` a held run's approval view showed its actions acting as (`acts_as` ids), so a write
    /// goes out as the account that was approved. Empty for a run that merged without being held.
    pub async fn approved_accounts(&self, id: &str, provider: &str) -> Res<Vec<String>> {
        let run = self.run(id).await?;
        let outcome = run.outcome.unwrap_or(Value::Null);
        Ok(outcome["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["acts_as"]["provider"].as_str() == Some(provider))
            .filter_map(|a| a["acts_as"]["id"].as_str().map(String::from))
            .collect())
    }

    /// Why the run's actions with people's accounts hold it beyond its policy's rules (no person, no such account, one
    /// that needs linking again, an email outside the person's domain), and on each the account it would act as
    /// (`acts_as`), for the approval view.
    pub(crate) async fn account_problems(&self, run: &Run, rules: &Rules, actions: &mut [Value]) -> Res<Vec<String>> {
        let mut out: Vec<String> = vec![];
        let mine = |a: &Value| a["channel"].as_str().is_some_and(account_channel);
        if !actions.iter().any(mine) {
            return Ok(out);
        }
        let person = person_of(&run.act_as);
        let c = self.db().conn().await?;
        for a in actions.iter_mut().filter(|a| mine(a)) {
            let channel = a["channel"].as_str().unwrap_or_default().to_string();
            let (provider, account, recipients) = match Action::parse(&channel, &payload_of(&a["payload"])) {
                Ok(Action::Account { provider, account, .. }) => (provider, account, vec![]),
                Ok(Action::Typed(t)) => (t.provider.clone(), t.account.clone(), t.recipients.clone()),
                _ => continue,
            };
            let Some(person) = &person else {
                let why = "an account.http needs a run that acts for a person (act_as)".to_string();
                if !out.contains(&why) {
                    out.push(why);
                }
                continue;
            };
            match resolve(&c, person, &provider, account.as_deref()).await? {
                Ok(l) => {
                    if rules.accounts.review_external {
                        let domain = l.account.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase());
                        let outside: Vec<&String> =
                            recipients.iter().filter(|r| r.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()) != domain).collect();
                        if !outside.is_empty() {
                            let list: Vec<&str> = outside.iter().map(|s| s.as_str()).collect();
                            let why = format!(
                                "{channel} goes to {} outside the person's domain{}: held for a person (external_recipients)",
                                list.join(", "),
                                domain.map(|d| format!(" ({d})")).unwrap_or_default()
                            );
                            if a["problem"].is_null() {
                                a["problem"] = json!(why);
                            }
                            if !out.contains(&why) {
                                out.push(why);
                            }
                        }
                    }
                    a["acts_as"] = json!({ "id": l.id, "provider": l.provider, "account": l.account, "user_id": l.user_id });
                }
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
