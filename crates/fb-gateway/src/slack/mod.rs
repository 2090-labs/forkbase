//! The Slack app: held runs posted to an approvals channel with Approve and Reject, which act as the team member the
//! clicking Slack account is linked to.
//!
//! - **Setup:** each install makes its own app from `GET /gateway/v1/slack/manifest` (Socket Mode: no public URL),
//!   and puts its bot token (`bot_token`), app-level token (`app_token`, `connections:write`) and channel
//!   (`approvals_channel`) in a `slack` connection.
//! - **Posting:** a worker posts every held run once (claimed in `gateway.slack_messages`, so one server posts it)
//!   and, once the run is decided anywhere (here, the dashboard, an approval link) or expires, replaces the message
//!   with who decided and when, without buttons.
//! - **Who clicks:** a Slack account is linked to a member once, by a one-time code the member makes in the dashboard
//!   (`POST /gateway/v1/slack/link`). Only accounts of the app's own workspace, not guests, and only operators and
//!   admins decide. Approve and Reject go through the same code as the dashboard, `decided_by` the member's email.
//! - **Socket Mode:** each server keeps a connection; an envelope is handled once (`gateway.slack_seen`).

pub(crate) mod blocks;
mod socket;

use crate::connections::Conn;
use crate::{Gateway, now_ms};
use fb_agents::{Fail, Res, Who};
use serde_json::{Value, json};
use sha2::Digest;
use std::time::Duration;

pub(crate) use socket::start as start_socket;

/// How long a link code is good for.
const CODE_TTL_MS: i64 = 15 * 60 * 1000;
/// How long a handled envelope id is kept.
const SEEN_MS: i64 = 10 * 60 * 1000;

/// The connection that holds the app, and its approvals channel.
#[derive(Clone)]
pub(crate) struct App {
    pub conn: Conn,
    pub channel: String,
}

impl App {
    fn bot(&self) -> &str {
        self.conn.secret_str("bot_token").unwrap_or_default()
    }
    pub fn app_token(&self) -> Option<&str> {
        self.conn.secret_str("app_token").filter(|t| !t.is_empty())
    }
}

fn sha(s: &str) -> String {
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
}

/// A link code: `FB-` and two groups of four letters and digits people can read out (no 0/O, 1/I).
fn new_code() -> String {
    const ABC: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let raw = hex::decode(fb_core::token("")).unwrap_or_default();
    let pick: Vec<char> = raw.iter().map(|b| ABC[*b as usize % ABC.len()] as char).take(8).collect();
    format!("FB-{}-{}", pick[..4].iter().collect::<String>(), pick[4..].iter().collect::<String>())
}

/// A code as typed: spaces and case aside.
fn normal_code(s: &str) -> String {
    s.trim().to_ascii_uppercase().replace(' ', "")
}

impl Gateway {
    /// The Slack app, when a `slack` connection has an approvals channel (the first such, by name).
    pub(crate) async fn slack_app(&self) -> Res<Option<App>> {
        let c = self.db().conn().await?;
        let rows = c
            .query("select name from gateway.connections where kind = 'slack' and meta like '%\"approvals_channel\"%' order by name limit 1", &[])
            .await?;
        let Some(name) = rows.first().map(|r| r.get::<_, String>(0)) else { return Ok(None) };
        let Some(conn) = self.connections().get(&name).await? else { return Ok(None) };
        let Some(channel) = conn.meta_str("approvals_channel").filter(|c| !c.is_empty()).map(String::from) else { return Ok(None) };
        Ok(Some(App { conn, channel }))
    }

    /// Calls Slack's Web API method `method` with `token`: a JSON body, or (`query`) form fields in the URL for the
    /// methods that read. Its answer when `ok`, else Slack's error.
    pub(crate) async fn slack_call(&self, conn: &Conn, token: &str, method: &str, body: Option<&Value>, query: &[(&str, &str)]) -> Result<Value, String> {
        let base = conn.base().ok_or("the slack connection has no base URL")?;
        let mut u = crate::net::base_url(&format!("{base}/{method}"))?;
        if !query.is_empty() {
            u.query_pairs_mut().extend_pairs(query);
        }
        let client = crate::net::client_for(&u, self.connections().allow_private(conn), Duration::from_secs(15)).await?;
        let mut req = client.post(u).bearer_auth(token);
        if let Some(b) = body {
            req = req.json(b);
        }
        let res = req.send().await.map_err(|e| crate::connections::net_words(&e))?;
        let status = res.status();
        let v: Value = res.json().await.map_err(|_| format!("Slack answered {status}, not JSON"))?;
        if v["ok"] == true { Ok(v) } else { Err(format!("Slack says {}", v["error"].as_str().unwrap_or("not ok"))) }
    }

    async fn bot(&self, app: &App, method: &str, body: &Value) -> Result<Value, String> {
        self.slack_call(&app.conn, app.bot(), method, Some(body), &[]).await
    }

    /// Records a Slack call on a run's ledger as `notify.slack`.
    fn ledger_slack(&self, run: &str, ok: bool, summary: String, detail: Value) {
        self.observe().record(run, "notify.slack", ok, None, None, summary, detail);
    }

    /// One pass of the posting worker: post the held runs not posted yet, finish the messages of decided runs, and
    /// forget old envelopes and codes.
    pub(crate) async fn slack_tick(&self) -> Res<()> {
        let Some(app) = self.slack_app().await? else { return Ok(()) };
        let c = self.db().conn().await?;
        let held = c
            .query(
                "select r.id from agents.runs r where r.status = 'held' and not exists \
                 (select 1 from gateway.slack_messages m where m.run_id = r.id) order by r.updated_at limit 20",
                &[],
            )
            .await?;
        let now = now_ms();
        for r in &held {
            let id: String = r.get(0);
            // claimed first: of several servers, one posts it
            let n = c
                .execute(
                    "insert into gateway.slack_messages (run_id, connection, channel, status, created_at, updated_at) \
                     values ($1, $2, $3, 'posting', $4, $4) on conflict (run_id) do nothing",
                    &[&id, &app.conn.name, &app.channel, &now],
                )
                .await?;
            if n == 1 {
                self.post_held(&app, &id).await;
            }
        }
        // messages whose run was decided: claimed (posted -> updating), then replaced
        let done = c
            .query(
                "select m.run_id, m.channel, m.ts from gateway.slack_messages m join agents.runs r on r.id = m.run_id \
                 where m.status = 'posted' and r.status not in ('held', 'merging') limit 20",
                &[],
            )
            .await?;
        for r in &done {
            let (id, channel, ts): (String, String, Option<String>) = (r.get(0), r.get(1), r.get(2));
            let claimed = c
                .execute("update gateway.slack_messages set status = 'updating', updated_at = $2 where run_id = $1 and status = 'posted'", &[&id, &now])
                .await?;
            if claimed == 1 {
                self.finish_message(&app, &id, &channel, ts.as_deref()).await;
            }
        }
        let _ = c.execute("delete from gateway.slack_seen where at < $1", &[&(now - SEEN_MS)]).await;
        let _ = c.execute("delete from gateway.slack_codes where expires_at < $1", &[&now]).await;
        Ok(())
    }

    /// What a run's message shows.
    async fn held_view(&self, app: &App, id: &str) -> Res<blocks::Held> {
        let agents = self.agents().ok_or_else(|| Fail::conflict("no_agents", "agents are off"))?;
        let run = agents.run_for(&Who::Service, id).await?;
        let c = self.db().conn().await?;
        let agent = match &run.agent_id {
            Some(a) => c.query("select name from agents.agents where id = $1", &[a]).await?.first().map(|r| r.get::<_, String>(0)),
            None => None,
        }
        .unwrap_or_else(|| "service".into());
        let outcome = run.outcome.clone().unwrap_or(Value::Null);
        let reasons = match &outcome["reasons"] {
            Value::String(s) => s.clone(),
            Value::Null => "its merge policy asks for a person".into(),
            v => v.to_string(),
        };
        let (mut tables, mut total) = (vec![], 0);
        if run.status == "held"
            && let Ok(s) = agents.changes(&Who::Service, id, 0, Some("summary")).await
        {
            total = s["total"].as_i64().unwrap_or(0);
            for t in s["summary"].as_array().into_iter().flatten() {
                let n = |k: &str| t[k].as_i64().unwrap_or(0);
                tables.push((t["table"].as_str().unwrap_or("?").to_string(), n("inserted"), n("updated"), n("deleted")));
            }
        }
        let actions = outcome["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| {
                let ch = a["channel"].as_str().unwrap_or("?").to_string();
                let s = a["summary"].as_str().map(String::from).unwrap_or_else(|| a["payload"].to_string());
                (ch, s)
            })
            .collect();
        let cost_usd = agents.run_spend(id).await.ok().map(|s| s.cost_micros as f64 / 1e6);
        Ok(blocks::Held {
            run: id.to_string(),
            intent: run.intent.clone(),
            agent,
            policy: run.policy.clone(),
            reasons,
            tables,
            total,
            actions,
            cost_usd,
            link: format!("{}/dashboard/agents/approvals/?id={id}", agents.external_url().trim_end_matches('/')),
            buttons: app.app_token().is_some(),
        })
    }

    async fn post_held(&self, app: &App, id: &str) {
        let out = async {
            let h = self.held_view(app, id).await.map_err(|e| e.message)?;
            let (text, b) = blocks::held(&h);
            self.bot(app, "chat.postMessage", &json!({ "channel": app.channel, "text": text, "blocks": b, "unfurl_links": false })).await
        }
        .await;
        let now = now_ms();
        let Ok(c) = self.db().conn().await else { return };
        match out {
            Ok(v) => {
                let (channel, ts) = (v["channel"].as_str().unwrap_or(&app.channel).to_string(), v["ts"].as_str().unwrap_or_default().to_string());
                let _ = c
                    .execute(
                        "update gateway.slack_messages set status = 'posted', channel = $2, ts = $3, updated_at = $4 where run_id = $1",
                        &[&id, &channel, &ts, &now],
                    )
                    .await;
                self.ledger_slack(id, true, format!("Posted to Slack ({channel}) for approval"), json!({ "channel": channel, "ts": ts }));
            }
            Err(e) => {
                tracing::warn!(run = %id, "posting a held run to Slack: {e}");
                let _ = c
                    .execute("update gateway.slack_messages set status = 'failed', error = $2, updated_at = $3 where run_id = $1", &[&id, &e, &now])
                    .await;
                self.ledger_slack(id, false, format!("Posting to Slack failed: {e}"), json!({ "error": e }));
            }
        }
    }

    /// Replaces a decided run's message: who decided and when, no buttons.
    async fn finish_message(&self, app: &App, id: &str, channel: &str, ts: Option<&str>) {
        let out = async {
            let ts = ts.ok_or("the message has no ts")?;
            let agents = self.agents().ok_or("agents are off")?;
            let run = agents.run_for(&Who::Service, id).await.map_err(|e| e.message)?;
            let h = self.held_view(app, id).await.map_err(|e| e.message)?;
            let (text, b) = blocks::decided(&h, &run.status, run.decided_by.as_deref(), run.updated_at / 1000);
            self.bot(app, "chat.update", &json!({ "channel": channel, "ts": ts, "text": text, "blocks": b })).await
        }
        .await;
        let ok = out.is_ok();
        if let Err(e) = &out {
            tracing::warn!(run = %id, "updating a run's Slack message: {e}");
            self.ledger_slack(id, false, format!("Updating its Slack message failed: {e}"), json!({ "error": e }));
        }
        if let Ok(c) = self.db().conn().await {
            let _ = c
                .execute(
                    "update gateway.slack_messages set status = $2, error = $3, updated_at = $4 where run_id = $1",
                    &[&id, &(if ok { "final" } else { "failed" }), &out.err(), &now_ms()],
                )
                .await;
        }
    }

    /// `POST /gateway/v1/slack/link`: a one-time code that links the calling member's Slack account.
    pub(crate) async fn slack_link_code(&self, member_email: Option<&str>) -> Res<Value> {
        let email = member_email.ok_or_else(|| Fail::bad("a link code is a team member's: sign in to the dashboard as yourself (not with the service key)"))?;
        let c = self.db().conn().await?;
        let rows = c.query("select id, role from forkbase.members where email = $1 and not disabled", &[&email]).await?;
        let r = rows.first().ok_or_else(|| Fail::not_found(format!("no team member {email}")))?;
        let (id, role): (String, String) = (r.get(0), r.get(1));
        let code = new_code();
        let expires = now_ms() + CODE_TTL_MS;
        c.execute("delete from gateway.slack_codes where member_id = $1", &[&id]).await?;
        c.execute("insert into gateway.slack_codes (code_hash, member_id, expires_at) values ($1, $2, $3)", &[&sha(&code), &id, &expires]).await?;
        Ok(json!({ "code": code, "expires_at": expires, "role": role, "decides": role != "viewer" }))
    }

    /// `GET /gateway/v1/slack`: whether the app is set up, its channel, the linked accounts and the latest messages.
    pub(crate) async fn slack_status(&self) -> Res<Value> {
        let app = self.slack_app().await?;
        let c = self.db().conn().await?;
        let users = c
            .query(
                "select u.slack_user, u.team_id, u.linked_at, m.email, m.role, m.disabled from gateway.slack_users u \
                 left join forkbase.members m on m.id = u.member_id order by u.linked_at desc",
                &[],
            )
            .await?
            .iter()
            .map(|r| {
                json!({ "slack_user": r.get::<_, String>(0), "team_id": r.get::<_, String>(1), "linked_at": r.get::<_, i64>(2),
                        "email": r.get::<_, Option<String>>(3), "role": r.get::<_, Option<String>>(4), "disabled": r.get::<_, Option<bool>>(5) })
            })
            .collect::<Vec<_>>();
        let messages = c
            .query("select run_id, channel, status, error, updated_at from gateway.slack_messages order by updated_at desc limit 20", &[])
            .await?
            .iter()
            .map(|r| {
                json!({ "run": r.get::<_, String>(0), "channel": r.get::<_, String>(1), "status": r.get::<_, String>(2),
                        "error": r.get::<_, Option<String>>(3), "updated_at": r.get::<_, i64>(4) })
            })
            .collect::<Vec<_>>();
        Ok(json!({
            "connection": app.as_ref().map(|a| a.conn.name.clone()),
            "channel": app.as_ref().map(|a| a.channel.clone()),
            "socket_mode": app.as_ref().is_some_and(|a| a.app_token().is_some()),
            "connected": socket::connected(),
            "users": users,
            "messages": messages,
        }))
    }

    /// `POST /gateway/v1/slack/test`: a message to the approvals channel.
    pub(crate) async fn slack_test(&self) -> Res<Value> {
        let app = self.slack_app().await?.ok_or_else(|| Fail::bad("no slack connection has an approvals_channel"))?;
        let v = self
            .bot(&app, "chat.postMessage", &json!({ "channel": app.channel, "text": "Forkbase is connected: held runs will be posted here for approval." }))
            .await
            .map_err(Fail::bad)?;
        Ok(json!({ "sent": true, "channel": v["channel"], "ts": v["ts"] }))
    }

    /// `DELETE /gateway/v1/slack/users/:id`: unlinks a Slack account.
    pub(crate) async fn slack_unlink(&self, slack_user: &str) -> Res<Value> {
        let c = self.db().conn().await?;
        let n = c.execute("delete from gateway.slack_users where slack_user = $1", &[&slack_user]).await?;
        if n == 0 {
            return Err(Fail::not_found(format!("no linked Slack account {slack_user}")));
        }
        Ok(json!({ "slack_user": slack_user, "unlinked": true }))
    }

    async fn audit(&self, actor: &str, role: &str, what: &str, status: i32, target: &str) {
        if let Ok(c) = self.db().conn().await {
            let _ = c
                .execute(
                    "insert into forkbase.audit (id, at, actor, role, method, path, status, target) values ($1, $2, $3, $4, 'SLACK', $5, $6, $7)",
                    &[&fb_core::id("aud_"), &now_ms(), &actor, &role, &what, &status, &target],
                )
                .await;
        }
    }

    /// The member a Slack account is linked to: (email, role), when it is still enabled.
    async fn member_of(&self, slack_user: &str, team: &str) -> Res<Option<(String, String)>> {
        let c = self.db().conn().await?;
        let rows = c
            .query(
                "select m.email, m.role from gateway.slack_users u join forkbase.members m on m.id = u.member_id \
                 where u.slack_user = $1 and u.team_id = $2 and not m.disabled",
                &[&slack_user, &team],
            )
            .await?;
        Ok(rows.first().map(|r| (r.get(0), r.get(1))))
    }

    /// The workspace the app's bot is in (its `team_id`), from the connection or `auth.test`.
    async fn app_team(&self, app: &App) -> Option<String> {
        if let Some(t) = app.conn.meta_str("team_id").filter(|t| !t.is_empty()) {
            return Some(t.to_string());
        }
        self.slack_call(&app.conn, app.bot(), "auth.test", None, &[]).await.ok().and_then(|v| v["team_id"].as_str().map(String::from))
    }

    async fn ephemeral(&self, app: &App, channel: &str, user: &str, text: &str) {
        if let Err(e) = self.bot(app, "chat.postEphemeral", &json!({ "channel": channel, "user": user, "text": text })).await {
            tracing::debug!("a Slack ephemeral message: {e}");
        }
    }

    /// Handles one Socket Mode envelope; returns the payload of its acknowledgement (`None`: a plain one).
    pub(crate) async fn slack_envelope(&self, app: &App, env: &Value) -> Option<Value> {
        let id = env["envelope_id"].as_str().unwrap_or_default();
        if env["type"] != "interactive" || id.is_empty() {
            return None;
        }
        // handled once, whichever server it reaches and however often Slack sends it
        let fresh = match self.db().conn().await {
            Ok(c) => c
                .execute("insert into gateway.slack_seen (envelope_id, at) values ($1, $2) on conflict do nothing", &[&id, &now_ms()])
                .await
                .is_ok_and(|n| n == 1),
            Err(_) => false,
        };
        if !fresh {
            return None;
        }
        let p = &env["payload"];
        let team = self.app_team(app).await;
        let user = p["user"]["id"].as_str().unwrap_or_default().to_string();
        let user_team = p["user"]["team_id"].as_str().or_else(|| p["team"]["id"].as_str()).unwrap_or_default().to_string();
        let channel = p["channel"]["id"].as_str().unwrap_or(&app.channel).to_string();
        // only accounts of the app's own workspace (no Slack Connect users)
        if team.as_deref() != Some(user_team.as_str()) || p["team"]["id"].as_str() != team.as_deref() {
            self.audit(&format!("slack:{user}"), "none", "/gateway/v1/slack/interact", 403, &user_team).await;
            if p["type"] == "block_actions" {
                self.ephemeral(app, &channel, &user, "Only members of this workspace decide here.").await;
            }
            return None;
        }
        match p["type"].as_str() {
            Some("block_actions") => {
                let action = &p["actions"][0];
                let what = action["action_id"].as_str().unwrap_or_default();
                if !matches!(what, "fb_approve" | "fb_reject") {
                    return None;
                }
                let run = action["value"].as_str().unwrap_or_default().to_string();
                let trigger = p["trigger_id"].as_str().unwrap_or_default().to_string();
                let me = self.clone();
                let app = app.clone();
                let what = what.to_string();
                // answered later: the acknowledgement goes now, inside Slack's 3 seconds
                tokio::spawn(async move { me.slack_click(&app, &what, &run, &user, &user_team, &channel, &trigger).await });
                None
            }
            Some("view_submission") => self.slack_submit(app, p, &user, &user_team).await,
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn slack_click(&self, app: &App, what: &str, run: &str, user: &str, team: &str, channel: &str, trigger: &str) {
        let member = match self.member_of(user, team).await {
            Ok(m) => m,
            Err(e) => {
                self.ephemeral(app, channel, user, &format!("Forkbase couldn't check who you are: {}", e.message)).await;
                return;
            }
        };
        let Some((email, role)) = member else {
            // not linked: the modal that links the account, then does what was clicked
            let view = blocks::link_modal(&json!({ "run": run, "action": what, "channel": channel }));
            if let Err(e) = self.bot(app, "views.open", &json!({ "trigger_id": trigger, "view": view })).await {
                self.ephemeral(app, channel, user, &format!("Link your Slack account in Forkbase first ({e}).")).await;
            }
            return;
        };
        if role == "viewer" {
            self.audit(&email, &role, &format!("/agents/v1/runs/{run}/{}", &what[3..]), 403, run).await;
            self.ephemeral(app, channel, user, "Your role can't approve or reject: ask an admin to make you an operator.").await;
            return;
        }
        match what {
            "fb_approve" => self.decide(app, run, &email, &role, None, channel, user).await,
            _ => {
                let intent = match self.agents() {
                    Some(a) => a.run_for(&Who::Service, run).await.ok().and_then(|r| r.intent),
                    None => None,
                };
                let view = blocks::reject_modal(run, intent.as_deref());
                if let Err(e) = self.bot(app, "views.open", &json!({ "trigger_id": trigger, "view": view })).await {
                    self.ephemeral(app, channel, user, &format!("Couldn't open the reject form: {e}")).await;
                }
            }
        }
    }

    /// Approves (`reason` None) or rejects run `run` as member `email`, then updates its message.
    #[allow(clippy::too_many_arguments)]
    async fn decide(&self, app: &App, run: &str, email: &str, role: &str, reason: Option<&str>, channel: &str, user: &str) {
        let Some(agents) = self.agents() else { return };
        let (what, out) = match reason {
            None => ("approve", agents.approve(run, email).await),
            Some(r) => ("reject", agents.reject(run, email, Some(r)).await),
        };
        let status = if out.is_ok() { 200 } else { out.as_ref().err().map(|e| e.status.as_u16() as i32).unwrap_or(500) };
        self.audit(email, role, &format!("/agents/v1/runs/{run}/{what}"), status, run).await;
        match out {
            Ok(_) => {
                self.ledger_slack(run, true, format!("{} in Slack by {email}", if reason.is_none() { "Approved" } else { "Rejected" }), json!({ "by": email, "slack_user": user }));
                // the message changes now, not at the worker's next pass
                let _ = self.slack_tick().await;
            }
            Err(e) => self.ephemeral(app, channel, user, &format!("Not done: {}", e.message)).await,
        }
    }

    /// A modal sent: a link code, or a reject reason. Returns the acknowledgement's payload (errors shown in the modal).
    async fn slack_submit(&self, app: &App, p: &Value, user: &str, team: &str) -> Option<Value> {
        let view = &p["view"];
        let meta: Value = view["private_metadata"].as_str().and_then(|m| serde_json::from_str(m).ok()).unwrap_or(Value::Null);
        let values = &view["state"]["values"];
        match view["callback_id"].as_str() {
            Some("fb_link") => {
                let code = normal_code(values["code"]["code"]["value"].as_str().unwrap_or_default());
                let err = |m: &str| Some(json!({ "response_action": "errors", "errors": { "code": m } }));
                let Ok(c) = self.db().conn().await else { return err("Forkbase can't reach its database: try again") };
                let Ok(rows) = c
                    .query(
                        "select m.id, m.email, m.role from gateway.slack_codes k join forkbase.members m on m.id = k.member_id \
                         where k.code_hash = $1 and k.expires_at > $2 and not m.disabled",
                        &[&sha(&code), &now_ms()],
                    )
                    .await
                else {
                    return err("Forkbase can't reach its database: try again");
                };
                let Some(r) = rows.first() else {
                    self.audit(&format!("slack:{user}"), "none", "/gateway/v1/slack/link", 403, team).await;
                    return err("That code isn't valid, or has expired. Get a new one in Forkbase.");
                };
                let (member, email, role): (String, String, String) = (r.get(0), r.get(1), r.get(2));
                // guests and single-channel guests don't approve
                match self.slack_call(&app.conn, app.bot(), "users.info", None, &[("user", user)]).await {
                    Ok(u) if u["user"]["is_restricted"] == true || u["user"]["is_ultra_restricted"] == true => {
                        self.audit(&email, &role, "/gateway/v1/slack/link", 403, user).await;
                        return err("Guest accounts can't be linked.");
                    }
                    Ok(_) => {}
                    Err(e) => return err(&format!("Forkbase couldn't look you up in Slack: {e}")),
                }
                let _ = c.execute("delete from gateway.slack_codes where code_hash = $1", &[&sha(&code)]).await;
                let _ = c
                    .execute(
                        "insert into gateway.slack_users (slack_user, team_id, member_id, linked_at) values ($1, $2, $3, $4) \
                         on conflict (slack_user) do update set team_id = excluded.team_id, member_id = excluded.member_id, linked_at = excluded.linked_at",
                        &[&user, &team, &member, &now_ms()],
                    )
                    .await;
                self.audit(&email, &role, "/gateway/v1/slack/link", 200, user).await;
                let run = meta["run"].as_str().unwrap_or_default().to_string();
                let channel = meta["channel"].as_str().unwrap_or(&app.channel).to_string();
                if role == "viewer" {
                    self.ephemeral(app, &channel, user, &format!("Linked to {email}. Your role (viewer) can't approve or reject.")).await;
                    return Some(json!({ "response_action": "clear" }));
                }
                match meta["action"].as_str() {
                    Some("fb_approve") if !run.is_empty() => {
                        let (me, app) = (self.clone(), app.clone());
                        let user = user.to_string();
                        tokio::spawn(async move { me.decide(&app, &run, &email, &role, None, &channel, &user).await });
                        Some(json!({ "response_action": "clear" }))
                    }
                    Some("fb_reject") if !run.is_empty() => {
                        let intent = match self.agents() {
                            Some(a) => a.run_for(&Who::Service, &run).await.ok().and_then(|r| r.intent),
                            None => None,
                        };
                        Some(json!({ "response_action": "update", "view": blocks::reject_modal(&run, intent.as_deref()) }))
                    }
                    _ => Some(json!({ "response_action": "clear" })),
                }
            }
            Some("fb_reject") => {
                let reason = values["reason"]["reason"]["value"].as_str().unwrap_or_default().trim().to_string();
                if reason.is_empty() {
                    return Some(json!({ "response_action": "errors", "errors": { "reason": "Say why: it is kept with the run." } }));
                }
                let run = meta["run"].as_str().unwrap_or_default().to_string();
                let Ok(Some((email, role))) = self.member_of(user, team).await else {
                    return Some(json!({ "response_action": "errors", "errors": { "reason": "Your Slack account isn't linked to a team member any more." } }));
                };
                if role == "viewer" {
                    return Some(json!({ "response_action": "errors", "errors": { "reason": "Your role can't reject." } }));
                }
                let (me, app, user) = (self.clone(), app.clone(), user.to_string());
                let channel = app.channel.clone();
                tokio::spawn(async move { me.decide(&app, &run, &email, &role, Some(&reason), &channel, &user).await });
                Some(json!({ "response_action": "clear" }))
            }
            _ => None,
        }
    }
}

/// The app's manifest, for "Create an app from a manifest".
pub(crate) fn manifest(name: &str) -> Value {
    json!({
        "display_information": { "name": name, "description": "Approve or reject your agents' changes held by Forkbase.", "background_color": "#111111" },
        "features": { "bot_user": { "display_name": name, "always_online": true } },
        "oauth_config": { "scopes": { "bot": ["chat:write", "chat:write.public", "users:read"] } },
        "settings": {
            "interactivity": { "is_enabled": true },
            "org_deploy_enabled": false,
            "socket_mode_enabled": true,
            "token_rotation_enabled": false,
        },
    })
}

pub fn start(g: Gateway) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = g.slack_tick().await {
                tracing::debug!("the Slack app: {}", e.message);
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_readable_and_typed_loosely() {
        let c = new_code();
        assert_eq!(c.len(), 12, "{c}");
        assert!(c.starts_with("FB-") && !c.contains('0') && !c.contains('O'), "{c}");
        assert_eq!(normal_code(" fb-abcd-2345 "), "FB-ABCD-2345");
        assert_ne!(new_code(), new_code());
        let m = manifest("Forkbase");
        assert_eq!(m["settings"]["socket_mode_enabled"], true);
    }
}
