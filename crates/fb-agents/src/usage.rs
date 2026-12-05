//! What runs and agents spent on models: running totals in `gateway.usage` per run (or `agent:<id>` for calls made
//! with an agent's own token) and UTC day. The model gateway (`/llm/v1`) adds to them after each call; a run's own
//! calls made elsewhere come in by `POST /runs/:id/usage`. Budgets (`[forkbase]` `max_cost_usd`, `max_tokens`,
//! `agent_daily_cost_usd`) are checked against them; the ledger's `llm` entries hold each call.

use crate::{Agents, Res};
use serde_json::{Value, json};

/// Spend: a call's, or a total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spend {
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// Micro-dollars.
    pub cost_micros: i64,
    /// Calls whose usage wasn't reported.
    pub unmetered: i64,
    /// Calls whose model has no price.
    pub unpriced: i64,
}

impl Spend {
    pub fn tokens(&self) -> i64 {
        self.input_tokens + self.output_tokens
    }

    /// As the run's JSON shows it: `{calls, input_tokens, output_tokens, cost_usd, unmetered, unpriced}`.
    pub fn json(&self) -> Value {
        json!({
            "calls": self.calls,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cost_usd": usd(self.cost_micros),
            "unmetered": self.unmetered,
            "unpriced": self.unpriced,
        })
    }
}

/// Micro-dollars as dollars.
pub fn usd(micros: i64) -> f64 {
    micros as f64 / 1e6
}

/// Dollars as micro-dollars (rounded).
pub fn micros(usd: f64) -> i64 {
    (usd * 1e6).round() as i64
}

/// A dollar amount for a sentence: `$0.02`, `$0.0031`, `$12.40`.
pub fn dollars(micros: i64) -> String {
    let d = usd(micros);
    if d != 0.0 && d.abs() < 0.01 { format!("${d:.4}") } else { format!("${d:.2}") }
}

/// The UTC day (`YYYY-MM-DD`) of a Unix time in milliseconds.
pub fn day_of(ms: i64) -> String {
    // days since 1970-01-01 to a civil date (Howard Hinnant's algorithm)
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// A model's price, in micro-dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    pub input: i64,
    pub output: i64,
    /// Input read from the provider's cache; None: the input price.
    pub cached_input: Option<i64>,
}

impl Price {
    /// What a call costs, in micro-dollars: `input` uncached input tokens (cache writes count as input), `output`,
    /// and `cached` input tokens read from the cache.
    pub fn cost(&self, input: i64, output: i64, cached: i64) -> i64 {
        let per = |n: i64, p: i64| (n as i128 * p as i128 / 1_000_000) as i64;
        per(input, self.input) + per(output, self.output) + per(cached, self.cached_input.unwrap_or(self.input))
    }
}

const SUMS: &str = "coalesce(sum(calls), 0)::bigint, coalesce(sum(input_tokens), 0)::bigint, \
                    coalesce(sum(output_tokens), 0)::bigint, coalesce(sum(cost_micros), 0)::bigint, \
                    coalesce(sum(unmetered), 0)::bigint, coalesce(sum(unpriced), 0)::bigint";

fn spend_of(r: &tokio_postgres::Row) -> Spend {
    Spend {
        calls: r.get(0),
        input_tokens: r.get(1),
        output_tokens: r.get(2),
        cost_micros: r.get(3),
        unmetered: r.get(4),
        unpriced: r.get(5),
    }
}

/// Who a model call through `/llm/v1` bills: a run (its token) or an agent with no run (its own token).
#[derive(Debug, Clone)]
pub struct Spender {
    /// The run, for a run's token.
    pub run: Option<String>,
    pub agent_id: Option<String>,
    pub agent: Option<String>,
    /// The policy's `[forkbase]` rules (the run's policy, or the agent's, or the default).
    pub rules: crate::actions::Rules,
    /// The policy those rules are from.
    pub policy: String,
    /// As the ledger names it: `run:<id>` or `agent:<name>`.
    pub actor: String,
}

impl Spender {
    /// Who a guardrail's finding is about.
    pub fn hit_ctx(&self) -> crate::guardrails::HitCtx {
        crate::guardrails::HitCtx {
            run: self.run.clone(),
            agent_id: self.agent_id.clone(),
            agent: self.agent.clone(),
            policy: Some(self.policy.clone()),
            actor: self.actor.clone(),
        }
    }
    /// The ledger the call's entry goes to: the run's, or `agent:<name>` for an agent's own token.
    pub fn ledger(&self) -> String {
        match (&self.run, &self.agent) {
            (Some(r), _) => r.clone(),
            (None, Some(a)) => format!("agent:{a}"),
            _ => "agent:unknown".into(),
        }
    }
}

impl Agents {
    /// The `[forkbase]` rules of a policy (the default one when none is named).
    pub fn forkbase_rules_for(&self, policy: Option<&str>) -> crate::actions::Rules {
        crate::policies::forkbase_rules(self.cfg(), policy.unwrap_or(&self.cfg().default_policy))
    }

    /// Who a model call with `token` bills: a run's `fbr_` token while the run is open, or an agent's `fba_` token
    /// unless its policy has `require_run`. Anything else is refused.
    pub async fn spender(&self, token: &str) -> Res<Spender> {
        use axum::http::StatusCode;
        let c = self.db().conn().await?;
        if token.starts_with("fbr_") {
            let rows = c
                .query("select id, agent_id, status, policy from agents.runs where token_hash = $1", &[&fb_core::sha256_hex(token)])
                .await?;
            let r = rows.first().ok_or_else(|| crate::Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "the run token is not valid"))?;
            let (id, agent_id, status, policy): (String, Option<String>, String, Option<String>) = (r.get(0), r.get(1), r.get(2), r.get(3));
            if status != crate::runs::status::OPEN {
                return Err(crate::Fail::new(StatusCode::CONFLICT, "run_not_open", format!("run {id} is {status}: models are called while a run is open")));
            }
            let agent = match &agent_id {
                Some(a) => c.query("select name from agents.agents where id = $1", &[a]).await?.first().map(|r| r.get::<_, String>(0)),
                None => None,
            };
            let policy = policy.unwrap_or_else(|| self.cfg().default_policy.clone());
            let rules = self.forkbase_rules_for(Some(&policy));
            rules.usable()?;
            return Ok(Spender { rules, policy, actor: format!("run:{id}"), run: Some(id), agent_id, agent });
        }
        if token.starts_with("fba_") {
            let rows = c
                .query("select id, name, policy from agents.agents where token_hash = $1 and not disabled", &[&fb_core::sha256_hex(token)])
                .await?;
            let r = rows.first().ok_or_else(|| crate::Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", "the agent token is not valid"))?;
            let (id, name, policy): (String, String, Option<String>) = (r.get(0), r.get(1), r.get(2));
            let rules = self.forkbase_rules_for(policy.as_deref());
            rules.usable()?;
            if rules.require_run {
                return Err(crate::Fail::new(
                    StatusCode::FORBIDDEN,
                    "run_required",
                    format!("agent {name}'s policy has require_run: call models with a run's token"),
                ));
            }
            let policy = policy.unwrap_or_else(|| self.cfg().default_policy.clone());
            return Ok(Spender { run: None, agent_id: Some(id), actor: format!("agent:{name}"), agent: Some(name), rules, policy });
        }
        Err(crate::Fail::forbidden("the model gateway takes a run's token (fbr_) or an agent's token (fba_)"))
    }

    /// What a run spent on models.
    pub async fn run_spend(&self, run: &str) -> Res<Spend> {
        let c = self.db().conn().await?;
        let r = c.query_one(&format!("select {SUMS} from gateway.usage where run_id = $1"), &[&run]).await?;
        Ok(spend_of(&r))
    }

    /// A model's price from the price table (`gateway.prices`), by its name (`claude-sonnet-5-5`).
    pub async fn price_of(&self, model: &str) -> Res<Option<Price>> {
        let c = self.db().conn().await?;
        let rows = c
            .query("select input_micros, output_micros, cached_input_micros from gateway.prices where model = $1", &[&model])
            .await?;
        Ok(rows.first().map(|r| Price { input: r.get(0), output: r.get(1), cached_input: r.get(2) }))
    }

    /// What an agent spent on models in a UTC day: its runs' calls and its own token's.
    pub async fn agent_day_spend(&self, agent_id: &str, day: &str) -> Res<Spend> {
        let c = self.db().conn().await?;
        let r = c
            .query_one(&format!("select {SUMS} from gateway.usage where agent_id = $1 and day = $2"), &[&agent_id, &day])
            .await?;
        Ok(spend_of(&r))
    }

    /// `GET /spend?days=N`: what each agent spent on models a UTC day at a time over the last `days` days (today
    /// included), beside its policy's budgets. Calls billed to no agent (the service key's runs) are `unattributed`.
    pub async fn spend_by_agent(&self, days: i64) -> Res<Value> {
        let days = days.clamp(1, 90);
        let now = crate::now_ms();
        let list: Vec<String> = (0..days).rev().map(|i| day_of(now - i * 86_400_000)).collect();
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select agent_id, day, coalesce(sum(calls), 0)::bigint, coalesce(sum(input_tokens + output_tokens), 0)::bigint, \
                 coalesce(sum(cost_micros), 0)::bigint from gateway.usage where day >= $1 group by agent_id, day",
                &[&list[0]],
            )
            .await?;
        let agents = c.query("select id, name, policy, disabled from agents.agents order by name", &[]).await?;
        drop(c);
        // (agent, day) -> (calls, tokens, micros)
        let mut by: std::collections::HashMap<(Option<String>, String), (i64, i64, i64)> = Default::default();
        for r in &rows {
            by.insert((r.get(0), r.get(1)), (r.get(2), r.get(3), r.get(4)));
        }
        let series = |agent: Option<&str>| -> (Vec<f64>, i64, i64, i64) {
            let (mut per, mut calls, mut tokens, mut micros) = (vec![], 0, 0, 0);
            for d in &list {
                let (c, t, m) = by.get(&(agent.map(String::from), d.clone())).copied().unwrap_or_default();
                per.push(usd(m));
                (calls, tokens, micros) = (calls + c, tokens + t, micros + m);
            }
            (per, calls, tokens, micros)
        };
        let today = list.last().cloned().unwrap_or_default();
        let mut out = vec![];
        for a in &agents {
            let (id, name, policy, disabled): (String, String, Option<String>, bool) = (a.get(0), a.get(1), a.get(2), a.get(3));
            let (per, calls, tokens, micros) = series(Some(&id));
            let (_, _, today_micros) = by.get(&(Some(id.clone()), today.clone())).copied().unwrap_or_default();
            let rules = self.forkbase_rules_for(policy.as_deref());
            out.push(json!({
                "id": id, "name": name, "policy": policy.unwrap_or_else(|| self.cfg().default_policy.clone()), "disabled": disabled,
                "calls": calls, "tokens": tokens, "cost_usd": usd(micros), "today_usd": usd(today_micros), "per_day": per,
                "budget": {
                    "daily_usd": rules.agent_daily_cost_usd, "run_usd": rules.max_cost_usd, "run_tokens": rules.max_tokens,
                    "over_budget": format!("{:?}", rules.over_budget).to_lowercase(),
                },
            }));
        }
        let (per, calls, tokens, micros) = series(None);
        Ok(json!({
            "days": list, "agents": out,
            "unattributed": { "calls": calls, "tokens": tokens, "cost_usd": usd(micros), "per_day": per },
        }))
    }

    /// Adds a call's spend to its run's (or, with no run, its agent's) total for today.
    pub async fn add_spend(&self, run: Option<&str>, agent: Option<&str>, s: &Spend) -> Res<()> {
        let scope = match (run, agent) {
            (Some(r), _) => r.to_string(),
            (None, Some(a)) => format!("agent:{a}"),
            (None, None) => return Ok(()),
        };
        let now = crate::now_ms();
        let day = day_of(now);
        let c = self.db().conn().await?;
        c.execute(
            "insert into gateway.usage (scope, day, run_id, agent_id, calls, input_tokens, output_tokens, cost_micros, \
             unmetered, unpriced, updated_at) values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             on conflict (scope, day) do update set calls = gateway.usage.calls + excluded.calls, \
             input_tokens = gateway.usage.input_tokens + excluded.input_tokens, \
             output_tokens = gateway.usage.output_tokens + excluded.output_tokens, \
             cost_micros = gateway.usage.cost_micros + excluded.cost_micros, \
             unmetered = gateway.usage.unmetered + excluded.unmetered, \
             unpriced = gateway.usage.unpriced + excluded.unpriced, updated_at = excluded.updated_at",
            &[
                &scope,
                &day,
                &run,
                &agent,
                &s.calls,
                &s.input_tokens,
                &s.output_tokens,
                &s.cost_micros,
                &s.unmetered,
                &s.unpriced,
                &now,
            ],
        )
        .await?;
        Ok(())
    }

    /// Why a run that spent `s` is over its policy's budget, if it is: `spent $0.02 of $0.01`.
    pub fn over_budget(rules: &crate::actions::Rules, s: &Spend) -> Option<String> {
        if let Some(max) = rules.max_cost_usd
            && s.cost_micros > micros(max)
        {
            return Some(format!("spent {} of {} on models", dollars(s.cost_micros), dollars(micros(max))));
        }
        if let Some(max) = rules.max_tokens
            && s.tokens() > max
        {
            return Some(format!("used {} of {} model tokens", s.tokens(), max));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_utc_dates() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(day_of(951_782_400_000), "2000-02-29");
        assert_eq!(day_of(1_796_256_000_000 - 1), "2026-12-02");
        assert_eq!(day_of(1_796_256_000_000), "2026-12-03");
    }

    #[test]
    fn amounts_read_well() {
        assert_eq!(dollars(20_000), "$0.02");
        assert_eq!(dollars(3_100), "$0.0031");
        assert_eq!(dollars(12_400_000), "$12.40");
        assert_eq!(micros(0.01), 10_000);
        let r = crate::actions::Rules { max_cost_usd: Some(0.01), ..Default::default() };
        let s = Spend { cost_micros: 20_000, ..Default::default() };
        assert_eq!(Agents::over_budget(&r, &s).as_deref(), Some("spent $0.02 of $0.01 on models"));
        assert_eq!(Agents::over_budget(&r, &Spend { cost_micros: 10_000, ..Default::default() }), None);
        // $3 in, $15 out, $0.30 cached, per million
        let p = Price { input: 3_000_000, output: 15_000_000, cached_input: Some(300_000) };
        assert_eq!(p.cost(1_000, 500, 10_000), 3_000 + 7_500 + 3_000);
        assert_eq!(Price { cached_input: None, ..p }.cost(0, 0, 1_000), 3_000);
    }
}
