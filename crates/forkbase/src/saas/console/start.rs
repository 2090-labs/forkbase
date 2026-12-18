//! From a confirmed email to a project: the inbox page, and the form that makes a project beside a view of exactly
//! what it makes. The same form makes the first project and every one after it.

use super::workspace::{field, glyph};
use super::*;
use crate::saas::templates::{TEMPLATES, Template};

/// The organization a first project is made in, named after the person. They can rename it.
pub(super) fn first_org_name(w: &Who) -> String {
    let who = if w.profile.trim().is_empty() {
        w.account.email.split('@').next().unwrap_or("")
    } else {
        w.profile.trim()
    };
    let who: String = who.chars().filter(|c| !c.is_control()).take(40).collect();
    format!("{who}'s workspace")
}

pub(super) fn confirm_email(cloud: &Cloud, w: &Who, m: Option<&str>, error: &str) -> Response<Out> {
    let sent = if m == Some("sent") { "We sent another link. The newest one works." } else { "" };
    let body = format!(
        r#"<div class="narrow-page" data-await-email>
          <h1>Confirm your email</h1>
          <p class="lede">We sent a link to <strong>{}</strong>. Open it and this page moves on by itself.</p>
          {}{}
          <div class="line-actions">
            <form method=post action="/verify/resend">{}<button class="btn">Send another link</button></form>
            <form method=post action="/signout"><input type=hidden name=csrf value="{}"><button class="btn btn-ghost">Use a different email</button></form>
          </div>
          <p class="aside-note">Nothing after a minute? Look in spam for a message from Forkbase.</p>
        </div>"#,
        html(&w.account.email),
        notice(error, "err"),
        notice(sent, "ok"),
        field(w),
        html(&w.csrf)
    );
    page(cloud, StatusCode::OK, "Confirm your email", Some(w), &body)
}

/// The page that makes a project. `first` when the account has none yet.
pub(super) fn new_project(cloud: &Cloud, w: &Who, first: bool, m: Option<&str>, error: &str, draft: &Draft) -> Response<Out> {
    let c = &cloud.config;
    let picked = match draft.template {
        "blank" => "blank",
        key if templates::find(key).is_some() => key,
        // A first project shows more with something in it. The page says what, before anything is made.
        _ if first && draft.name.is_empty() => "agent",
        _ => "blank",
    };
    let mut options = String::new();
    let mut views = String::new();
    let mut shown = String::new();
    let mut offer = |key: &str, name: &str, summary: &str, view: String| {
        options.push_str(&format!(
            r#"<label class="start-opt"><input type=radio name=template value="{key}"{}><span><b>{}</b>{}</span></label>"#,
            if key == picked { " checked" } else { "" },
            html(name),
            html(summary)
        ));
        views.push_str(&format!(r#"<section class="pv" data-for="{key}">{view}</section>"#));
        shown.push_str(&format!(".make:has([value={key}]:checked) [data-for={key}]{{display:block}}"));
    };
    for t in &TEMPLATES {
        offer(t.key, t.name, t.summary, tables_of(t));
    }
    offer("blank", "Blank", "An empty database", blank());

    let port = c.url_port.map(|p| format!(":{p}")).unwrap_or_default();
    let (title, lede) = if first {
        ("Create your first project", "A project is one Postgres database with sign-in, storage, an API and agents on it.")
    } else {
        ("New project", "It gets a database, an address and keys of its own.")
    };
    let cancel = if first {
        String::new()
    } else {
        format!(r#"<a class="btn btn-ghost btn-lg" href="/projects{}">Cancel</a>"#, workspace::suffix(w))
    };
    let ok = if m == Some("verified") { "Your email is confirmed." } else { "" };
    let body = format!(
        r#"<style>{shown}</style>
        <form class="make" method=post action="/projects" data-making>{}
          <div class="make-form">
            <h1>{title}</h1>
            <p class="lede">{lede}</p>
            {}{}
            <div class="fl">
              <label for=name>Name</label>
              <input class="in in-lg" id=name name=name required maxlength=64 value="{}" placeholder="Acme tasks" autocomplete=off>
            </div>
            <fieldset class="starts"><legend>Start with</legend>{options}</fieldset>
            <div class="line-actions">
              <button class="btn btn-primary btn-lg">Create project</button>{cancel}
            </div>
            <p class="making" role="status" hidden>Starting the database and adding your tables. Keep this page open. <span></span></p>
          </div>
          <div class="make-view">
            <div class="pv-h"><h2>What you get</h2></div>
            {views}
            <p class="pv-foot">Its address is <code>{}://&lt;project&nbsp;id&gt;.{}{port}</code>. Renaming the project later doesn't change it.</p>
          </div>
        </form>"#,
        field(w),
        notice(ok, "ok"),
        notice(error, "err"),
        html(draft.name),
        html(&c.url_scheme),
        html(&c.base_domain),
    );
    let status = if error.is_empty() { StatusCode::OK } else { StatusCode::BAD_REQUEST };
    page(cloud, status, title, Some(w), &body)
}

/// Where an account with nothing to list belongs: its inbox, or the form for a first project.
pub(super) fn empty(cloud: &Cloud, w: &Who, m: Option<&str>, error: &str, draft: &Draft) -> Response<Out> {
    if w.account.verified_at.is_none() {
        return confirm_email(cloud, w, m, error);
    }
    new_project(cloud, w, true, m, error, draft)
}

fn tables_of(t: &Template) -> String {
    let mut out = String::from(r#"<div class="schema">"#);
    for table in t.tables() {
        let rows = match table.rows {
            0 => "empty".to_owned(),
            1 => "1 sample row".to_owned(),
            n => format!("{n} sample rows"),
        };
        out.push_str(&format!(
            r#"<div class="tbl"><div class="tbl-h"><strong>{}</strong><span>{rows}</span></div><ul>"#,
            table.name
        ));
        for c in table.columns {
            let note = match c.to {
                Some(to) => format!(r#"<i>{to}</i>"#),
                None if c.key => format!(r#"<i class="pk" title="Primary key">{}</i>"#, glyph("key")),
                None => String::new(),
            };
            out.push_str(&format!("<li><b>{}</b><span>{}</span>{note}</li>", c.name, c.kind));
        }
        out.push_str("</ul></div>");
    }
    out.push_str("</div>");
    let made: Vec<String> = t.functions().map(|f| format!("<code>{f}()</code>")).collect();
    let also = if made.is_empty() {
        String::new()
    } else {
        format!(" {} finds the chunks closest in meaning to a question.", made.join(", "))
    };
    let access = if t.has_policies() {
        "Row-level security is on. Signed-in people see their own teams and nobody else's."
    } else {
        "Row-level security is on. Only your server and your agents can read these until you add a policy."
    };
    out.push_str(&format!(r#"<p class="pv-note">{access}{also}</p>"#));
    out
}

fn blank() -> String {
    let parts = [
        ("/rest/v1", "Every table you make, as an API"),
        ("/auth/v1", "Sign-up and sign-in for your users"),
        ("/storage/v1", "Files, with the same access rules as rows"),
        ("/realtime/v1", "Row changes as they happen"),
        ("/functions/v1", "Your code, on request or on a schedule"),
        ("/agents/v1", "A fork of the data for each agent run"),
        ("/mcp", "Claude Code, Codex and Cursor connect here"),
    ];
    let mut out = String::from(r#"<ul class="paths">"#);
    for (path, what) in parts {
        out.push_str(&format!("<li><code>{path}</code><span>{what}</span></li>"));
    }
    out.push_str(r#"</ul><p class="pv-note">No tables yet. Make them in the Table editor, with SQL, or ask your coding agent.</p>"#);
    out
}
