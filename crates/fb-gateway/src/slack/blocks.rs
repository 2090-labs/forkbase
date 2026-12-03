//! The Slack messages and modals: Block Kit JSON. Text an agent wrote (a run's intent, its policy's reasons, its
//! actions' payloads) is escaped, so it can't mention people, link, or look like Forkbase's own words.

use serde_json::{Value, json};

/// What a held run's message shows.
pub struct Held {
    pub run: String,
    pub intent: Option<String>,
    pub agent: String,
    pub policy: Option<String>,
    pub reasons: String,
    /// (table, inserted, updated, deleted)
    pub tables: Vec<(String, i64, i64, i64)>,
    pub total: i64,
    /// (channel, summary)
    pub actions: Vec<(String, String)>,
    pub cost_usd: Option<f64>,
    /// Where it opens in the dashboard.
    pub link: String,
    /// Whether the buttons work here (the app has Socket Mode).
    pub buttons: bool,
}

/// At most this many tables or actions are listed; a run with more is decided in the dashboard.
const LIST: usize = 10;
/// The longest an action's summary is shown before the run must be decided in the dashboard.
const SUMMARY: usize = 300;

/// Slack's three escapes: `&`, `<` and `>`. Mentions and links need `<`, so escaped text can't make one.
pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

fn mrkdwn(text: String) -> Value {
    json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } })
}

fn context(text: String) -> Value {
    json!({ "type": "context", "elements": [{ "type": "mrkdwn", "text": text }] })
}

/// Whether the message can show everything a person approves: when it can't, Approve isn't offered here.
pub fn fits(h: &Held) -> bool {
    h.tables.len() <= LIST && h.actions.len() <= LIST && h.actions.iter().all(|(_, s)| s.chars().count() <= SUMMARY)
}

/// The held run's message.
pub fn held(h: &Held) -> (String, Vec<Value>) {
    let what = h.intent.clone().unwrap_or_else(|| format!("run {}", h.run));
    let text = format!("An agent's change needs approval: {}", cut(&what, 150));
    let mut b = vec![
        json!({ "type": "header", "text": { "type": "plain_text", "text": cut(&format!("Approval needed: {what}"), 150) } }),
        mrkdwn(format!(
            "*Agent* `{}`{}\n*Why it waits:* {}",
            esc(&h.agent),
            h.policy.as_ref().map(|p| format!("  ·  *Policy* `{}`", esc(p))).unwrap_or_default(),
            esc(&cut(&h.reasons, 600))
        )),
    ];
    let mut changes = format!("*Changes:* {} row{}", h.total, if h.total == 1 { "" } else { "s" });
    for (t, i, u, d) in h.tables.iter().take(LIST) {
        let parts: Vec<String> =
            [(i, "inserted"), (u, "updated"), (d, "deleted")].iter().filter(|(n, _)| **n > 0).map(|(n, w)| format!("{n} {w}")).collect();
        changes.push_str(&format!("\n• `{}`: {}", esc(t), parts.join(", ")));
    }
    if h.tables.len() > LIST {
        changes.push_str(&format!("\n• and {} more tables", h.tables.len() - LIST));
    }
    b.push(mrkdwn(changes));
    if !h.actions.is_empty() {
        let mut a = "*Sent once it merges:*".to_string();
        for (ch, s) in h.actions.iter().take(LIST) {
            a.push_str(&format!("\n• `{}` {}", esc(ch), esc(&cut(s, SUMMARY))));
        }
        if h.actions.len() > LIST {
            a.push_str(&format!("\n• and {} more", h.actions.len() - LIST));
        }
        b.push(mrkdwn(a));
    }
    if let Some(c) = h.cost_usd.filter(|c| *c > 0.0) {
        b.push(context(format!("Model calls so far: ${c:.4}")));
    }
    let open = json!({ "type": "button", "action_id": "fb_open", "text": { "type": "plain_text", "text": "Open in Forkbase" }, "url": h.link });
    let mut buttons = vec![];
    if h.buttons && fits(h) {
        buttons.push(json!({ "type": "button", "action_id": "fb_approve", "style": "primary", "value": h.run, "text": { "type": "plain_text", "text": "Approve" } }));
        buttons.push(json!({ "type": "button", "action_id": "fb_reject", "value": h.run, "text": { "type": "plain_text", "text": "Reject…" } }));
    }
    buttons.push(open);
    b.push(json!({ "type": "actions", "block_id": format!("fb_run:{}", h.run), "elements": buttons }));
    if h.buttons && !fits(h) {
        b.push(context("Too much to show here: decide it in Forkbase.".into()));
    }
    (text, b)
}

/// The message once the run is decided: what it was, and who decided, without buttons.
pub fn decided(h: &Held, status: &str, by: Option<&str>, at_s: i64) -> (String, Vec<Value>) {
    let what = h.intent.clone().unwrap_or_else(|| format!("run {}", h.run));
    let verb = match status {
        "merged" => "Approved and merged",
        "rejected" => "Rejected",
        "expired" => "Expired: nobody decided in time",
        "discarded" => "Discarded",
        "undone" => "Merged, then undone",
        s => s,
    };
    let who = match by {
        Some(b) if status != "expired" => format!(" by {}", esc(b)),
        _ => String::new(),
    };
    let line = format!("{verb}{who} <!date^{at_s}^{{date_short_pretty}} at {{time}}|at {at_s}>");
    let text = format!("{verb}: {}", cut(&what, 150));
    let blocks = vec![
        mrkdwn(format!("~{}~", esc(&cut(&what, 300)))),
        context(format!("{line}  ·  agent `{}`  ·  <{}|Open in Forkbase>", esc(&h.agent), h.link)),
    ];
    (text, blocks)
}

/// The modal that links a Slack account to a team member. `meta` comes back with the code.
pub fn link_modal(meta: &Value) -> Value {
    json!({
        "type": "modal",
        "callback_id": "fb_link",
        "private_metadata": meta.to_string(),
        "title": { "type": "plain_text", "text": "Link to Forkbase" },
        "submit": { "type": "plain_text", "text": "Link" },
        "close": { "type": "plain_text", "text": "Cancel" },
        "blocks": [
            mrkdwn("Approvals act as you in Forkbase. In the dashboard open *Settings ▸ Slack* and press *Get my link code*, then paste it here. You do this once.".into()),
            { "type": "input", "block_id": "code", "label": { "type": "plain_text", "text": "Link code" },
              "element": { "type": "plain_text_input", "action_id": "code", "placeholder": { "type": "plain_text", "text": "FB-XXXX-XXXX" } } },
        ],
    })
}

/// The modal that asks why a run is rejected.
pub fn reject_modal(run: &str, intent: Option<&str>) -> Value {
    json!({
        "type": "modal",
        "callback_id": "fb_reject",
        "private_metadata": json!({ "run": run }).to_string(),
        "title": { "type": "plain_text", "text": "Reject the change" },
        "submit": { "type": "plain_text", "text": "Reject" },
        "close": { "type": "plain_text", "text": "Cancel" },
        "blocks": [
            mrkdwn(format!("*{}*", esc(&cut(intent.unwrap_or(run), 300)))),
            { "type": "input", "block_id": "reason", "label": { "type": "plain_text", "text": "Why" },
              "element": { "type": "plain_text_input", "action_id": "reason", "multiline": true, "max_length": 1000 } },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(actions: usize) -> Held {
        Held {
            run: "run_1".into(),
            intent: Some("Refund <@U123> & close <https://x|ticket>".into()),
            agent: "billing".into(),
            policy: Some("careful".into()),
            reasons: "max_rows: 3 > 1, ask <@U123>".into(),
            tables: vec![("public.orders".into(), 0, 2, 1)],
            total: 3,
            actions: (0..actions).map(|i| ("email.send".to_string(), format!("to a{i}@x.com"))).collect(),
            cost_usd: Some(0.0123),
            link: "https://fb.example.com/dashboard/agents/approvals/?id=run_1".into(),
            buttons: true,
        }
    }

    #[test]
    fn escapes_agent_text_and_offers_approve_only_when_it_all_shows() {
        let (_, b) = held(&h(2));
        let s = serde_json::to_string(&b).unwrap();
        // mrkdwn is escaped; the header is plain_text, which never links or mentions
        assert!(!b[1].to_string().contains("<@U123>") && b[1].to_string().contains("&lt;@U123&gt;"), "{s}");
        assert_eq!(b[0]["text"]["type"], "plain_text");
        assert!(s.contains("fb_approve") && s.contains("2 updated, 1 deleted"), "{s}");
        let (_, b) = held(&h(11));
        let s = serde_json::to_string(&b).unwrap();
        assert!(!s.contains("fb_approve") && s.contains("decide it in Forkbase"), "{s}");
        let (_, b) = decided(&h(0), "merged", Some("ana@x.com"), 1);
        let s = serde_json::to_string(&b).unwrap();
        assert!(s.contains("Approved and merged by ana@x.com") && !s.contains("fb_approve"), "{s}");
    }
}
