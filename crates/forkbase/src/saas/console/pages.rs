//! An organization's usage, plan and people, the account's own page, and help.

use super::workspace::{copy_row, field, glyph, idle_rule, initials, role_name, section, slots, suffix};
use super::*;
use anyhow::Result;

fn ok_page(cloud: &Cloud, w: &Who, title: &str, body: &str) -> Response<Out> {
    page(cloud, StatusCode::OK, title, Some(w), body)
}

/// What an action left behind in the address, in words.
fn said(flag: Option<&str>) -> String {
    let (text, kind) = match flag {
        Some("saved") => ("Saved.", "ok"),
        Some("duplicate") => ("You already have an organization with that name. Choose another.", "err"),
        Some("invalid") => ("Enter a name between 1 and 64 characters.", "err"),
        Some("missing") => ("Enter an email address such as you@example.com.", "err"),
        Some("member") => ("They're in this organization already. Change their role in the list.", "err"),
        Some("added") => ("They're in. They see this organization the next time they open the console.", "ok"),
        Some("invited") => ("Invite sent. They join when they sign up with that email.", "ok"),
        Some("unsent") => (
            "The invite is saved, but the email couldn't be sent. Send it again in a minute, or ask them to sign up here with that email.",
            "err",
        ),
        Some("many") => ("That's a lot in a short time. Wait an hour and try again.", "err"),
        Some("canceled") => ("Invite canceled.", "ok"),
        Some("ended") => ("Every other session is signed out.", "ok"),
        _ => return String::new(),
    };
    notice(text, kind)
}

fn expires(now: u64, at: u64) -> String {
    if at <= now { "Expired".to_owned() } else { format!("in {}", span(at - now)) }
}

// ---------------------------------------------------------------- usage and the plan

fn chart(first: u64, traffic: &[(u64, u64, u64)]) -> String {
    let max = traffic.iter().map(|t| t.1).max().unwrap_or(0).max(4);
    // a round top, so the lines across sit on whole numbers
    let top = max.div_ceil(4) * 4;
    let (w, h, left, foot) = (960.0_f64, 220.0_f64, 44.0_f64, 26.0_f64);
    let (pw, ph) = (w - left, h - foot - 8.0);
    let mut svg = format!(r#"<svg class="chart" viewBox="0 0 {w} {h}" role="img" aria-label="Requests for each of the last 24 hours">"#);
    for i in 0..=4u64 {
        let y = 8.0 + ph * (1.0 - i as f64 / 4.0);
        svg.push_str(&format!(
            r#"<line x1="{left}" x2="{w}" y1="{y:.1}" y2="{y:.1}"/><text x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
            left - 10.0,
            y + 4.0,
            top * i / 4
        ));
    }
    let step = pw / 24.0;
    for i in 0..24u64 {
        let hour = first + i;
        let (n, bad) = traffic.iter().find(|t| t.0 == hour).map_or((0, 0), |t| (t.1, t.2));
        let x = left + i as f64 * step + step * 0.16;
        let bw = step * 0.68;
        let tall = |v: u64| if v == 0 { 0.0 } else { (v as f64 / top as f64 * ph).max(2.0) };
        let (all, failed) = (tall(n), tall(bad));
        let base = 8.0 + ph;
        svg.push_str(&format!(
            r#"<g><title data-hour="{}">{n} requests, {bad} failed</title><rect class="hit" x="{:.1}" y="8" width="{step:.1}" height="{ph:.1}"/><rect class="n" x="{x:.1}" y="{:.1}" width="{bw:.1}" height="{all:.1}"/><rect class="e" x="{x:.1}" y="{:.1}" width="{bw:.1}" height="{failed:.1}"/></g>"#,
            hour * 3600,
            left + i as f64 * step,
            base - all,
            base - failed,
        ));
        if i % 4 == 3 {
            let ago = 23 - i;
            let label = if ago == 0 { "now".to_owned() } else { format!("{ago} h ago") };
            svg.push_str(&format!(
                r#"<text x="{:.1}" y="{:.1}" text-anchor="{}" data-hour="{}">{label}</text>"#,
                if ago == 0 { w } else { x + bw / 2.0 },
                h - 6.0,
                if ago == 0 { "end" } else { "middle" },
                hour * 3600
            ));
        }
    }
    svg.push_str("</svg>");
    svg
}

pub(super) fn usage(cloud: &Cloud, w: &Who, org: &Org) -> Result<Response<Out>> {
    cloud.flush_traffic()?;
    let id = w.account.id;
    let c = &cloud.config;
    let first = (cloud.now() / 3600).saturating_sub(23);
    let traffic = cloud.store().traffic(id, org.id, None, first)?;
    let total: u64 = traffic.iter().map(|t| t.1).sum();
    let failed: u64 = traffic.iter().map(|t| t.2).sum();
    let mut rows = String::new();
    // Taken before the loop: the registry is one lock, and the loop reads it again.
    let projects = cloud.store().org_projects(id, org.id)?;
    for p in projects {
        let hours = cloud.store().traffic(id, org.id, Some(&p.reference), first)?;
        let n: u64 = hours.iter().map(|t| t.1).sum();
        let bad: u64 = hours.iter().map(|t| t.2).sum();
        let share = if total == 0 { 0.0 } else { n as f64 / total as f64 * 100.0 };
        rows.push_str(&format!(
            r#"<tr><td><a href="/projects/{}">{}</a></td><td class="num">{n}</td><td class="num{}">{bad}</td><td class="share"><i style="width:{share:.1}%"></i></td></tr>"#,
            html(&p.reference),
            html(&p.name),
            if bad > 0 { " bad" } else { "" },
        ));
    }
    let hours = if total == 0 {
        r#"<p class="quiet">No requests in the last 24 hours. Calls to a project's address are counted here within a few minutes.</p>"#.to_owned()
    } else {
        format!(
            r#"<div class="legend"><span><i class="k-n"></i>OK ({})</span><span><i class="k-e"></i>4xx / 5xx errors ({failed})</span></div>{}"#,
            total.saturating_sub(failed),
            chart(first, &traffic)
        )
    };
    let table = if total == 0 {
        String::new()
    } else {
        format!(
            r#"<div class="scroll"><table class="list"><thead><tr><th>Project</th><th class="num">Requests</th><th class="num">Errors</th><th>Share</th></tr></thead><tbody>{rows}</tbody></table></div>"#
        )
    };
    let plan = if org.owner == id {
        let (used, limit) = slots(cloud, org)?;
        let cells: String = (0..limit.min(20))
            .map(|i| if i < used { "<i class=on></i>" } else { "<i></i>" })
            .collect();
        let idle = if c.resident("free") {
            "<dt>When idle</dt><dd>Projects stay awake, so scheduled jobs keep running.</dd><dt>Deleted</dt><dd>Only by you</dd>".to_owned()
        } else {
            format!(
                "<dt>Sleeps</dt><dd>After {} without requests. The next request wakes it.</dd><dt>Pauses</dt><dd>After {}. You restore it from Projects.</dd><dt>Deleted</dt><dd>{} after a pause. We email you first.</dd>",
                span(c.sleep_after_s),
                span(c.pause_after_s),
                span(c.delete_after_s)
            )
        };
        format!(
            r#"<div class="slots"><p><strong>{used} of {limit}</strong> projects used, across every organization you own</p><div aria-hidden="true">{cells}</div></div>
            <dl class="facts"><dt>Price</dt><dd>Free. No card on file.</dd>{idle}</dl>"#
        )
    } else {
        "<p>The organization's owner holds the plan.</p>".to_owned()
    };
    let body = format!(
        r#"<div class="head"><h1>Usage</h1></div>
        <section class="block"><h2>Last 24 hours</h2>{hours}{table}</section>
        {}"#,
        section("plan", "Free plan", "The only plan there is today.", &plan)
    );
    Ok(ok_page(cloud, w, "Usage", &body))
}

// ---------------------------------------------------------------- organization

pub(super) fn new_org(cloud: &Cloud, w: &Who, flag: Option<&str>) -> Response<Out> {
    let cancel = if w.orgs.is_empty() {
        "/projects".to_owned()
    } else {
        format!("/organizations{}", suffix(w))
    };
    let body = format!(
        r#"<div class="narrow-page"><h1>New organization</h1>
        <p class="lede">A separate set of projects with its own people. It shares your plan's project limit.</p>{}
        <form method=post action="/organizations/new" class="stack-form">{}
          <div class="fl"><label for=orgname>Organization name</label><input class="in in-lg" id=orgname name=name maxlength=64 required placeholder="Acme Studio" autocomplete="organization"></div>
          <div class="line-actions"><button class="btn btn-primary btn-lg">Create organization</button><a class="btn btn-ghost btn-lg" href="{cancel}">Cancel</a></div>
        </form></div>"#,
        said(flag),
        field(w)
    );
    ok_page(cloud, w, "New organization", &body)
}

pub(super) fn organization(cloud: &Cloud, w: &Who, org: &Org, flag: Option<&str>) -> Result<Response<Out>> {
    let owner = org.owner == w.account.id;
    let now = cloud.now();
    let name = html(&org.name);
    let hidden = field(w);
    let mut rows = String::new();
    for (member, email, role) in cloud.store().members(org.id)? {
        let me = member == w.account.id;
        let you = if me { " <small>You</small>" } else { "" };
        let controls = if owner && !me {
            let option = |value: &str| {
                let on = if role == value { " selected" } else { "" };
                format!(r#"<option value="{value}"{on}>{}</option>"#, role_name(value))
            };
            format!(
                r#"<form method=post action="/organizations/role" class="role" data-autosave>{hidden}<input type=hidden name=member value="{member}">
                <select class="in" name=role aria-label="Role of {email}">{}{}</select><button class="btn btn-sm">Save</button></form>
                <form method=post action="/organizations/remove" data-confirm="Remove {email} from {name}? They lose access at once.">{hidden}<input type=hidden name=member value="{member}"><button class="btn btn-sm btn-ghost">Remove</button></form>"#,
                option("viewer"),
                option("admin"),
                email = html(&email),
            )
        } else {
            format!("<span>{}</span>", role_name(&role))
        };
        rows.push_str(&format!(
            r#"<li><span class="av" aria-hidden="true">{}</span><p>{}{you}</p><div class="do">{controls}</div></li>"#,
            initials(&email),
            html(&email)
        ));
    }
    let mut add = String::new();
    if owner {
        for i in cloud.store().invites(org.id)? {
            let state = if i.expires_at <= now {
                "Invite expired".to_owned()
            } else {
                format!("Waiting to join. The invite ends {}.", expires(now, i.expires_at))
            };
            let email = html(&i.email);
            rows.push_str(&format!(
                r#"<li class="waiting"><span class="av" aria-hidden="true">{}</span><p>{email}<small>{state}</small></p><div class="do"><span>{}</span>
                <form method=post action="/organizations/members">{hidden}<input type=hidden name=email value="{email}"><input type=hidden name=role value="{}"><button class="btn btn-sm">Send again</button></form>
                <form method=post action="/organizations/uninvite">{hidden}<input type=hidden name=invite value="{}"><button class="btn btn-sm btn-ghost">Cancel</button></form></div></li>"#,
                initials(&i.email),
                role_name(&i.role),
                html(&i.role),
                i.id
            ));
        }
        add = format!(
            r#"<form method=post action="/organizations/members" class="invite">{hidden}
            <input class="in" type=email name=email required placeholder="teammate@company.com" aria-label="Email of the person to invite" autocomplete=off>
            <select class="in" name=role aria-label="Their role"><option value=viewer>Viewer</option><option value=admin>Database admin</option></select>
            <button class="btn btn-primary">Invite</button></form>"#
        );
    }
    let people = section(
        "people",
        "People",
        "<b>Viewers</b> see projects and their status. <b>Database admins</b> also open dashboards and read keys. Only the owner makes or deletes projects and invites people.",
        &format!(r#"{add}<ul class="people">{rows}</ul>"#),
    );
    let rename = if owner {
        section(
            "name",
            "Name",
            "",
            &format!(
                r#"<form method=post action="/organizations/rename" class="one-line">{hidden}<input class="in" id=orgname name=name aria-label="Organization name" value="{name}" required maxlength=64><button class="btn">Rename</button></form>"#
            ),
        )
    } else {
        String::new()
    };
    let body = format!(r#"<div class="head"><h1>{name}</h1></div>{}{people}{rename}"#, said(flag));
    Ok(ok_page(cloud, w, "Organization", &body))
}

// ---------------------------------------------------------------- account

pub(super) fn account(cloud: &Cloud, w: &Who, flag: Option<&str>) -> Result<Response<Out>> {
    let now = cloud.now();
    let hidden = field(w);
    let email = html(&w.account.email);
    let mut body = format!(r#"<div class="head"><h1>Account</h1></div>{}"#, said(flag));
    if let Some(org) = w.active.as_ref().filter(|o| o.admin() && w.account.verified_at.is_some()) {
        body.push_str(&agents(cloud, w, org)?);
    }
    body.push_str(&section(
        "name",
        "Your name",
        "",
        &format!(
            r#"<form method=post action="/account" class="one-line">{hidden}<input class="in" name=name aria-label="Your name" value="{}" required maxlength=64 autocomplete=name><button class="btn">Save</button></form>"#,
            html(&w.profile)
        ),
    ));
    let confirmed = if w.account.verified_at.is_some() {
        "Confirmed".to_owned()
    } else {
        format!(r#"Not confirmed. <form method=post action="/verify/resend">{hidden}<button class="btn btn-sm">Send the link again</button></form>"#)
    };
    let password = if cloud.clerk.is_some() {
        String::new()
    } else {
        r#"<dt>Password</dt><dd><a href="/forgot">Set a new password</a></dd>"#.to_owned()
    };
    body.push_str(&section(
        "signin",
        "Sign-in",
        "",
        &format!(r#"<dl class="facts"><dt>Email</dt><dd><span class="break">{email}</span><small>{confirmed}</small></dd>{password}</dl>"#),
    ));
    let list = cloud.store().active_sessions(w.account.id, now, &w.token_hash)?;
    let mut rows = String::new();
    for (row, created, _, current) in &list {
        let (what, control) = if *current {
            ("This session", String::new())
        } else {
            (
                "Another browser",
                format!(
                    r#"<form method=post action="/account/revoke">{hidden}<input type=hidden name=session value="{row}"><button class="btn btn-sm">Sign out</button></form>"#
                ),
            )
        };
        rows.push_str(&format!(
            r#"<li><p>{what}<small>Signed in {}</small></p><div class="do">{control}</div></li>"#,
            age(now, *created).replacen("Just now", "just now", 1)
        ));
    }
    let others = if list.len() > 1 {
        format!(r#"<form method=post action="/account/sessions">{hidden}<button class="btn">Sign out everywhere else</button></form>"#)
    } else {
        String::new()
    };
    body.push_str(&section(
        "sessions",
        "Where you're signed in",
        "",
        &format!(r#"<ul class="people">{rows}</ul>{others}"#),
    ));
    Ok(ok_page(cloud, w, "Account", &body))
}

/// Claude Code, Cursor and the rest: how they connect to the organization, and which have.
fn agents(cloud: &Cloud, w: &Who, org: &Org) -> Result<String> {
    let now = cloud.now();
    let hidden = field(w);
    let mcp = format!("{}/mcp", cloud.config.console_url.trim_end_matches('/'));
    let clients = [
        ("claude", "Claude Code", "Run this in a terminal. Your browser opens to ask for access.", format!("claude mcp add --transport http forkbase-cloud {mcp}")),
        (
            "cursor",
            "Cursor",
            "Add this to .cursor/mcp.json. Your browser opens to ask for access.",
            format!("{{\n  \"mcpServers\": {{\n    \"forkbase-cloud\": {{ \"url\": \"{mcp}\" }}\n  }}\n}}"),
        ),
        (
            "codex",
            "Codex",
            "Add this to ~/.codex/config.toml, and put a token from below in FORKBASE_MCP_TOKEN.",
            format!("[mcp_servers.forkbase_cloud]\nurl = \"{mcp}\"\nbearer_token_env_var = \"FORKBASE_MCP_TOKEN\""),
        ),
    ];
    let mut tabs = String::new();
    let mut panes = String::new();
    for (i, (key, name, how, code)) in clients.iter().enumerate() {
        let (on, off) = if i == 0 { ("true", "") } else { ("false", " hidden") };
        tabs.push_str(&format!(
            r#"<button type=button role=tab data-tab="{key}" aria-selected="{on}">{name}</button>"#
        ));
        panes.push_str(&format!(
            r#"<div role=tabpanel data-tab-panel="{key}"{off}><p>{how}</p><div class="snippet"><pre>{c}</pre><button type=button hidden class="btn btn-sm" data-copy-value="{c}">Copy</button></div></div>"#,
            c = html(code)
        ));
    }
    let access = |write: bool| if write { "Full access" } else { "Read only" };
    let mut rows = String::new();
    for g in cloud.store().oauth_grants(w.account.id, org.id, now)? {
        let used = g.last_used_at.map_or("not used yet".to_owned(), |t| format!("used {}", age(now, t).replacen("Just now", "just now", 1)));
        rows.push_str(&format!(
            r#"<li><p>{}<small>{}, {used}. Access ends {}.</small></p><div class="do"><form method=post action="/account/mcp/oauth/revoke">{hidden}<input type=hidden name=grant value="{}"><button class="btn btn-sm">Disconnect</button></form></div></li>"#,
            html(&g.client_name),
            access(g.writable),
            expires(now, g.expires_at),
            g.id
        ));
    }
    for (row, label, write, at) in cloud.store().mcp_tokens(w.account.id, org.id, now)? {
        rows.push_str(&format!(
            r#"<li><p>{}<small>Token. {}. Access ends {}.</small></p><div class="do"><form method=post action="/account/mcp/revoke">{hidden}<input type=hidden name=token value="{row}"><button class="btn btn-sm">Revoke</button></form></div></li>"#,
            html(&label),
            access(write),
            expires(now, at)
        ));
    }
    let connected = if rows.is_empty() {
        r#"<p class="quiet">Nothing is connected yet.</p>"#.to_owned()
    } else {
        format!(r#"<ul class="people">{rows}</ul>"#)
    };
    Ok(section(
        "mcp",
        "Coding agents",
        &format!(
            "Claude Code, Cursor or Codex can list the projects of {}, make new ones and run SQL in them. You choose how much when one connects.",
            html(&org.name)
        ),
        &format!(
            r#"<div class="clients" data-tabs><div role=tablist aria-label="Your coding agent">{tabs}</div>{panes}</div>
            <h3>Connected</h3>{connected}
            <details class="more"><summary>Make a token for a machine with no browser</summary>
              <form method=post action="/account/mcp" class="token-form">{hidden}
                <div class="fl"><label for=client>What uses it</label><input class="in" id=client name=name required maxlength=64 placeholder="Nightly CI job"></div>
                <div class="fl"><label for=access>It can</label><select class="in" name=access id=access>
                  <option value=read>Read project details and schemas</option><option value=admin>Change anything, including running SQL and deleting data</option></select></div>
                <button class="btn">Create token</button><small>It works for 30 days.</small>
              </form></details>"#
        ),
    ))
}

pub(super) fn token(cloud: &Cloud, w: &Who, org: &Org, name: &str, write: bool, token: &str) -> Response<Out> {
    let access = if write {
        "It can change anything in"
    } else {
        "It can read project details and schemas in"
    };
    let body = format!(
        r#"<div class="narrow-page"><h1>Copy this token now</h1>
        <p class="lede">It's shown once. {access} {} for 30 days.</p>
        <div class="copy-list">{}{}</div>
        <p class="aside-note">{} sends it as <code>Authorization: Bearer</code>. Anyone who has it has the same access, so keep it out of your code.</p>
        <div class="line-actions"><a class="btn" href="/account{}#mcp">I've copied it</a></div></div>"#,
        html(&org.name),
        copy_row("Token", token),
        copy_row("Server", &format!("{}/mcp", cloud.config.console_url.trim_end_matches('/'))),
        html(name),
        suffix(w),
    );
    ok_page(cloud, w, "New token", &body)
}

// ---------------------------------------------------------------- help

pub(super) fn help(cloud: &Cloud, w: &Who) -> Response<Out> {
    let q = suffix(w);
    let c = &cloud.config;
    let org = w.active.as_ref();
    let projects = org
        .and_then(|o| cloud.store().org_projects(w.account.id, o.id).ok())
        .unwrap_or_default();
    let idle = if c.resident("free") {
        "<p>No. Projects stay awake without traffic, so scheduled jobs keep running. Nothing is paused or deleted for being idle. A project goes away only when its owner deletes it on its own page.</p>".to_owned()
    } else {
        format!(
            "<p>{} We email the owner before a pause and before a deletion.</p>",
            idle_rule(cloud)
        )
    };
    let url = projects.first().map_or_else(
        || format!("{}://&lt;project id&gt;.{}", html(&c.url_scheme), html(&c.base_domain)),
        |p| html(&c.project_url(&p.reference)),
    );
    let questions = [
        (
            "How do I see an agent change my data?",
            "start first run sample approve review merge",
            format!(
                r#"<p>Open a project from <a href="/projects{q}">Projects</a>. A new one opens on <strong>Get started</strong>, and its Overview has a button back there. Choose <strong>Run the sample agent</strong>. It changes two rows in its own fork. You see both rows, and nothing reaches your data until you choose <strong>Approve and merge</strong>.</p>"#
            ),
        ),
        (
            "How do I connect my app?",
            "rest api url anon key service curl sdk supabase",
            format!(
                r#"<p>Copy the address and the anon key from the project's page, then call it or point supabase-js at it.</p><div class="snippet"><pre>curl "{url}/rest/v1/tasks" -H "apikey: $ANON_KEY"</pre></div><p>The anon key is safe in a browser because row-level security applies to it. The service key skips those rules, so it stays on your server.</p>"#
            ),
        ),
        (
            "How do I connect Claude Code, Cursor or Codex?",
            "mcp oauth token agent",
            format!(
                r#"<p>To work on one project, add <code>{url}/mcp</code>. Each change is made in a fork and waits for your policy. To make and manage projects, use <a href="/account{q}#mcp">the organization's server</a>.</p>"#
            ),
        ),
        ("Do projects sleep or get deleted?", "pause archive restore awake idle retention lost", idle),
        (
            "How do I share a project?",
            "team invite member viewer admin owner organization",
            format!(
                r#"<p>Invite people to its <a href="/organizations{q}">organization</a>. Viewers see projects and their status. Database admins also open dashboards and read keys. Someone without an account joins when they sign up with that email.</p>"#
            ),
        ),
        (
            "Why do I get 401 or 403?",
            "error unauthorized forbidden denied key rls",
            "<p>401 means the key is missing or wrong: send it in the <code>apikey</code> header. 403 usually means row-level security has no policy that lets this person see the row. Policies are in the Table editor.</p>".to_owned(),
        ),
        (
            "How do I undo a merge?",
            "revert rollback mistake restore",
            "<p>Open the run from the Runs page in your project and choose <strong>Undo merge</strong>. It puts back the rows that run changed and leaves everything else alone.</p>".to_owned(),
        ),
    ];
    let mut list = String::new();
    for (i, (question, words, answer)) in questions.into_iter().enumerate() {
        let open = if i == 0 { " open" } else { "" };
        list.push_str(&format!(
            r#"<details data-filter-item="{question} {words}"{open}><summary>{question}</summary><div class="answer">{answer}</div></details>"#
        ));
    }
    let about = format!(
        "Account: {}\nOrganization: {}\nProjects: {}",
        w.account.email,
        org.map_or("none", |o| o.name.as_str()),
        if projects.is_empty() {
            "none".to_owned()
        } else {
            projects.iter().map(|p| p.reference.as_str()).collect::<Vec<_>>().join(", ")
        },
    );
    let body = format!(
        r##"<div class="head"><h1>Help</h1><div class="head-act">
          <label class="field">{}<input type=search data-filter="#answers" data-filter-none="#no-answer" placeholder="Search these answers" aria-label="Search these answers"></label>
          <a class="btn" href="https://forkbase.tech/docs" rel="noreferrer" target="_blank">Read the docs</a></div></div>
        <div class="help"><div class="answers" id="answers">{list}<p class="quiet" id="no-answer" hidden>No answer here matches that. Write to us and we'll help.</p></div>
        <aside><h2>Still stuck?</h2><p>Write to <a href="mailto:support@forkbase.tech">support@forkbase.tech</a>. Say what you did and what you saw, and add these details:</p>
          <pre class="about">{about}</pre><button type=button hidden class="btn btn-sm" data-copy-value="{about}">Copy details</button>
          <p>Found a bug? <a href="https://github.com/Abhishekxdg/forkbase/issues" rel="noreferrer" target="_blank">Open an issue</a>.</p></aside></div>"##,
        glyph("search"),
        about = html(&about),
    );
    ok_page(cloud, w, "Help", &body)
}
