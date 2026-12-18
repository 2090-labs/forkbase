//! What every signed-in page shares: whose organization it is, the frame around it, and the actions on accounts and
//! organizations. The pages themselves are in `start`, `projects` and `pages`.

use super::*;
use anyhow::Result;

pub(super) fn load(cloud: &Cloud, w: &mut Who, reference: Option<&str>, selected: Option<&String>) -> Result<()> {
    let s = cloud.store();
    let id = w.account.id;
    if w.account.verified_at.is_some() {
        s.accept_invites(id, cloud.now())?;
    }
    w.profile = s.profile(id)?;
    w.orgs = s.organizations(id)?;
    let project_org = match reference {
        Some(r) => s.accessible_project(id, r, false)?.and_then(|p| p.org_id),
        None => None,
    };
    let target = project_org.or_else(|| selected.map(|v| v.parse().unwrap_or(-1)));
    w.active = w.orgs.iter().find(|o| target.is_none_or(|t| t == o.id)).cloned();
    Ok(())
}

pub(super) fn glyph(name: &str) -> String {
    let d = match name {
        "branches" => "M6 3v12m0 0a3 3 0 1 0 0 6 3 3 0 1 0 0-6zm3 3c5 0 9-4 9-9m0 0a3 3 0 1 0 0-6 3 3 0 1 0 0 6z",
        "functions" => "m7 7-5 5 5 5m10-10 5 5-5 5m-3-14-4 18",
        "jobs" => "M12 7v5l3 2m6-2a9 9 0 1 1-18 0 9 9 0 1 1 18 0",
        "plug" => "m14 3-3 3m10 4-3 3M9 5l10 10M5 15l-3 3m6-10-3 3a6 6 0 0 0 8 8l3-3",
        "projects" => "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
        "usage" => "M4 20V12M10 20V4M16 20v-9M22 20V7",
        "billing" => "M3 5h18v14H3zM3 10h18M7 15h3",
        "organizations" => "M3 21h18M5 21V4l10-2v19M15 9h5v12M9 7h2M9 11h2M9 15h2",
        "settings" => "M3 7h8m4 0h6M3 17h3m4 0h11M11 4h4v6h-4zM6 14h4v6H6z",
        "account" => "M4 21v-1a8 6 0 0 1 16 0v1M8 7a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
        "help" => "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0M9 9a3 3 0 1 1 4 3l-1 1v1m0 3v.2",
        "docs" => "M12 6Q8 3 2 5v14q6-2 10 1 4-3 10-1V5q-6-2-10 1v14",
        "search" => "M3 10a7 7 0 1 0 14 0a7 7 0 1 0-14 0M15 15l6 6",
        "menu" => "M3 6h18M3 12h18M3 18h18",
        "more" => "M5 12h.01M12 12h.01M19 12h.01",
        "tables" => "M3 4h18v16H3zM3 10h18M9 4v16",
        "logs" => "M4 6h16M4 12h16M4 18h10",
        "copy" => "M8 8h13v13H8zM15 4V3H3v12h1",
        "db" => "M4 6a8 3 0 1 0 16 0a8 3 0 1 0-16 0v12a8 3 0 0 0 16 0V6M4 12a8 3 0 0 0 16 0",
        "check" => "M20 6L9 17l-5-5",
        "checkc" => "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zm-4-10 3 3 5-6",
        "shield" => "M12 3l7 4v5c0 5-3.5 8-7 9-3.5-1-7-4-7-9V7l7-4z",
        "key" => "M21 2l-2 2m-7.6 7.6a5.5 5.5 0 1 1-7.8 7.8 5.5 5.5 0 0 1 7.8-7.8zm0 0L15.5 7.5m0 0l3 3L22 7l-3-3m-3.5 3.5L19 4",
        "activity" => "M22 12h-4l-3 9L9 3l-3 9H2",
        "external" => "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6M15 3h6v6M10 14L21 3",
        "logout" => "M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4M16 17l5-5-5-5M21 12H9",
        "plus" => "M12 5v14M5 12h14",
        "mail" => "M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2zm0 0 8 6 8-6",
        "refresh" => "M21 12a9 9 0 1 1-3-6.7L21 8M21 3v5h-5",
        _ => "M7 9l5-5 5 5M7 15l5 5 5-5",
    };
    format!(r#"<svg class="i" aria-hidden="true" viewBox="0 0 24 24"><path d="{d}"/></svg>"#)
}

pub(super) fn initials(name: &str) -> String {
    html(&name.chars().take(2).collect::<String>().to_uppercase())
}

/// The organization in the address, so a link stays in the one being looked at.
pub(super) fn suffix(w: &Who) -> String {
    w.active.as_ref().map(|o| format!("?org={}", o.id)).unwrap_or_default()
}

/// The hidden fields every form carries.
pub(super) fn field(w: &Who) -> String {
    let org = w
        .active
        .as_ref()
        .map(|o| format!("<input type=hidden name=org value={}>", o.id))
        .unwrap_or_default();
    format!(r#"<input type=hidden name=csrf value="{}">{org}"#, html(&w.csrf))
}

/// One titled part of a settings page: what it is on the left, the thing itself on the right.
pub(super) fn section(id: &str, title: &str, hint: &str, body: &str) -> String {
    let hint = if hint.is_empty() { String::new() } else { format!("<p>{hint}</p>") };
    format!(r#"<section class="sec" id="{id}"><div class="sec-h"><h2>{title}</h2>{hint}</div><div class="sec-b">{body}</div></section>"#)
}

/// A value to copy, with what it's called.
pub(super) fn copy_row(label: &str, value: &str) -> String {
    format!(
        r#"<div class="copy-row"><span>{label}</span><code>{v}</code><button type=button hidden class="btn btn-sm btn-ghost" data-copy-value="{v}" aria-label="Copy {label}">Copy</button></div>"#,
        v = html(value)
    )
}

/// How many of the owner's project places are taken, and how many there are.
pub(super) fn slots(cloud: &Cloud, org: &Org) -> Result<(usize, usize)> {
    Ok((cloud.store().quota_used(org.owner)?, cloud.config.max_projects_per_account))
}

/// Whether this person can make a project here now.
pub(super) fn can_add(cloud: &Cloud, w: &Who) -> Result<bool> {
    if w.account.verified_at.is_none() {
        return Ok(false);
    }
    match w.active.as_ref() {
        Some(org) if org.owner == w.account.id => slots(cloud, org).map(|(used, limit)| used < limit),
        Some(_) => Ok(false),
        None => Ok(w.orgs.is_empty()),
    }
}

/// What happens to a project nobody uses. One sentence, the same everywhere, and never a rule this server doesn't apply.
pub(super) fn idle_rule(cloud: &Cloud) -> String {
    let c = &cloud.config;
    if c.resident("free") {
        "They stay awake without traffic, so scheduled jobs keep running.".to_owned()
    } else {
        format!(
            "A project sleeps after {} without requests and wakes on the next one. After {} it is paused and archived, and you have {} to restore it.",
            span(c.sleep_after_s),
            span(c.pause_after_s),
            span(c.delete_after_s)
        )
    }
}

pub(super) fn shell(cloud: &Cloud, w: &Who, logo: &str, theme: &str, body: &str) -> String {
    let csrf = html(&w.csrf);
    let q = suffix(w);
    // Before there is anything to go to, and while answering another app's request, a page stands alone.
    let alone = w.path.starts_with("/oauth/")
        || (w.orgs.is_empty() && (w.path.starts_with("/projects") || w.path == "/verify/resend"));
    if alone {
        return format!(
            r#"<div class="ws alone">
              <header class="bar">{logo}<span class="sp"></span>{theme}
                <form method=post action=/signout><input type=hidden name=csrf value="{csrf}"><button class="btn btn-ghost">Sign out</button></form>
              </header>
              <main class="workspace">{body}</main>
            </div>"#
        );
    }
    let profile = if w.profile.is_empty() { &w.account.email } else { &w.profile };
    let mut choices = String::new();
    for org in &w.orgs {
        let mark = if w.active.as_ref().is_some_and(|o| o.id == org.id) {
            format!(r#"<span class="pop-check">{}</span>"#, glyph("check"))
        } else if org.owner == w.account.id {
            String::new()
        } else {
            format!(r#"<span class="pop-hint">{}</span>"#, role_name(&org.role))
        };
        choices.push_str(&format!(
            r#"<a href="/projects?org={}" class="pop-item"><span>{}</span>{mark}</a>"#,
            org.id,
            html(&org.name),
        ));
    }
    let org = w.active.as_ref().map_or("Choose an organization", |o| o.name.as_str());

    let here = w.path.trim_matches('/').split('/').next().unwrap_or("");
    let mut tabs = String::new();
    let mut results = String::new();
    let mut found = |href: &str, icon: &str, text: &str, kind: &str| {
        results.push_str(&format!(
            r#"<a href="{href}">{}<span>{text}</span><span class="g">{kind}</span></a>"#,
            glyph(icon)
        ));
    };
    if let Some(o) = &w.active
        && let Ok(projects) = cloud.store().org_projects(w.account.id, o.id)
    {
        for p in projects {
            let r = html(&p.reference);
            let opens = o.admin() && matches!(p.state, State::Awake | State::Asleep);
            let name = html(&p.name);
            if opens {
                found(&format!("/projects/{r}/enter"), "db", &name, "Project");
            }
            found(&format!("/projects/{r}"), "settings", &format!("{name} keys and settings"), "Project");
        }
    }
    for (path, label) in [("projects", "Projects"), ("usage", "Usage"), ("organizations", "Organization")] {
        if w.active.is_none() && path != "projects" {
            continue;
        }
        let on = if path == here { " aria-current=page" } else { "" };
        tabs.push_str(&format!(r#"<a href="/{path}{q}"{on}>{label}</a>"#));
        found(&format!("/{path}{q}"), path, label, "Page");
    }
    if can_add(cloud, w).unwrap_or(false) {
        found(&format!("/projects/new{q}"), "plus", "New project", "Action");
    }
    found(&format!("/account{q}"), "account", "Account", "Page");
    let agents = w.active.as_ref().is_some_and(Org::admin) && w.account.verified_at.is_some();
    if agents {
        found(&format!("/account{q}#mcp"), "plug", "Connect a coding agent", "Account");
    }
    found(&format!("/help{q}"), "help", "Help", "Page");
    let operator = if cloud.config.is_admin(&w.account.email) {
        found("/admin", "shield", "Platform admin", "Operator");
        format!(r#"<a href="/admin" class="pop-item">{}<span>Platform admin</span></a>"#, glyph("shield"))
    } else {
        String::new()
    };
    let agents = if agents {
        format!(r#"<a href="/account{q}#mcp" class="pop-item">{}<span>Connect a coding agent</span></a>"#, glyph("plug"))
    } else {
        String::new()
    };
    format!(
        r#"<div class="ws">
      <header class="bar">
        {logo}
        <details class="org pop"><summary aria-label="Organization: {org}"><span>{org}</span>{chevrons}</summary>
          <div class="menu-pop left">{choices}<div class="pop-sep"></div><a href="/organizations/new{q}" class="pop-item">{plus}<span>New organization</span></a></div></details>
        <span class="sp"></span>
        <button hidden type=button class="search-btn find" aria-label="Find a project or page">{search}<span>Find a project or page</span><kbd>⌘K</kbd></button>
        <a href="/help{q}" class="btn btn-ghost bar-help">Help</a>
        {theme}
        <details class="profile pop"><summary class="avatar-btn" aria-label="Your account">{avatar}</summary>
          <div class="menu-pop">
            <div class="pop-user"><strong>{display}</strong><small>{email}</small></div>
            <div class="pop-sep"></div>
            <a href="/account{q}" class="pop-item">{account_ic}<span>Account</span></a>
            {agents}{operator}
            <a href="https://forkbase.tech/docs" class="pop-item" target="_blank" rel="noopener noreferrer">{docs}<span>Docs</span></a>
            <a href="/help{q}" class="pop-item pop-help">{help}<span>Help</span></a>
            <div class="pop-sep"></div>
            <form method=post action=/signout><input type=hidden name=csrf value="{csrf}"><button class="pop-item">{logout_ic}<span>Sign out</span></button></form>
          </div>
        </details>
      </header>
      <nav class="ws-tabs" aria-label="Organization">{tabs}</nav>
      <main class="workspace">{body}</main>
      <dialog class="finder palette" aria-label="Find a project or page"><div class="p-in">{search}<input type="search" aria-label="Find a project or page" placeholder="Find a project or page" autocomplete="off">
        <button type="button" class="btn btn-ghost btn-sm" aria-label="Close"><kbd>Esc</kbd></button></div>
        <nav>{results}<p class="p-empty" hidden>Nothing matches that.</p></nav></dialog></div>"#,
        org = html(org),
        avatar = initials(profile),
        display = html(profile),
        email = html(&w.account.email),
        chevrons = glyph("chevrons"),
        search = glyph("search"),
        help = glyph("help"),
        docs = glyph("docs"),
        plus = glyph("plus"),
        account_ic = glyph("account"),
        logout_ic = glyph("logout"),
    )
}

pub(super) fn role_name(role: &str) -> &'static str {
    match role {
        "owner" => "Owner",
        "admin" => "Database admin",
        _ => "Viewer",
    }
}

pub(super) fn valid(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 64 && !name.chars().any(char::is_control)
}

/// How long an invite waits for its person.
const INVITE_TTL: u64 = 14 * 86400;

/// Adds a teammate by email. Someone with a confirmed account is in at once. Anyone else is emailed, and joins when
/// they sign up with that address.
pub(super) async fn invite(cloud: &Cloud, w: &Who, form: &HashMap<String, String>) -> Response<Out> {
    let f = |k: &str| form.get(k).map(|s| s.trim()).unwrap_or("");
    let id = w.account.id;
    let Some(org) = w
        .active
        .as_ref()
        .filter(|o| o.owner == id && f("org") == o.id.to_string() && w.account.verified_at.is_some())
    else {
        return not_found(cloud);
    };
    let back = |m: &str| redirect(&format!("/organizations?org={}&m={m}", org.id), None);
    let role = f("role");
    let Some(email) = accounts::email(f("email")).filter(|_| matches!(role, "admin" | "viewer")) else {
        return back("missing");
    };
    let now = cloud.now();
    if !cloud.limits.allow(&format!("members:{id}"), 40, 3600, now) {
        return back("many");
    }
    let added = cloud.store().invite(id, org.id, &email, role, now, INVITE_TTL);
    let added = match added {
        Ok(a) => a,
        Err(e) => return failed(cloud, e),
    };
    let joined = match added {
        Added::Joined => true,
        Added::Invited => false,
        Added::Refused => return back("member"),
        Added::Full => return back("many"),
    };
    // (one address gets a few of these a day, however many organizations ask it)
    if !cloud.limits.allow(&format!("invite-to:{email}"), 5, 86400, now) {
        return back(if joined { "added" } else { "unsent" });
    }
    let console = cloud.config.console_url.trim_end_matches('/');
    let by = &w.account.email;
    let what = if role == "admin" {
        "a database admin: you can open its projects' dashboards and use their keys"
    } else {
        "a viewer: you can see its projects and their status"
    };
    let (subject, body) = if joined {
        (
            format!("{by} added you to their organization on Forkbase Cloud"),
            format!("{by} added you to \"{}\" on Forkbase Cloud as {what}.\n\nOpen it here:\n\n{console}/projects", org.name),
        )
    } else {
        (
            format!("{by} invited you to Forkbase Cloud"),
            format!(
                "{by} invited you to \"{}\" on Forkbase Cloud as {what}.\n\nSign up with this email address ({email}) to join:\n\n\
                 {console}/signup\n\nThe invite works for {}. If you don't know {by}, you can ignore this email.",
                org.name,
                span(INVITE_TTL)
            ),
        )
    };
    let sent = cloud.mailer().send(&email, &subject, &body).await;
    if let Err(e) = &sent {
        tracing::warn!(account = id, error = %format!("{e:#}"), "invite email not sent");
    }
    back(match (joined, sent.is_ok()) {
        (true, _) => "added",
        (false, true) => "invited",
        (false, false) => "unsent",
    })
}

pub(super) fn route(
    cloud: &Cloud,
    w: &Who,
    method: &Method,
    parts: &[&str],
    form: &HashMap<String, String>,
    query: &HashMap<String, String>,
) -> Result<Response<Out>> {
    let id = w.account.id;
    let q = suffix(w);
    let f = |k: &str| form.get(k).map(|s| s.trim()).unwrap_or("");
    let name = f("name");
    let flag = query.get("m").map(String::as_str);
    let back = |path: &str, message: &str| {
        let sep = if q.is_empty() { "?" } else { "&" };
        redirect(&format!("/{path}{q}{sep}m={message}"), None)
    };
    match (method, parts) {
        (&Method::GET, ["help"]) => return Ok(pages::help(cloud, w)),
        // Pages that moved: a project's settings are on its own page, and the plan is part of usage.
        (&Method::GET, ["settings"]) => return Ok(redirect(&format!("/projects{q}"), None)),
        (&Method::GET, ["billing"]) => return Ok(redirect(&format!("/usage{q}#plan"), None)),
        (&Method::GET, ["account"]) => return pages::account(cloud, w, flag),
        (&Method::POST, ["account", "revoke"]) => {
            let session = f("session").parse().unwrap_or(-1);
            if !cloud.store().revoke_session(id, session, &w.token_hash)? {
                return Ok(not_found(cloud));
            }
            return Ok(back("account", "saved"));
        }
        (&Method::POST, ["account", "mcp"]) => {
            let Some(org) = w.active.as_ref().filter(|o| o.admin()) else {
                return Ok(not_found(cloud));
            };
            if !valid(name) {
                return Ok(back("account", "invalid"));
            }
            let write = f("access") == "admin";
            let token = cloud.store().issue_mcp(id, org.id, name, write, cloud.now())?;
            let Some(token) = token else {
                return Ok(not_found(cloud));
            };
            return Ok(pages::token(cloud, w, org, name, write, &token));
        }
        (&Method::POST, ["account", "mcp", "revoke"]) => {
            let Some(org) = w.active.as_ref() else {
                return Ok(not_found(cloud));
            };
            if !cloud.store().revoke_mcp(id, org.id, f("token").parse().unwrap_or(-1))? {
                return Ok(not_found(cloud));
            }
            return Ok(back("account", "saved"));
        }
        (&Method::POST, ["account", "mcp", "oauth", "revoke"]) => {
            let Some(org) = w.active.as_ref() else {
                return Ok(not_found(cloud));
            };
            if !cloud.store().revoke_oauth_grant(id, org.id, f("grant").parse().unwrap_or(-1))? {
                return Ok(not_found(cloud));
            }
            return Ok(back("account", "saved"));
        }
        (&Method::POST, ["account"]) => {
            if !valid(name) {
                return Ok(back("account", "invalid"));
            }
            cloud.store().set_profile(id, name)?;
            return Ok(back("account", "saved"));
        }
        (&Method::POST, ["account", "sessions"]) => {
            cloud.store().end_others(id, &w.token_hash)?;
            return Ok(back("account", "ended"));
        }
        (&Method::GET, ["organizations", "new"]) if w.account.verified_at.is_some() => {
            return Ok(pages::new_org(cloud, w, flag));
        }
        (&Method::POST, ["organizations", "new"]) if w.account.verified_at.is_some() => {
            if !valid(name) {
                return Ok(back("organizations/new", "invalid"));
            }
            if !cloud.limits.allow(&format!("org:{id}"), 20, 3600, cloud.now()) {
                return Ok(back("organizations/new", "many"));
            }
            return Ok(match cloud.store().new_org(id, name)? {
                Some(new) => redirect(&format!("/projects?org={new}"), None),
                None => back("organizations/new", "duplicate"),
            });
        }
        _ => {}
    }
    let Some(org) = &w.active else {
        return Ok(redirect("/projects", None));
    };
    let owner = org.owner == id;
    if method == Method::POST {
        if !owner || f("org") != org.id.to_string() {
            return Ok(not_found(cloud));
        }
        let result = match parts {
            ["organizations", "rename"] => {
                if !valid(name) {
                    "invalid"
                } else if cloud.store().rename_org(id, org.id, name)? {
                    "saved"
                } else {
                    "duplicate"
                }
            }
            ["organizations", "uninvite"] => {
                if !cloud.store().cancel_invite(id, org.id, f("invite").parse().unwrap_or(-1))? {
                    return Ok(not_found(cloud));
                }
                "canceled"
            }
            ["organizations", "role"] => {
                let role = f("role");
                let member = f("member").parse().unwrap_or(-1);
                if !matches!(role, "viewer" | "admin") || !cloud.store().set_member_role(id, org.id, member, role)? {
                    return Ok(not_found(cloud));
                }
                "saved"
            }
            ["organizations", "remove"] => {
                if !cloud.store().remove_member(id, org.id, f("member").parse().unwrap_or(-1))? {
                    return Ok(not_found(cloud));
                }
                "saved"
            }
            _ => return Ok(not_found(cloud)),
        };
        return Ok(back("organizations", result));
    }
    if method != Method::GET {
        return Ok(not_found(cloud));
    }
    match parts {
        ["usage"] => pages::usage(cloud, w, org),
        ["organizations"] => pages::organization(cloud, w, org, flag),
        _ => Ok(not_found(cloud)),
    }
}

pub(super) fn key(cloud: &Cloud, w: &Who, r: &str, kind: &str) -> Response<Out> {
    let Some(p) = owned(cloud, w, r) else {
        return not_found(cloud);
    };
    if matches!(p.state, State::Awake | State::Asleep)
        && let Some((anon, service)) = keys(cloud, &p)
    {
        let value = match kind {
            "anon" => anon,
            "service" => service,
            _ => return not_found(cloud),
        };
        return with_headers(full(StatusCode::OK, "text/plain; charset=utf-8", value));
    }
    with_headers(full(StatusCode::CONFLICT, "text/plain", "Credentials unavailable"))
}
