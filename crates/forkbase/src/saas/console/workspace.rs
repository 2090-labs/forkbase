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

fn initials(name: &str) -> String {
    html(&name.chars().take(2).collect::<String>().to_uppercase())
}

fn suffix(w: &Who) -> String {
    w.active.as_ref().map(|o| format!("?org={}", o.id)).unwrap_or_default()
}

pub(super) fn shell(cloud: &Cloud, w: &Who, logo: &str, theme: &str, body: &str) -> String {
    let email = html(&w.account.email);
    let profile = if w.profile.is_empty() { &w.account.email } else { &w.profile };
    let avatar = initials(profile);
    let display = html(profile);
    let csrf = html(&w.csrf);
    let q = suffix(w);
    if w.orgs.is_empty() && matches!(w.path.as_str(), "/projects" | "/organizations/new") {
        let tour = walkthrough(cloud, w);
        return format!(
            r#"<div class="setup">
              <header>{logo}<div class="who">{theme}
                <form method=post action=/signout><input type=hidden name=csrf value="{csrf}"><button class="btn btn-ghost">Sign out</button></form>
              </div></header>
              <main>{body}</main>{tour}
            </div>"#
        );
    }
    let mut choices = String::new();
    let active_org_id = w.active.as_ref().map(|o| o.id);
    for org in &w.orgs {
        let is_active = active_org_id == Some(org.id);
        let mark = if is_active {
            format!(r#"<span class="pop-check">{}</span>"#, glyph("check"))
        } else {
            format!(r#"<span class="pop-hint">{}</span>"#, html(&org.role))
        };
        choices.push_str(&format!(
            r#"<a href="/projects?org={}" class="pop-item"><span class="org-ic">{}</span><span>{}</span>{mark}</a>"#,
            org.id,
            initials(&org.name),
            html(&org.name),
        ));
    }
    let org = w.active.as_ref().map_or("Select organization", |o| o.name.as_str());
    let mut links = String::new();
    let mut results = String::new();
    let mut section = w.path.trim_matches('/').split('/').next().unwrap_or("");
    if w.path.starts_with("/projects/") {
        section = "settings"
    }
    let page_label = match section {
        "projects" => "Projects",
        "settings" => "Project settings",
        "usage" => "Usage",
        "billing" => "Billing",
        "organizations" if w.path == "/organizations/new" => "New organization",
        "organizations" => "Organization settings",
        "account" => "Account settings",
        "help" => "Help",
        _ => "Workspace",
    };
    for (path, label) in [
        ("projects", "Projects"),
        ("settings", "Project settings"),
        ("usage", "Usage"),
        ("billing", "Billing"),
        ("organizations", "Organization settings"),
        ("account", "Account settings"),
    ] {
        if w.active.is_none() && !matches!(path, "account" | "projects") {
            continue;
        }
        if path == "projects" {
            links.push_str(r#"<p class="nav-label">Workspace</p>"#);
        } else if path == "organizations" {
            links.push_str(r#"<hr class="nav-sep"><p class="nav-label">Organization</p>"#);
        }
        if path == "account" {
            links.push_str(r#"<hr class="nav-sep"><p class="nav-label">Account</p>"#);
        }
        let group = match path {
            "projects" | "settings" | "usage" | "billing" => "Workspace",
            "organizations" => "Organization",
            _ => "Account",
        };
        let active = if path == section { "aria-current=page" } else { "" };
        let link = format!(
            r#"<a href="/{path}{q}" {active}>{}<span class="tx">{label}</span></a>"#,
            glyph(path)
        );
        links.push_str(&link);
        results.push_str(&format!(
            r#"<a href="/{path}{q}" {active}>{}<span>{label}</span><span class="g">{group}</span></a>"#,
            glyph(path)
        ));
    }
    if let Some(o) = &w.active {
        if o.admin() && w.account.verified_at.is_some() {
            let mcp = format!(
                r#"<a href="/account{q}#mcp">{}<span class="tx">MCP connections</span></a>"#,
                glyph("plug")
            );
            links.push_str(&mcp);
            results.push_str(&format!(
                r#"<a href="/account{q}#mcp">{}<span>MCP connections</span><span class="g">Account</span></a>"#,
                glyph("plug")
            ));
        }
    }
    if cloud.config.is_admin(&w.account.email) {
        let on = if w.path == "/admin" || w.path.starts_with("/admin/") {
            r#" aria-current="page""#
        } else {
            ""
        };
        links.push_str(&format!(
            r#"<a href="/admin"{on}>{}<span class="tx">Platform Admin</span></a>"#,
            glyph("settings")
        ));
        results.push_str(&format!(
            r#"<a href="/admin"{on}>{}<span>Platform Admin</span><span class="g">Operator</span></a>"#,
            glyph("settings")
        ));
    }
    if let Some(o) = &w.active {
        if let Ok(projects) = cloud.store().org_projects(w.account.id, o.id) {
            for p in projects {
                results.push_str(&format!(
                    r#"<a href="/projects/{}">{}<span>{}</span><span class="g">Project</span></a>"#,
                    html(&p.reference),
                    glyph("db"),
                    html(&p.name)
                ));
            }
        }
    }
    format!(
        r#"<div class="console">
    <aside id="side" aria-label="Primary navigation">
      <div class="side-brand">{logo}</div>
      <nav aria-label="Workspace">{links}</nav>
      <div class="side-foot"><span class="side-foot-label">CHRONOS</span><strong>{runtime}</strong><span>{policy}</span></div>
    </aside>
    <div class="console-main">
      <header><div class="in">
        <button type="button" class="btn btn-icon nav-toggle" aria-label="Navigation" aria-controls="side" aria-expanded="false">{menu}</button>
        <div class="top-ctx">
          <details class="org pop"><summary><i class="org-ic">{initial}</i><span>{org}</span>{chevrons}</summary>
          <div class="menu-pop left"><p class="pop-label">Organizations</p>{choices}<div class="pop-sep"></div><a href="/organizations/new{q}" class="pop-item">{plus}<span>New organization</span></a></div></details>
          <span class="ctx-slash">/</span>
          <span class="ctx-page">{page_label}</span>
          <span class="agst"><i class="agst-dot"></i>{runtime_short}</span>
        </div>
        <button hidden class="search-btn find" aria-label="Search projects and settings">{search}<span>Search projects and settings…</span><kbd>⌘K</kbd></button>
        <div class="who">
          <a href="/help{q}" class="btn btn-sm" aria-label="Help">{help}<span>Help</span></a>
          <a href="https://forkbase.tech/docs" class="btn btn-sm" target="_blank" rel="noopener noreferrer" aria-label="Docs">{docs}<span>Docs</span></a>
          {theme}
          <details class="profile pop"><summary class="avatar-btn" aria-label="Account menu">{avatar}</summary>
            <div class="menu-pop">
              <div class="pop-head">
                <span class="av-sm brand-av">{avatar}</span>
                <div class="pop-user"><strong>{display}</strong><small>{email}</small></div>
              </div>
              <div class="pop-sep"></div>
              <a href="/account{q}" class="pop-item">{account_ic}<span>Account settings</span></a>
              {mcp_pop}
              <a href="/organizations{q}" class="pop-item">{org_ic}<span>Organization settings</span></a>
              <a href="/usage{q}" class="pop-item">{usage_ic}<span>Usage &amp; billing</span></a>
              <div class="pop-sep"></div>
              <form method=post action=/tour/replay><input type=hidden name=csrf value="{csrf}"><button class="pop-item">{help_ic}<span>Guided walkthrough</span></button></form>
              <form method=post action=/signout><input type=hidden name=csrf value="{csrf}"><button class="pop-item danger">{logout_ic}<span>Sign out</span></button></form>
            </div>
          </details>
        </div>
      </div></header>
      <div class="console-body"><main class="workspace">{body}</main></div>
    </div>
    <dialog class="finder palette" aria-label="Search"><div class="p-in">{search}<input type="search" aria-label="Search" placeholder="Search projects and settings…" autocomplete="off">
      <button type="button" class="btn btn-ghost btn-sm" aria-label="Close search"><kbd>ESC</kbd></button></div>
      <nav>{results}<p class="p-empty" hidden>No matches</p></nav></dialog>{tour}</div>"#,
        runtime = if cloud.config.local_development { "Local dev" } else { "Cloud" },
        runtime_short = if cloud.config.local_development { "Local dev" } else { "Cloud" },
        policy = if cloud.config.resident("free") { "Auto sleep off" } else { "Idle sleep on" },
        menu = glyph("menu"),
        search = glyph("search"),
        help = glyph("help"),
        docs = glyph("docs"),
        plus = glyph("plus"),
        account_ic = glyph("account"),
        org_ic = glyph("organizations"),
        usage_ic = glyph("usage"),
        help_ic = glyph("help"),
        logout_ic = glyph("logout"),
        tour = walkthrough(cloud, w),
        mcp_pop = if w.active.as_ref().is_some_and(|o| o.admin()) && w.account.verified_at.is_some() {
            format!(r#"<a href="/account{q}#mcp" class="pop-item">{}<span>MCP connections</span><span class="pop-hint"><span class="pill brand">OAuth</span></span></a>"#, glyph("plug"))
        } else {
            String::new()
        },
        initial = initials(org),
        org = html(org),
        chevrons = glyph("chevrons")
    )
}

fn field(w: &Who) -> String {
    let org = w
        .active
        .as_ref()
        .map(|o| format!("<input type=hidden name=org value={}>", o.id))
        .unwrap_or_default();
    format!(r#"<input type=hidden name=csrf value="{}">{org}"#, html(&w.csrf))
}

pub(super) fn walkthrough(cloud: &Cloud, w: &Who) -> String {
    // (the first project's own page is guide enough)
    if w.orgs.is_empty() || cloud.store().is_tour_done(w.account.id) {
        return String::new();
    }
    let has_project = w
        .active
        .as_ref()
        .is_some_and(|o| cloud.store().org_projects(w.account.id, o.id).is_ok_and(|ps| !ps.is_empty()));
    let now = cloud.now();
    let has_mcp = w.active.as_ref().is_some_and(|o| {
        cloud.store().oauth_grants(w.account.id, o.id, now).is_ok_and(|g| !g.is_empty())
            || cloud.store().mcp_tokens(w.account.id, o.id, now).is_ok_and(|t| !t.is_empty())
    });
    let q = suffix(w);
    let org_href = format!("/organizations{q}");
    let mcp_href = format!("/account{q}#mcp");
    let default_step = if !has_project {
        1
    } else if !has_mcp {
        2
    } else {
        3
    };
    let steps = [
        (
            "Workspace & team",
            "Rename your workspace or make another one here. Invite teammates by email as viewers or database admins.",
            ".top-ctx .org",
            org_href,
            "Organization settings",
            true,
        ),
        (
            "Deploy an isolated database",
            "Spin up a Chronos project to get Postgres REST, Auth, Storage, Realtime, and reversible AI agent branches on its own endpoint.",
            "#name, #new-project, .projects .project",
            format!("/projects{q}"),
            if has_project { "View projects" } else { "Focus name" },
            has_project,
        ),
        (
            "Connect Claude Code or Cursor",
            "Link your coding agent via OAuth 2.1 MCP so every agent write runs on an isolated branch before merging to main.",
            "a[href*='#mcp'], #mcp, .mcp-link",
            mcp_href,
            "Open MCP setup",
            has_mcp,
        ),
        (
            "Launch Dashboard & search",
            "Open any project's unified Dashboard for Table Editor, SQL, Auth, and Approvals — or press Cmd/Ctrl+K anywhere to jump fast.",
            ".search-btn, .project .primary, header .who, .adm-nav a",
            format!("/projects{q}"),
            "Open Command Search",
            false,
        ),
    ];
    let mut panes = String::new();
    let mut bars = String::new();
    for (idx, (title, copy, target, href, action_lbl, done)) in steps.iter().enumerate() {
        let active = if idx == default_step { "true" } else { "false" };
        let hidden = if idx == default_step { "" } else { " hidden" };
        let done_attr = if *done { r#" data-done="true""# } else { "" };
        let done_badge = if *done { r#"<span class="pill ok-p">Done</span>"# } else { "" };
        bars.push_str(&format!(
            r#"<button type=button class="tour-seg" data-tour-jump="{idx}" aria-current="{active}"{done_attr} aria-label="Step {} of 4: {title}"></button>"#,
            idx + 1
        ));
        panes.push_str(&format!(
            r#"<div class="tour-step" data-tour-step="{idx}" data-tour-target="{}" data-tour-href="{}"{hidden}>
              <div class="tour-step-h"><strong>{title}</strong>{done_badge}</div>
              <p>{copy}</p>
              <div class="tour-actions">
                <a class="btn btn-sm" href="{href}" data-tour-action>{action_lbl}</a>
                <span class="sp"></span>
                {}
                {}
              </div>
            </div>"#,
            html(target),
            html(href),
            if idx > 0 { r#"<button type=button class="btn btn-ghost btn-sm" data-tour-prev>Back</button>"# } else { "" },
            if idx + 1 < steps.len() {
                r#"<button type=button class="btn btn-primary btn-sm" data-tour-next>Next →</button>"#
            } else {
                r#"<button type=submit form="tour-done-form" class="btn btn-primary btn-sm">Done ✓</button>"#
            },
        ));
    }
    let next_path = if w.path.is_empty() { "/projects" } else { &w.path };
    format!(
        r#"<aside class="tour-dock" id="fb-tour" data-tour-default="{default_step}" aria-label="Guided walkthrough">
          <div class="tour-head">
            <span class="tour-badge">Quickstart</span>
            <span class="tour-count" id="fb-tour-count">Step {} / 4</span>
            <span class="sp"></span>
            <form id="tour-done-form" method=post action="/tour/complete" class="inline" data-tour-dismiss>
              <input type=hidden name=csrf value="{}">
              <input type=hidden name=next value="{}">
              <button type=submit class="btn btn-ghost btn-sm" aria-label="Skip walkthrough">Skip</button>
            </form>
          </div>
          <div class="tour-prog" role="tablist" aria-label="Walkthrough steps">{bars}</div>
          {panes}
        </aside>"#,
        default_step + 1,
        html(&w.csrf),
        html(next_path),
    )
}

fn stepper(current: usize) -> String {
    let mut steps = String::from(r#"<ol class="onb-steps" aria-label="Setup progress">"#);
    for (i, label) in ["Account", "Email", "Project"].iter().enumerate() {
        let step = i + 1;
        let (state, marker) = if step < current {
            (
                r#" class="onb-done""#,
                format!(r#"{}<span class="sr">Completed </span>"#, glyph("check")),
            )
        } else if step == current {
            (r#" aria-current="step""#, step.to_string())
        } else {
            ("", step.to_string())
        };
        steps.push_str(&format!(r#"<li{state}><span class="onb-mark">{marker}</span>{label}</li>"#));
    }
    steps.push_str("</ol>");
    steps
}

fn org_form(w: &Who, feedback: &str) -> String {
    let cancel = if w.orgs.is_empty() {
        "/projects".to_owned()
    } else {
        format!("/organizations{}", suffix(w))
    };
    let profile = if w.profile.is_empty() { &w.account.email } else { &w.profile };
    format!(
        r#"<div class="onb-wrap">
          <div class="head"><div>
            <h1>Create an organization</h1>
            <p>Group your projects and manage who can access them.</p>
          </div></div>
          <form class="card ov-card" method=post action="/organizations/new">
            {}
            <div class="ov-card-b">
              {feedback}
              <div class="fl">
                <label for=orgname>Organization name</label>
                <input class="in" id=orgname name=name maxlength=64 required placeholder="Acme Studio" autocomplete="organization">
              </div>
              <div class="av-cell onb-owner">
                <span class="av-sm" aria-hidden="true">{}</span>
                <span>{}</span><span class="pill">Owner</span>
              </div>
            </div>
            <div class="onb-foot">
              <a class="btn btn-ghost" href="{cancel}">Cancel</a>
              <button type=submit class="btn btn-primary">Create organization</button>
            </div>
          </form>
        </div>"#,
        field(w),
        initials(profile),
        html(&w.account.email)
    )
}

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

/// The one form that makes a project, wherever it is shown.
pub(super) fn project_form(cloud: &Cloud, w: &Who, draft: &Draft) -> String {
    let c = &cloud.config;
    let port = c.url_port.map(|p| format!(":{p}")).unwrap_or_default();
    let picked = if templates::find(draft.template).is_some() { draft.template } else { "blank" };
    let choice = |key: &str, name: &str, summary: &str| {
        format!(
            r#"<label class="prov-pick"><input type=radio name=template value="{key}"{}><span><b>{}</b><small>{}</small></span></label>"#,
            if key == picked { " checked" } else { "" },
            html(name),
            html(summary)
        )
    };
    let mut choices = choice("blank", "Blank", "An empty database");
    for t in &templates::TEMPLATES {
        choices.push_str(&choice(t.key, t.name, t.summary));
    }
    format!(
        r#"<form method=post action=/projects class="prov-body">{}
          <div class="fl">
            <label for=name>Project name</label>
            <div class="prov-form-row">
              <input class="in" id=name name=name required maxlength=64 value="{}" placeholder="My agent app" autocomplete=off>
              <button class="btn btn-primary">Create project{ARROW}</button>
            </div>
          </div>
          <fieldset class="prov-picks"><legend>Start from</legend>{choices}</fieldset>
          <p class="prov-note">Your project gets its own address when it's made: <code>{}://&lt;project&nbsp;id&gt;.{}{port}</code>. Renaming the project later doesn't change it.</p>
        </form>"#,
        field(w),
        html(draft.name),
        html(&c.url_scheme),
        html(&c.base_domain),
    )
}

pub(super) fn onboarding(cloud: &Cloud, w: &Who, m: Option<&str>, error: &str, draft: &Draft) -> Response<Out> {
    let feedback = notice(error, "err");
    if w.account.verified_at.is_some() {
        let body = format!(
            r#"<div class="onb-wrap">
              {}
              <div class="head"><div>
                <h1>Create your first project</h1>
                <p>Name it and you're in. You can invite teammates and rename your workspace any time.</p>
              </div></div>
              {feedback}
              <section class="card ov-card">{}</section>
            </div>"#,
            stepper(3),
            project_form(cloud, w, draft),
        );
        return page(cloud, StatusCode::OK, "Create your first project", Some(w), &body);
    }
    let sent = if m == Some("sent") {
        notice("A new verification link was sent.", "ok")
    } else {
        String::new()
    };
    let body = format!(
        r#"<div class="onb-wrap">
          {}
          <div class="head"><div>
            <h1>Confirm your email</h1>
            <p>Open the link we sent to <strong>{}</strong> to finish setting up your account.</p>
          </div></div>
          <div class="card ov-card">
            <div class="ov-card-b">
              {feedback}{sent}
              <p>Can’t find the email? Check your spam folder or request a new link.</p>
              <form method=post action="/verify/resend">{}<button class="btn">Resend verification email</button></form>
            </div>
            <div class="onb-foot">
              <form method=post action="/signout"><input type=hidden name=csrf value="{}"><button class="btn btn-ghost">Switch account</button></form>
              <a href="/projects" class="btn btn-primary">I’ve confirmed it</a>
            </div>
          </div>
        </div>"#,
        stepper(2),
        html(&w.account.email),
        field(w),
        html(&w.csrf)
    );
    page(cloud, StatusCode::OK, "Confirm your email", Some(w), &body)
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
    let msg = match flag {
        Some("saved") => notice("Changes saved.", "ok"),
        Some("duplicate") => notice("Choose a different organization name.", "err"),
        Some("invalid") => notice("Enter a name between 1 and 64 characters.", "err"),
        Some("missing") => notice("Enter an email address such as you@example.com.", "err"),
        Some("member") => notice("They're in this organization already. Change their role in the list.", "err"),
        Some("added") => notice("They're in. They see this organization the next time they open the console.", "ok"),
        Some("invited") => notice("Invite sent. They join when they sign up with that email.", "ok"),
        Some("unsent") => notice(
            "The invite is saved, but the email couldn't be sent. Send it again in a minute, or ask them to sign up here with that email.",
            "err",
        ),
        Some("many") => notice("Too many invites for now. Try again later.", "err"),
        Some("canceled") => notice("Invite canceled.", "ok"),
        Some("ended") => notice("Other sessions signed out.", "ok"),
        _ => String::new(),
    };
    let show = |title: &str, html: String| page(cloud, StatusCode::OK, title, Some(w), &format!("{msg}{html}"));
    let back = |path: &str, message: &str| {
        redirect(
            &format!("/{path}{q}{}m={message}", if q.is_empty() { "?" } else { "&" }),
            None,
        )
    };
    let hidden = field(w);
    match (method, parts) {
        (&Method::GET, ["help"]) => {
            let projects = w
                .active
                .as_ref()
                .and_then(|o| cloud.store().org_projects(id, o.id).ok())
                .unwrap_or_default();
            let sample_url = projects
                .first()
                .map(|p| cloud.config.project_url(&p.reference))
                .unwrap_or_else(|| format!("https://<project-ref>.{}", cloud.config.base_domain));
            let org_name = w.active.as_ref().map(|o| o.name.as_str()).unwrap_or("Personal");
            let org_role = w.active.as_ref().map(|o| o.role.as_str()).unwrap_or("owner");
            let awake_n = projects.iter().filter(|p| p.state == State::Awake).count();
            let (sleep_s, pause_s, delete_s) = (
                span(cloud.config.sleep_after_s),
                span(cloud.config.pause_after_s),
                span(cloud.config.delete_after_s),
            );
            // One rule everywhere: what the plan says, never a rule this server doesn't apply.
            let (retention, idle_rule, keep_rule) = if cloud.config.resident("free") {
                (
                    format!(
                        r#"No. Projects stay awake without traffic, so scheduled jobs keep running. Nothing is paused or deleted for being idle. A project goes away only when its owner deletes it on its <a href="/settings{q}">settings page</a>."#
                    ),
                    "Never, always awake".to_owned(),
                    "Until you delete it".to_owned(),
                )
            } else {
                (
                    format!(
                        r#"A project sleeps after <strong>{sleep_s}</strong> without requests and wakes on the next one. After <strong>{pause_s}</strong> it is paused and archived, and you can restore it from <a href="/projects{q}">Projects</a>. A paused project is deleted after <strong>{delete_s}</strong>. We email the owner before a pause and before a deletion."#
                    ),
                    format!("After {sleep_s}"),
                    format!("{delete_s} after a pause"),
                )
            };
            let console_url = cloud.config.console_url.trim_end_matches('/');
            let diag = format!(
                "Account: {} | Org: {} ({}) | Projects: {} ({} awake) | Console: {}",
                w.account.email,
                org_name,
                org_role,
                projects.len(),
                awake_n,
                console_url
            );
            return Ok(show(
                "Help",
                format!(
                    r##"<div class="head">
                      <div>
                        <h1>Help &amp; Reference</h1>
                        <p>Live endpoints, connection guides, lifecycle rules, and direct engineering support.</p>
                      </div>
                      <div class="head-act">
                        <input class="in" type="search" data-filter="#help-faq" placeholder="Filter topics…" aria-label="Filter help topics" style="width:220px;height:32px;font-size:var(--text-xs)">
                        <form method=post action="/tour/replay" class=inline>{hidden}<button class="btn btn-sm">Start walkthrough</button></form>
                        <a class="btn btn-sm" href="/account{q}#mcp">MCP setup</a>
                        <a class="btn btn-sm btn-primary" href="https://forkbase.tech/docs" rel="noreferrer" target="_blank">Documentation ↗</a>
                      </div>
                    </div>
                    <div class="set-grid">
                      <section class="card ov-card">
                        <div class="ov-card-h">
                          <h2>Guides &amp; Troubleshooting</h2>
                          <span class="sp"></span>
                          <span class="pill">7 topics</span>
                        </div>
                        <div class="help-faq" id="help-faq">
                          <details open data-filter-item="start quickstart first agent run sample approve held review begin guide">
                            <summary>How do I see my first agent change?</summary>
                            <div class="faq-a">
                              <ol>
                                <li>Open a project from <a href="/projects{q}">Projects</a>, or make one.</li>
                                <li>On its Overview page, choose <strong>Run the sample agent</strong>. It changes two rows in its own copy of your data.</li>
                                <li>Check the rows in Approvals, then choose <strong>Approve and merge</strong>. Only then does the change reach your data.</li>
                                <li>Choose <strong>Connect an agent</strong> and paste the prompt into Claude Code, Codex or Cursor.</li>
                              </ol>
                            </div>
                          </details>
                          <details data-filter-item="connect app rest api url anon key service key curl sdk">
                            <summary>How do I connect my app?</summary>
                            <div class="faq-a">
                              <p>Copy your project URL and keys from <a href="/settings{q}">Project settings</a>. Use the <strong>Anon key</strong> in client apps (enforces RLS) and keep the <strong>Service key</strong> on your server.</p>
                              <pre>curl "{sample_url}/rest/v1/items?select=*" \
  -H "apikey: &lt;YOUR_ANON_KEY&gt;" \
  -H "Authorization: Bearer &lt;YOUR_ANON_KEY&gt;"</pre>
                            </div>
                          </details>
                          <details data-filter-item="mcp oauth claude code cursor codex antigravity agent ai">
                            <summary>How do I connect Claude Code, Cursor, or Codex via MCP?</summary>
                            <div class="faq-a">
                              <p>Point your client at <code>{sample_url}/mcp</code>. OAuth 2.1 opens a browser approval screen with no static keys needed. For headless scripts, create a bearer token under <a href="/account{q}#mcp">Account → MCP connections</a>.</p>
                            </div>
                          </details>
                          <details data-filter-item="sleep offline paused wake archive restore delete awake idle lifecycle retention">
                            <summary>Do projects sleep or get deleted?</summary>
                            <div class="faq-a">
                              <p>{retention}</p>
                            </div>
                          </details>
                          <details data-filter-item="anon key service role key security rls row level security">
                            <summary>Anon key vs Service key</summary>
                            <div class="faq-a">
                              <p>The <strong>Anon key</strong> is safe in browsers and mobile apps and respects Row-Level Security. The <strong>Service key</strong> bypasses RLS and belongs only on trusted servers.</p>
                            </div>
                          </details>
                          <details data-filter-item="share project team organization invite member viewer admin owner">
                            <summary>How do I share projects with teammates?</summary>
                            <div class="faq-a">
                              <p>Invite them by email under <a href="/organizations{q}">Organization settings</a> as <strong>Viewer</strong> or <strong>Database admin</strong>. New people get a sign-up link and join when they confirm that email. Removing an admin revokes their sessions and MCP grants immediately.</p>
                            </div>
                          </details>
                          <details data-filter-item="session expired 401 403 sign in cookie dashboard">
                            <summary>Troubleshooting 401 / 403 errors</summary>
                            <div class="faq-a">
                              <p>Console and project dashboards share one rolling 30-day session on <code>{console_url}</code>. For API calls to <code>*.{base_domain}</code>, verify both <code>apikey</code> and <code>Authorization</code> headers.</p>
                            </div>
                          </details>
                        </div>
                      </section>
                      <div class="set-col">
                        <section class="card ov-card">
                          <div class="ov-card-h"><h2>Live Endpoints</h2><span class="sp"></span><a class="btn btn-sm" href="/settings{q}">Keys</a></div>
                          <div class="ov-card-b">
                            <div class="fl"><span>REST API</span><div class="secret"><code>{sample_url}/rest/v1</code><button hidden type=button class="copy" data-copy-text>Copy</button></div></div>
                            <div class="fl"><span>Project MCP</span><div class="secret"><code>{sample_url}/mcp</code><button hidden type=button class="copy" data-copy-text>Copy</button></div></div>
                            <div class="fl"><span>Control Plane MCP</span><div class="secret"><code>{console_url}/mcp</code><button hidden type=button class="copy" data-copy-text>Copy</button></div></div>
                          </div>
                        </section>
                        <section class="card ov-card">
                          <div class="ov-card-h">
                            <h2>Workspace Diagnostics</h2>
                            <span class="sp"></span>
                            <button type="button" class="btn btn-sm" hidden data-copy-value="{diag}">Copy</button>
                          </div>
                          <div class="ov-card-b">
                            <dl class="kv">
                              <dt>Organization</dt><dd>{org_name} <span class="muted">({org_role})</span></dd>
                              <dt>Projects</dt><dd class="mono">{proj_n} total · {awake_n} awake</dd>
                              <dt>Idle sleep</dt><dd>{idle_rule}</dd>
                              <dt>Data kept</dt><dd>{keep_rule}</dd>
                            </dl>
                          </div>
                        </section>
                        <section class="card ov-card">
                          <div class="ov-card-h"><h2>Direct Support</h2></div>
                          <div class="ov-card-b">
                            <div class="adm-code-row">
                              <code class="key">support@forkbase.tech</code>
                              <button type="button" class="btn btn-sm" hidden data-copy-value="support@forkbase.tech">Copy</button>
                            </div>
                            <div style="display:flex;gap:8px;flex-wrap:wrap">
                              <a class="btn btn-sm btn-primary" href="mailto:support@forkbase.tech?subject=Forkbase%20Cloud%20Support">Email support</a>
                              <a class="btn btn-sm" href="https://github.com/Abhishekxdg/forkbase/issues" rel="noreferrer" target="_blank">GitHub Issues ↗</a>
                            </div>
                          </div>
                        </section>
                      </div>
                    </div>"##,
                    sample_url = html(&sample_url),
                    org_name = html(org_name),
                    org_role = html(org_role),
                    proj_n = projects.len(),
                    console_url = html(console_url),
                    base_domain = html(&cloud.config.base_domain),
                    diag = html(&diag),
                ),
            ));
        }
        (&Method::POST, ["account", "revoke"]) => {
            let session = f("session").parse().unwrap_or(-1);
            if !cloud.store().revoke_session(id, session, &w.token_hash)? {
                return Ok(not_found(cloud));
            }
            return Ok(back("account", "saved"));
        }
        (&Method::POST, ["account", "mcp"]) => {
            let Some(org) = w.active.as_ref().filter(|o| o.admin()) else { return Ok(not_found(cloud)) };
            if !valid(name) { return Ok(back("account", "invalid")); }
            let write = f("access") == "admin";
            let token = cloud.store().issue_mcp(id, org.id, name, write, cloud.now())?;
            let Some(token) = token else { return Ok(not_found(cloud)) };
            return Ok(show("MCP token", format!(r#"<div class="head"><div><h1>MCP bearer token</h1><p>Copy this credential now. It will not be shown again and expires in 30 days.</p></div></div>
                <section class="card ov-card"><div class="ov-card-h"><h2>{}</h2><span class="sp"></span><span class="pill {}">{}</span></div><div class="ov-card-b">
                <div class="fl"><label for=mcpurl>Server URL</label><div class="secret"><code id=mcpurl>{}/mcp</code><button type=button hidden class="copy" data-copy-text>Copy</button></div></div>
                <div class="fl"><label for=mcptoken>Bearer token</label><div class="secret"><input readonly id=mcptoken value="{}"><button type=button hidden class="copy" data-copy-text>Copy</button></div></div>
                <p class="muted">Send it in the <code>Authorization: Bearer …</code> header. Keep it private.</p>
                <div><a class="btn btn-sm" href="/account{q}#mcp">Back to MCP connections</a></div></div></section>"#,
                html(&org.name),
                if write { "warn-p" } else { "info-p" },
                if write { "Full admin" } else { "Read only" },
                html(cloud.config.console_url.trim_end_matches('/')),
                token)));
        }
        (&Method::POST, ["account", "mcp", "revoke"]) => {
            let Some(org) = w.active.as_ref() else { return Ok(not_found(cloud)) };
            if !cloud.store().revoke_mcp(id, org.id, f("token").parse().unwrap_or(-1))? {
                return Ok(not_found(cloud));
            }
            return Ok(back("account", "saved"));
        }
        (&Method::POST, ["account", "mcp", "oauth", "revoke"]) => {
            let Some(org) = w.active.as_ref() else { return Ok(not_found(cloud)) };
            if !cloud.store().revoke_oauth_grant(id, org.id, f("grant").parse().unwrap_or(-1))? {
                return Ok(not_found(cloud));
            }
            return Ok(back("account", "saved"));
        }
        (&Method::GET, ["account"]) => {
            let now = cloud.now();
            let base_url = cloud.config.console_url.trim_end_matches('/');
            let mcp_url = format!("{base_url}/mcp");
            let meta_url = format!("{base_url}/.well-known/oauth-protected-resource/mcp");
            let mut mcp = String::new();
            if let Some(org) = w.active.as_ref().filter(|o| o.admin() && w.account.verified_at.is_some()) {
                let access = r#"<div class="fl"><label for=access>Project access</label><select class="in" name=access id=access>
                    <option value=read>Read metadata only · schemas, projects, branches, functions</option>
                    <option value=admin>Full admin · all APIs and SQL, including writes and deletes</option></select></div>"#;
                let oauth_grants = cloud.store().oauth_grants(id, org.id, now)?;
                let manual_tokens = cloud.store().mcp_tokens(id, org.id, now)?;
                let mut oauth_rows = String::new();
                for g in &oauth_grants {
                    let scope_pill = if g.writable {
                        r#"<span class="pill warn-p">Full admin</span>"#
                    } else {
                        r#"<span class="pill info-p">Read only</span>"#
                    };
                    let last = g.last_used_at.map(|t| age(now, t)).unwrap_or_else(|| "never".to_owned());
                    let exp = expires_in(now, g.expires_at);
                    oauth_rows.push_str(&format!(
                        r#"<tr>
                          <td><div class="av-cell"><span class="av-sm brand-av">{}</span><div><div class="t">{}</div><div class="sub">{}</div></div></div></td>
                          <td>{scope_pill}</td>
                          <td class="right num">{}</td>
                          <td class="right num">{last}</td>
                          <td class="right num">{exp}</td>
                          <td><div class="row-actions"><form method=post action="/account/mcp/oauth/revoke">{hidden}<input type=hidden name=grant value="{}"><button class="btn btn-sm">Revoke</button></form></div></td>
                        </tr>"#,
                        initials(&g.client_name),
                        html(&g.client_name),
                        html(&g.client_id),
                        age(now, g.created_at),
                        g.id
                    ));
                }
                let oauth_table = if oauth_rows.is_empty() {
                    r#"<p class="set-empty">No OAuth clients connected yet. Point Claude Code or Cursor at the server URL above to authorize.</p>"#.to_owned()
                } else {
                    format!(
                        r#"<div class="scroll"><table class="ov-table"><thead><tr><th>Client</th><th>Scope</th><th class="right">Connected</th><th class="right">Last used</th><th class="right">Expires</th><th></th></tr></thead><tbody>{oauth_rows}</tbody></table></div>"#
                    )
                };
                let mut token_rows = String::new();
                for (row, label, write, exp_at) in &manual_tokens {
                    let scope_pill = if *write {
                        r#"<span class="pill warn-p">Full admin</span>"#
                    } else {
                        r#"<span class="pill info-p">Read only</span>"#
                    };
                    token_rows.push_str(&format!(
                        r#"<tr>
                          <td><div class="t">{}</div></td>
                          <td>{scope_pill}</td>
                          <td class="right num">{}</td>
                          <td><div class="row-actions"><form method=post action="/account/mcp/revoke">{hidden}<input type=hidden name=token value="{row}"><button class="btn btn-sm">Revoke</button></form></div></td>
                        </tr>"#,
                        html(label),
                        expires_in(now, *exp_at)
                    ));
                }
                let token_table = if token_rows.is_empty() {
                    r#"<p class="set-empty">No personal bearer tokens created for this organization.</p>"#.to_owned()
                } else {
                    format!(
                        r#"<div class="scroll"><table class="ov-table"><thead><tr><th>Token name</th><th>Access</th><th class="right">Expires</th><th></th></tr></thead><tbody>{token_rows}</tbody></table></div>"#
                    )
                };
                let claude_cmd = format!("claude mcp add --transport http forkbase-cloud {mcp_url}");
                let cursor_json = format!(
                    "{{\n  \"mcpServers\": {{\n    \"forkbase-cloud\": {{\n      \"url\": \"{mcp_url}\"\n    }}\n  }}\n}}"
                );
                let codex_toml = format!(
                    "[mcp_servers.forkbase_cloud]\nurl = \"{mcp_url}\"\nbearer_token_env_var = \"FORKBASE_MCP_TOKEN\""
                );
                mcp.push_str(&format!(
                    r#"<section class="card ov-card" id=mcp>
                      <div class="ov-card-h">
                        <h2>MCP connections</h2>
                        <span class="sp"></span>
                        <span class="pill brand">OAuth 2.1 + PKCE</span>
                      </div>
                      <div class="ov-card-b">
                        <div class="cols2">
                          <div class="fl"><span>MCP server URL ({})</span><div class="secret"><code>{}</code><button hidden type=button class="copy" data-copy-text>Copy</button></div></div>
                          <div class="fl"><span>OAuth discovery metadata</span><div class="secret"><code>{}</code><button hidden type=button class="copy" data-copy-text>Copy</button></div></div>
                        </div>
                        <div class="mcp-split">
                          <div class="mcp-setup" data-tabs>
                            <div class="mcp-setup-bar">
                              <div class="sh-tabs" role="tablist" aria-label="MCP client setup">
                                <button type=button class="tab" role="tab" data-tab="claude" aria-selected="true">Claude Code (OAuth)</button>
                                <button type=button class="tab" role="tab" data-tab="cursor" aria-selected="false">Cursor (OAuth)</button>
                                <button type=button class="tab" role="tab" data-tab="codex" aria-selected="false">Codex (Bearer)</button>
                              </div>
                            </div>
                            <div data-tab-panel="claude">
                              <div class="mcp-pane-head"><span class="muted mono">Terminal · OAuth 2.1 auto-discovery</span><button type=button hidden class="copy" data-copy-value="{}">Copy</button></div>
                              <pre class="code">{}</pre>
                            </div>
                            <div data-tab-panel="cursor" hidden>
                              <div class="mcp-pane-head"><span class="muted mono">.cursor/mcp.json · OAuth 2.1</span><button type=button hidden class="copy" data-copy-value="{}">Copy</button></div>
                              <pre class="code">{}</pre>
                            </div>
                            <div data-tab-panel="codex" hidden>
                              <div class="mcp-pane-head"><span class="muted mono">~/.codex/config.toml · Bearer token</span><button type=button hidden class="copy" data-copy-value="{}">Copy</button></div>
                              <pre class="code">{}</pre>
                            </div>
                          </div>
                          <div class="mcp-token-box">
                            <h3>Issue personal bearer token</h3>
                            <p class="muted" style="margin:0;font-size:var(--text-xs)">For CI runners or headless clients without a browser OAuth flow. Expires in 30 days.</p>
                            <form method=post action="/account/mcp" class="mcp-token-stack">{hidden}
                              <div class="fl"><label for=client>Client name</label><input class="in" id=client name=name required maxlength=64 placeholder="CI runner or headless client"></div>
                              {access}
                              <button class="btn btn-primary">Create bearer token</button>
                            </form>
                          </div>
                        </div>
                      </div>
                      <div class="cols2" style="border-top:1px solid var(--border);gap:0">
                        <div style="border-right:1px solid var(--border)">
                          <div class="ov-card-h"><h2>Connected OAuth apps</h2><span class="sp"></span><span class="pill">{}</span></div>
                          {oauth_table}
                        </div>
                        <div>
                          <div class="ov-card-h"><h2>Personal bearer tokens</h2><span class="sp"></span><span class="pill">{}</span></div>
                          {token_table}
                        </div>
                      </div>
                    </section>"#,
                    html(&org.name),
                    html(&mcp_url),
                    html(&meta_url),
                    html(&claude_cmd),
                    html(&claude_cmd),
                    html(&cursor_json),
                    html(&cursor_json),
                    html(&codex_toml),
                    html(&codex_toml),
                    oauth_grants.len(),
                    manual_tokens.len(),
                ));
            }
            let session_list = cloud.store().active_sessions(id, now, &w.token_hash)?;
            let mut session_rows = String::new();
            for (row, created, _, current) in &session_list {
                let status = if *current {
                    r#"<span class="pill ok-p dot-p">This session</span>"#
                } else {
                    r#"<span class="pill">Active</span>"#
                };
                let control = if *current {
                    String::new()
                } else {
                    format!(
                        r#"<form method=post action="/account/revoke">{hidden}<input type=hidden name=session value="{row}"><button class="btn btn-sm">Sign out</button></form>"#
                    )
                };
                session_rows.push_str(&format!(
                    r#"<tr><td><div class="t">Signed in {}</div></td><td>{status}</td><td><div class="row-actions">{control}</div></td></tr>"#,
                    age(now, *created)
                ));
            }
            let verified_pill = if w.account.verified_at.is_some() {
                r#"<span class="pill ok-p dot-p">Verified</span>"#
            } else {
                r#"<span class="pill warn-p dot-p">Unverified</span>"#
            };
            let auth_label = if cloud.clerk.is_some() { "Clerk" } else { "Password" };
            let display_name = if w.profile.is_empty() { &w.account.email } else { &w.profile };
            let pwd_btn = if cloud.clerk.is_some() {
                String::new()
            } else {
                r#"<a class="btn btn-sm" href="/forgot">Reset password</a>"#.to_owned()
            };
            return Ok(show(
                "Account settings",
                format!(
                    r#"<div class="head">
                      <div><h1>Account settings</h1><p>Identity, browser sessions, and MCP OAuth connections.</p></div>
                      <span class="sp"></span>
                      <div class="head-act">{verified_pill}</div>
                    </div>
                    <div class="set-grid-eq">
                      <section class="card ov-card">
                        <div class="ov-card-h"><h2>Profile</h2><span class="sp"></span><span class="pill">{auth_label}</span></div>
                        <div class="set-row">
                          <div><b>Identity</b><p>Avatar and email used across workspaces.</p></div>
                          <div class="profile-row">
                            <span class="av-lg">{}</span>
                            <div class="profile-meta"><strong>{}</strong><span class="mono">{}</span></div>
                          </div>
                        </div>
                        <div class="set-row">
                          <div><b>Display name</b><p>Shown in organization menus and audit logs.</p></div>
                          <form method=post action="/account" class="set-inline-form">{hidden}
                            <input class="in" id=display name=name aria-label="Display name" value="{}" required maxlength=64 autocomplete=name placeholder="Your name">
                            <button class="btn btn-primary">Save</button>
                          </form>
                        </div>
                      </section>
                      <section class="card ov-card">
                        <div class="ov-card-h">
                          <h2>Active sessions</h2>
                          <span class="sp"></span>
                          <div class="head-act">
                            {pwd_btn}
                            <form method=post action="/account/sessions" class="inline">{hidden}<button class="btn btn-sm">Sign out others</button></form>
                          </div>
                        </div>
                        <div class="scroll"><table class="ov-table"><thead><tr><th>Started</th><th>Status</th><th class="right"></th></tr></thead><tbody>{session_rows}</tbody></table></div>
                      </section>
                    </div>
                    {mcp}"#,
                    initials(display_name),
                    html(display_name),
                    html(&w.account.email),
                    html(&w.profile),
                ),
            ));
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
            return Ok(page(
                cloud,
                StatusCode::OK,
                "New organization",
                Some(w),
                &org_form(w, &msg),
            ));
        }
        (&Method::POST, ["organizations", "new"]) if w.account.verified_at.is_some() => {
            if !valid(name) {
                return Ok(back("organizations/new", "invalid"));
            }
            if !cloud.limits.allow(&format!("org:{id}"), 20, 3600, cloud.now()) {
                return Ok(show(
                    "New organization",
                    notice("Too many attempts. Try again in an hour.", "err"),
                ));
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
    let projects = cloud.store().org_projects(id, org.id)?;
    let n = projects.len();
    let awake = projects.iter().filter(|p| state_of(cloud, p) == "awake").count();
    let asleep = projects.iter().filter(|p| state_of(cloud, p) == "asleep").count();
    let paused = projects.iter().filter(|p| state_of(cloud, p) == "paused").count();
    let limit = cloud.config.max_projects_per_account;
    let used_opt = if owner { Some(cloud.store().quota_used(org.owner)?) } else { None };
    let capacity = match used_opt {
        Some(used) => format!("{used} of {limit} project slots used across your organizations."),
        None => format!("Projects in this organization: {n}. The owner manages plan limits."),
    };
    let org_name = html(&org.name);
    let now = cloud.now();
    let runtime_label = if cloud.config.local_development {
        "Local native"
    } else if cloud.config.runtime == crate::saas::config::RuntimeKind::Native {
        "Native"
    } else {
        "Docker isolated"
    };
    Ok(match parts {
        ["settings"] => {
            let mut trs = String::new();
            for p in &projects {
                let r = html(&p.reference);
                let url = html(&cloud.config.project_url(&p.reference));
                let st = state_of(cloud, p);
                let filter_key = html(&format!("{} {} {}", p.name, p.reference, st));
                let open_btn = if org.admin() && matches!(p.state, State::Awake | State::Asleep) {
                    format!(
                        r#"<form method=post action="/projects/{r}/open" class=inline>{hidden}<button class="btn btn-sm">Dashboard</button></form>"#
                    )
                } else {
                    String::new()
                };
                trs.push_str(&format!(
                    r#"<tr data-filter-item="{filter_key}" data-state="{st}">
                      <td><div class="av-cell"><span class="av-sm brand-av">{}</span><div><div class="t">{}</div><div class="sub">{r}</div></div></div></td>
                      <td>{}</td>
                      <td><div class="secret" style="height:var(--control-sm);padding-left:10px"><code>{url}</code><button type=button hidden class="copy" style="height:24px" data-copy-value="{url}">Copy</button></div></td>
                      <td class="right num">{}</td>
                      <td><div class="row-actions">{open_btn}<a class="btn btn-primary btn-sm" href="/projects/{r}">Configure</a></div></td>
                    </tr>"#,
                    initials(&p.name),
                    html(&p.name),
                    pill(&st),
                    age(now, p.last_active),
                ));
            }
            let table_body = if trs.is_empty() {
                format!(
                    r#"<div class="empty">{}<b>No projects in {org_name}</b><p>Create a project to configure API credentials, database endpoints, and MCP access.</p><a class="btn btn-primary btn-sm" href="/projects{q}">Go to Projects</a></div>"#,
                    glyph("db")
                )
            } else {
                format!(
                    r#"<div class="scroll"><table class="ov-table" id="settings-projects"><thead><tr><th>Project</th><th>State</th><th>Endpoint</th><th class="right">Last active</th><th></th></tr></thead><tbody>{trs}</tbody></table></div>"#
                )
            };
            let slot_val = used_opt.map(|u| format!("{u}/{limit}")).unwrap_or_else(|| format!("{n}"));
            show(
                "Project settings",
                format!(
                    r##"<div class="head">
                      <div><h1>Project settings</h1><p>Inspect endpoints, reveal API keys, rename, or delete projects in <strong>{org_name}</strong>.</p></div>
                      <span class="sp"></span>
                      <div class="head-act"><a class="btn btn-primary btn-sm" href="/projects{q}#new">New project</a></div>
                    </div>
                    <div class="card kpis">
                      <div class="kpi"><span class="kpi-l">Projects</span><span class="kpi-v">{n}</span><span class="kpi-s">In {org_name}</span></div>
                      <div class="kpi"><span class="kpi-l">Awake</span><span class="kpi-v ok">{awake}</span><span class="kpi-s">Serving live traffic</span></div>
                      <div class="kpi"><span class="kpi-l">Asleep / Paused</span><span class="kpi-v">{asleep} / {paused}</span><span class="kpi-s">Wake on request or restore</span></div>
                      <div class="kpi"><span class="kpi-l">Plan slots</span><span class="kpi-v">{slot_val}</span><span class="kpi-s">{runtime_label} runtime</span></div>
                    </div>
                    <section class="card ov-card">
                      <div class="ov-card-h">
                        <h2>Projects in {org_name}</h2>
                        <div class="chip-group" role="group" aria-label="Filter by state">
                          <button type=button class="chip-btn" data-state-filter="#settings-projects" data-state-value="all" aria-pressed="true">All ({n})</button>
                          <button type=button class="chip-btn" data-state-filter="#settings-projects" data-state-value="awake" aria-pressed="false">Awake ({awake})</button>
                          <button type=button class="chip-btn" data-state-filter="#settings-projects" data-state-value="asleep" aria-pressed="false">Asleep ({asleep})</button>
                          <button type=button class="chip-btn" data-state-filter="#settings-projects" data-state-value="paused" aria-pressed="false">Paused ({paused})</button>
                        </div>
                        <span class="sp"></span>
                        <label class="field" style="width:230px;height:var(--control-sm)">{}<input type="search" placeholder="Filter projects…" aria-label="Filter projects" data-filter="#settings-projects"></label>
                      </div>
                      {table_body}
                    </section>"##,
                    glyph("search"),
                ),
            )
        }
        ["usage"] => {
            cloud.flush_traffic()?;
            let first = (now / 3600).saturating_sub(23);
            let traffic = cloud.store().traffic(id, org.id, None, first)?;
            let requests: u64 = traffic.iter().map(|(_, reqs, _)| *reqs).sum();
            let errors: u64 = traffic.iter().map(|(_, _, errs)| *errs).sum();
            let successful = requests.saturating_sub(errors);
            let err_rate = if requests > 0 {
                format!("{:.1}%", (errors as f64 / requests as f64) * 100.0)
            } else {
                "0.0%".to_owned()
            };
            let err_tone = if errors > 0 { "warn" } else { "ok" };
            let chart_svg = render_traffic_chart(first, &traffic);
            let req_spark = render_sparkline(first, &traffic, false, "var(--chart-1)");
            let err_spark = render_sparkline(first, &traffic, true, "var(--destructive)");
            let peak = traffic.iter().map(|(_, r, _)| *r).max().unwrap_or(0);

            let mut proj_rows = String::new();
            let mut attn_items = String::new();
            for p in &projects {
                let st = state_of(cloud, p);
                let p_traffic = cloud.store().traffic(id, org.id, Some(&p.reference), first)?;
                let p_reqs: u64 = p_traffic.iter().map(|(_, r, _)| *r).sum();
                let p_errs: u64 = p_traffic.iter().map(|(_, _, e)| *e).sum();
                let share = if requests > 0 {
                    ((p_reqs as f64 / requests as f64) * 100.0).round() as usize
                } else {
                    0
                };
                let p_rate = if p_reqs > 0 {
                    format!("{:.1}%", (p_errs as f64 / p_reqs as f64) * 100.0)
                } else {
                    "—".to_owned()
                };
                if st == "paused" || st == "failed" || p_errs > 0 {
                    let note = if st == "paused" {
                        "Paused in archive".to_owned()
                    } else if st == "failed" {
                        "Failed to start".to_owned()
                    } else {
                        format!("{p_errs} error response(s) in 24h")
                    };
                    attn_items.push_str(&format!(
                        r#"<li><div><div class="t">{}</div><div class="muted" style="font-size:var(--text-xs)">{note}</div></div><a class="btn btn-sm" href="/projects/{}">Inspect</a></li>"#,
                        html(&p.name),
                        html(&p.reference),
                    ));
                }
                proj_rows.push_str(&format!(
                    r#"<tr>
                      <td><div class="av-cell"><span class="av-sm brand-av">{}</span><div><div class="t">{}</div><div class="sub">{}</div></div></div></td>
                      <td>{}</td>
                      <td><span class="q-bar"><i style="width:{share}%"></i></span></td>
                      <td class="right num">{p_reqs}</td>
                      <td class="right num">{p_errs}</td>
                      <td class="right num">{p_rate}</td>
                      <td class="right num">{}</td>
                      <td><div class="row-actions"><a class="btn btn-sm" href="/projects/{}">Settings</a></div></td>
                    </tr>"#,
                    initials(&p.name),
                    html(&p.name),
                    html(&p.reference),
                    pill(&st),
                    age(now, p.last_active),
                    html(&p.reference),
                ));
            }
            let attn_body = if attn_items.is_empty() {
                format!(
                    r#"<div class="attn-none">{}<span>Nothing needs you.</span></div>"#,
                    glyph("checkc")
                )
            } else {
                format!(r#"<ul class="attn-list">{attn_items}</ul>"#)
            };
            let proj_table = if proj_rows.is_empty() {
                format!(
                    r#"<div class="empty">{}<b>No project telemetry yet</b><p>Create a project in {org_name} to track hourly requests and error rates.</p></div>"#,
                    glyph("activity")
                )
            } else {
                format!(
                    r#"<div class="scroll"><table class="ov-table"><thead><tr><th>Project</th><th>State</th><th>Share</th><th class="right">24h Requests</th><th class="right">4xx / 5xx</th><th class="right">Error rate</th><th class="right">Last active</th><th></th></tr></thead><tbody>{proj_rows}</tbody></table></div>"#
                )
            };
            let pct = used_opt
                .map(|u| ((u.min(limit) as f64 / limit.max(1) as f64) * 100.0).round() as usize)
                .unwrap_or(0);
            let slot_val = used_opt.map(|u| format!("{u}/{limit}")).unwrap_or_else(|| format!("{n}"));
            show(
                "Usage",
                format!(
                    r#"<div class="head">
                      <div><h1>Usage</h1><p>Real-time project states, 24-hour API traffic, and account slot utilization for <strong>{org_name}</strong>.</p></div>
                      <span class="sp"></span>
                      <div class="head-act"><span class="pill">{runtime_label}</span><a class="btn btn-sm" href="/billing{q}">Plan &amp; limits</a></div>
                    </div>
                    <div class="card kpis">
                      <div class="kpi"><span class="kpi-l">Requests · 24h</span><span class="kpi-v">{requests}</span><span class="kpi-s">Peak {peak} req/hr</span>{req_spark}</div>
                      <div class="kpi"><span class="kpi-l">Error rate</span><span class="kpi-v {err_tone}">{err_rate}</span><span class="kpi-s">{errors} 4xx/5xx responses</span>{err_spark}</div>
                      <div class="kpi"><span class="kpi-l">Projects</span><span class="kpi-v">{n}</span><span class="kpi-s">{awake} awake · {asleep} asleep · {paused} paused</span></div>
                      <div class="kpi"><span class="kpi-l">Account capacity</span><span class="kpi-v">{slot_val}</span><span class="kpi-s">Free plan · {pct}% used</span></div>
                    </div>
                    <div class="ov-grid">
                      <section class="card ov-card">
                        <div class="ov-card-h">
                          <h2>Traffic · Last 24 hours</h2>
                          <span class="sp"></span>
                          <span class="pill">Hourly buckets</span>
                        </div>
                        <div class="ov-card-b">
                          <div class="chart-legend">
                            <span><i style="background:var(--chart-1)"></i>OK ({successful})</span>
                            <span><i style="background:var(--destructive)"></i>4xx / 5xx errors ({errors})</span>
                          </div>
                          {chart_svg}
                          <p class="muted" style="margin:0;font-size:var(--text-xs)">Includes the current hour. Health checks and dashboard pages are excluded.</p>
                        </div>
                      </section>
                      <section class="card ov-card">
                        <div class="ov-card-h"><h2>Needs attention</h2></div>
                        {attn_body}
                      </section>
                    </div>
                    <section class="card ov-card">
                      <div class="ov-card-h"><h2>Per-project breakdown</h2></div>
                      {proj_table}
                    </section>
                    <section class="card ov-card">
                      <div class="ov-card-h"><h2>Account capacity</h2><span class="sp"></span><span class="pill brand">Free plan</span></div>
                      <div class="ov-card-b">
                        <div class="quota" style="margin:0"><span>{capacity}</span><b>{slot_val}</b></div>
                        <div class="meter"><div style="width:{pct}%"></div></div>
                      </div>
                    </section>"#
                ),
            )
        }
        ["billing"] => {
            let c = &cloud.config;
            let pct = used_opt
                .map(|u| ((u.min(limit) as f64 / limit.max(1) as f64) * 100.0).round() as usize)
                .unwrap_or(0);
            let slot_val = used_opt.map(|u| format!("{u} / {limit}")).unwrap_or_else(|| format!("{n} in org"));
            let resident = c.resident("free");
            let sleep_policy = if resident {
                "Disabled".to_owned()
            } else {
                span(c.sleep_after_s)
            };
            let pause_policy = if resident {
                "Manual only".to_owned()
            } else {
                span(c.pause_after_s)
            };
            let retention = if resident { "Until restored or deleted".to_owned() } else { span(c.delete_after_s) };
            let lifecycle = if resident {
                "<strong>Always awake</strong><span>Scheduled jobs run even without web traffic.</span>"
            } else {
                "<strong>Idle sleep</strong><span>Sleeping projects wake on request.</span>"
            };
            let chk = glyph("check");
            show(
                "Billing",
                format!(
                    r#"<div class="head">
                      <div><h1>Billing</h1><p>Plan allowance, resource lifecycle policy, and invoice history for <strong>{org_name}</strong>.</p></div>
                      <span class="sp"></span>
                      <div class="head-act"><span class="pill ok-p dot-p">Free plan active</span><a class="btn btn-sm" href="/usage{q}">View usage</a></div>
                    </div>
                    <div class="ov-grid">
                      <section class="card ov-card">
                        <div class="ov-card-h"><h2>Free plan</h2><span class="sp"></span><span class="pill brand">$0 / month</span></div>
                        <div class="ov-card-b">
                          <p class="muted" style="margin:0">{org_name} shares the owner’s free project allowance. No payment method required.</p>
                          <div>
                            <div class="quota" style="margin:0 0 8px"><span>Project slot usage</span><b>{slot_val}</b></div>
                            <div class="meter"><div style="width:{pct}%"></div></div>
                          </div>
                          <div class="feat-list">
                            <div class="feat-item">{chk}<div><strong>Dedicated Chronos engine</strong><span>Isolated database, auth, storage &amp; realtime per project.</span></div></div>
                            <div class="feat-item">{chk}<div><strong>Agent forks &amp; merge policies</strong><span>Every agent run writes on an isolated fork with undo.</span></div></div>
                            <div class="feat-item">{chk}<div><strong>OAuth 2.1 + MCP gateway</strong><span>Connect Claude Code, Cursor, or Codex directly to orgs.</span></div></div>
                            <div class="feat-item">{chk}<div>{lifecycle}</div></div>
                          </div>
                        </div>
                      </section>
                      <section class="card ov-card">
                        <div class="ov-card-h"><h2>Plan limits &amp; lifecycle</h2></div>
                        <div class="scroll">
                          <table class="ov-table">
                            <tbody>
                              <tr><td>Project slots</td><td class="right num">{limit} per account</td></tr>
                              <tr><td>Runtime mode</td><td class="right num">{runtime_label}</td></tr>
                              <tr><td>Idle sleep</td><td class="right num">{sleep_policy}</td></tr>
                              <tr><td>Archive / pause</td><td class="right num">{pause_policy}</td></tr>
                              <tr><td>Paused retention</td><td class="right num">{retention}</td></tr>
                              <tr><td>Payment method</td><td class="right num">None required</td></tr>
                            </tbody>
                          </table>
                        </div>
                      </section>
                    </div>
                    <section class="card ov-card">
                      <div class="ov-card-h"><h2>Invoices</h2><span class="sp"></span><span class="pill">$0.00 due</span></div>
                      <div class="empty">{}<b>No invoices yet</b><p>The free plan generates no invoices. Usage stays within your included allowance.</p></div>
                    </section>"#,
                    glyph("billing")
                ),
            )
        }
        ["organizations"] => {
            let member_list = cloud.store().members(org.id)?;
            let mut org_switch_items = String::new();
            for o in &w.orgs {
                let is_cur = o.id == org.id;
                let action = if is_cur {
                    r#"<span class="pill ok-p dot-p">Active</span>"#.to_owned()
                } else {
                    format!(r#"<a class="btn btn-sm" href="/organizations?org={}">Switch</a>"#, o.id)
                };
                org_switch_items.push_str(&format!(
                    r#"<div class="org-item">
                      <div class="org-item-meta">
                        <span class="org-ic">{}</span>
                        <div style="min-width:0"><strong>{}</strong><span>{}</span></div>
                      </div>
                      {action}
                    </div>"#,
                    initials(&o.name),
                    html(&o.name),
                    html(&o.role),
                ));
            }
            let general_card = if owner {
                format!(
                    r#"<section class="card ov-card">
                      <div class="ov-card-h"><h2>General</h2><span class="sp"></span>{}</div>
                      <div class="ov-card-b">
                        <div class="fl">
                          <label for=orgname>Organization name</label>
                          <form method=post action="/organizations/rename" class="set-inline-form">{hidden}
                            <input class="in" id=orgname name=name aria-label="Organization name" value="{org_name}" required maxlength=64 placeholder="Organization name">
                            <button class="btn btn-primary">Save</button>
                          </form>
                        </div>
                      </div>
                    </section>"#,
                    role_pill(&org.role),
                )
            } else {
                format!(
                    r#"<section class="card ov-card">
                      <div class="ov-card-h"><h2>{org_name}</h2><span class="sp"></span>{}</div>
                      <div class="ov-card-b"><p class="muted" style="margin:0">Your role is <strong>{}</strong>. Only the organization owner can rename this workspace or manage members.</p></div>
                    </section>"#,
                    role_pill(&org.role),
                    html(&org.role),
                )
            };
            let members_card = if owner {
                let mut m_rows = String::new();
                for (member, email, role) in &member_list {
                    let acts = if *member != id {
                        let (next, label) = if role == "admin" {
                            ("viewer", "Make viewer")
                        } else {
                            ("admin", "Make admin")
                        };
                        format!(
                            r#"<form method=post action="/organizations/role" class=inline>{hidden}<input type=hidden name=member value="{member}"><input type=hidden name=role value="{next}"><button class="btn btn-sm">{label}</button></form>
                            <form method=post action="/organizations/remove" class=inline>{hidden}<input type=hidden name=member value="{member}"><button class="btn btn-danger btn-sm">Remove</button></form>"#
                        )
                    } else {
                        r#"<span class="muted">You</span>"#.to_owned()
                    };
                    m_rows.push_str(&format!(
                        r#"<tr>
                          <td><div class="av-cell"><span class="av-sm {}">{}</span><div class="t">{}</div></div></td>
                          <td>{}</td>
                          <td><div class="row-actions">{acts}</div></td>
                        </tr>"#,
                        if role == "owner" { "brand-av" } else { "" },
                        initials(email),
                        html(email),
                        role_pill(role),
                    ));
                }
                let invites = cloud.store().invites(org.id)?;
                let mut i_rows = String::new();
                for i in &invites {
                    let expired = i.expires_at <= now;
                    i_rows.push_str(&format!(
                        r#"<tr>
                          <td><div class="av-cell"><span class="av-sm">{}</span><div><div class="t">{}</div><div class="sub">{}</div></div></div></td>
                          <td>{}</td>
                          <td><div class="row-actions">
                            <form method=post action="/organizations/members" class=inline>{hidden}<input type=hidden name=email value="{}"><input type=hidden name=role value="{}"><button class="btn btn-sm">Send again</button></form>
                            <form method=post action="/organizations/uninvite" class=inline>{hidden}<input type=hidden name=invite value="{}"><button class="btn btn-danger btn-sm">Cancel</button></form>
                          </div></td>
                        </tr>"#,
                        initials(&i.email),
                        html(&i.email),
                        if expired {
                            "Invite expired".to_owned()
                        } else {
                            format!("<span>Invited {}, {} left</span>", age(now, i.created_at).to_lowercase(), span(i.expires_at - now))
                        },
                        role_pill(&i.role),
                        html(&i.email),
                        html(&i.role),
                        i.id,
                    ));
                }
                let invite_table = if i_rows.is_empty() {
                    String::new()
                } else {
                    format!(
                        r#"<div class="ov-card-h" style="border-top:1px solid var(--border)"><h2>Waiting to join</h2><span class="sp"></span><span class="pill">{}</span></div>
                        <div class="scroll"><table class="ov-table"><thead><tr><th>Email</th><th>Role</th><th class="right"></th></tr></thead><tbody>{i_rows}</tbody></table></div>"#,
                        invites.len()
                    )
                };
                format!(
                    r#"<section class="card ov-card">
                      <div class="ov-card-h"><h2>Members</h2><span class="sp"></span><span class="pill">{}</span></div>
                      <div class="scroll"><table class="ov-table"><thead><tr><th>Account</th><th>Role</th><th class="right"></th></tr></thead><tbody>{m_rows}</tbody></table></div>
                      {invite_table}
                      <div class="ov-card-h" style="border-top:1px solid var(--border)"><h2>Invite a teammate</h2></div>
                      <div class="ov-card-b">
                        <form method=post action="/organizations/members" class="mcp-token-form">{hidden}
                          <div class="fl"><label for=member>Email</label><input class="in" id=member name=email type=email required placeholder="teammate@example.com"></div>
                          <div class="fl"><label for=role>Role</label><select class="in" name=role id=role><option value=viewer>Viewer · read-only endpoints &amp; status</option><option value=admin>Database admin · dashboards, keys &amp; MCP</option></select></div>
                          <button class="btn btn-primary">Send invite</button>
                        </form>
                        <p class="muted" style="margin:0;font-size:var(--text-xs)">New people get a sign-up link by email. Removing a member revokes their sessions, dashboard grants, and MCP tokens immediately.</p>
                      </div>
                    </section>"#,
                    member_list.len(),
                )
            } else {
                String::new()
            };
            let mut org_proj_rows = String::new();
            for p in &projects {
                let pr = html(&p.reference);
                let state_cls = match p.state {
                    State::Awake => "awake",
                    State::Paused => "paused",
                    State::Failed | State::Deleted => "failed",
                    _ => "",
                };
                org_proj_rows.push_str(&format!(
                    r#"<tr>
                      <td><a href="/projects/{pr}" style="font-weight:600;text-decoration:none">{}</a><div class="muted mono" style="font-size:var(--text-xs)">{pr}</div></td>
                      <td><span class="pill {state_cls}">{}</span></td>
                      <td class="mono muted">{}</td>
                      <td style="text-align:right;white-space:nowrap"><a class="btn btn-sm" href="/projects/{pr}">Settings</a></td>
                    </tr>"#,
                    html(&p.name),
                    p.state.as_str(),
                    html(&p.plan),
                ));
            }
            if org_proj_rows.is_empty() {
                org_proj_rows.push_str(r#"<tr><td colspan=4 class="set-empty" style="text-align:center">No projects in this organization yet.</td></tr>"#);
            }
            let projects_word = if n == 1 { "project" } else { "projects" };
            let members_word = if member_list.len() == 1 { "member" } else { "members" };
            let mcp_gateway = format!("{}/mcp", cloud.config.console_url.trim_end_matches('/'));
            let body = format!(
                r#"<div class="head">
                  <div><h1>Organization settings</h1><p>{org_name} · {n} {projects_word} ({awake} awake) · {} {members_word}</p></div>
                  <span class="sp"></span>
                  <div class="head-act">
                    <a class="btn btn-sm" href="/projects{q}">Projects</a>
                    <a class="btn btn-primary btn-sm" href="/organizations/new{q}">{}New organization</a>
                  </div>
                </div>
                <div class="set-grid">
                  <div class="set-col">
                    {members_card}
                    <section class="card ov-card">
                      <div class="ov-card-h"><h2>Organization projects</h2><span class="sp"></span><span class="pill">{n}</span></div>
                      <div class="scroll"><table class="ov-table"><thead><tr><th>Project</th><th>State</th><th>Plan</th><th class="right"></th></tr></thead><tbody>{org_proj_rows}</tbody></table></div>
                    </section>
                  </div>
                  <div class="set-col">
                    {general_card}
                    <section class="card ov-card">
                      <div class="ov-card-h"><h2>Organizations</h2><span class="sp"></span><span class="pill">{}</span></div>
                      <div class="org-list">{org_switch_items}</div>
                    </section>
                    <section class="card ov-card">
                      <div class="ov-card-h"><h2>Organization MCP gateway</h2><span class="sp"></span><a class="btn btn-sm" href="/account{q}#mcp">Manage</a></div>
                      <div class="ov-card-b">
                        <div class="secret"><code>{}</code><button hidden type=button class="copy" data-copy-text>Copy</button></div>
                        <p class="muted" style="margin:0;font-size:var(--text-xs)">Database admins and owners can authorize OAuth 2.1 MCP clients against all projects in {org_name}.</p>
                      </div>
                    </section>
                  </div>
                </div>"#,
                member_list.len(),
                glyph("plus"),
                w.orgs.len(),
                html(&mcp_gateway),
            );
            show("Organization settings", body)
        }
        _ => not_found(cloud),
    })
}

fn role_pill(role: &str) -> String {
    match role {
        "owner" => r#"<span class="pill brand">Owner</span>"#.to_owned(),
        "admin" => r#"<span class="pill info-p">Database admin</span>"#.to_owned(),
        _ => r#"<span class="pill">Viewer</span>"#.to_owned(),
    }
}

fn expires_in(now: u64, expires_at: u64) -> String {
    let rem = expires_at.saturating_sub(now);
    if rem == 0 {
        "expired".to_owned()
    } else if rem < 3600 {
        format!("in {}m", (rem / 60).max(1))
    } else if rem < 86400 {
        format!("in {}h", rem / 3600)
    } else {
        format!("in {}d", rem / 86400)
    }
}

fn render_traffic_chart(first_hour: u64, traffic: &[(u64, u64, u64)]) -> String {
    let mut map = HashMap::new();
    for &(h, reqs, errs) in traffic {
        map.insert(h, (reqs, errs));
    }
    let max_val = traffic.iter().map(|(_, r, _)| *r).max().unwrap_or(0).max(4);
    let w = 720.0_f64;
    let h = 152.0_f64;
    let pad_l = 36.0_f64;
    let pad_b = 22.0_f64;
    let plot_w = w - pad_l - 8.0;
    let plot_h = h - pad_b - 8.0;
    let step = plot_w / 24.0;
    let bar_w = (step * 0.62).max(6.0);

    let mut svg = format!(r#"<svg class="bar-svg" viewBox="0 0 {w} {h}" role="img" aria-label="24-hour request traffic">"#);
    for i in 0..=3 {
        let frac = i as f64 / 3.0;
        let y = 8.0 + plot_h * (1.0 - frac);
        let label = ((max_val as f64) * frac).round() as u64;
        svg.push_str(&format!(
            r#"<line class="chart-grid" x1="{pad_l}" y1="{y:.1}" x2="{:.1}" y2="{y:.1}"/>"#,
            w - 8.0
        ));
        svg.push_str(&format!(
            r#"<text class="chart-ax" x="{:.1}" y="{:.1}" text-anchor="end">{label}</text>"#,
            pad_l - 6.0,
            y + 3.0
        ));
    }
    for i in 0..24u64 {
        let hr = first_hour + i;
        let (reqs, errs) = map.get(&hr).copied().unwrap_or((0, 0));
        let x = pad_l + (i as f64) * step + (step - bar_w) / 2.0;
        let req_h = if reqs > 0 {
            ((reqs as f64 / max_val as f64) * plot_h).max(3.0)
        } else {
            1.5
        };
        let req_y = 8.0 + plot_h - req_h;
        let opacity = if reqs > 0 { "1" } else { "0.18" };
        let ago = 23 - i;
        let hr_label = if ago == 0 { "now".to_owned() } else { format!("-{ago}h") };
        svg.push_str(&format!(
            r#"<g><title>{hr_label}: {reqs} requests, {errs} errors</title><rect class="bar-req" x="{x:.1}" y="{req_y:.1}" width="{bar_w:.1}" height="{req_h:.1}" opacity="{opacity}"/>"#
        ));
        if errs > 0 {
            let err_h = ((errs as f64 / max_val as f64) * plot_h).clamp(3.0, req_h);
            let err_y = 8.0 + plot_h - err_h;
            svg.push_str(&format!(
                r#"<rect class="bar-err" x="{x:.1}" y="{err_y:.1}" width="{bar_w:.1}" height="{err_h:.1}"/>"#
            ));
        }
        svg.push_str("</g>");
        if i % 4 == 0 || i == 23 {
            svg.push_str(&format!(
                r#"<text class="chart-ax" x="{:.1}" y="{:.1}" text-anchor="middle">{hr_label}</text>"#,
                x + bar_w / 2.0,
                h - 4.0
            ));
        }
    }
    svg.push_str("</svg>");
    svg
}

fn render_sparkline(first_hour: u64, traffic: &[(u64, u64, u64)], errors_only: bool, stroke: &str) -> String {
    let mut map = HashMap::new();
    for &(h, reqs, errs) in traffic {
        map.insert(h, if errors_only { errs } else { reqs });
    }
    let vals: Vec<u64> = (0..24u64).map(|i| map.get(&(first_hour + i)).copied().unwrap_or(0)).collect();
    let max_v = vals.iter().copied().max().unwrap_or(0).max(1) as f64;
    let w = 160.0_f64;
    let h = 24.0_f64;
    let pts: Vec<String> = vals
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64 / 23.0) * w;
            let y = h - 2.0 - ((v as f64 / max_v) * (h - 5.0));
            format!("{x:.1},{y:.1}")
        })
        .collect();
    format!(
        r#"<svg class="spark" viewBox="0 0 {w} {h}" preserveAspectRatio="none" aria-hidden="true"><polyline fill="none" stroke="{stroke}" stroke-width="1.5" stroke-linejoin="round" stroke-linecap="round" points="{}"/></svg>"#,
        pts.join(" ")
    )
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

pub(super) fn details(cloud: &Cloud, w: &Who, p: &Project, m: Option<&str>, error: &str) -> Response<Out> {
    let Some(org) = w.active.as_ref().filter(|o| Some(o.id) == p.org_id) else {
        return not_found(cloud);
    };
    let name = html(&p.name);
    let r = html(&p.reference);
    let url = html(&cloud.config.project_url(&p.reference));
    let hidden = field(w);
    let q = suffix(w);
    let ok = match m {
        Some("renamed") => "Project renamed. The endpoint stays the same.",
        Some("made") => "Your project is ready.",
        Some("no-template") => "Your project is ready, but the template's tables couldn't be added. Make your own in the dashboard's Table editor, or delete this project and try again.",
        Some("restored") => "Your project is back.",
        _ => "",
    };
    let card = project_card(cloud, w, p, false, true);
    // The detail page uses a single project overview and a separate credential panel.
    let mut body = format!(
        r#"<p class="crumb"><a href="/projects{q}">Projects</a> / {name} / Settings</p>
        <h1>Project settings</h1>{}{}<div class="details-grid"><div><ul class="projects">{card}</ul>"#,
        notice(ok, "ok"),
        notice(error, "err")
    );
    body.push_str(r#"<section class="panel"><h2>API credentials</h2>"#);
    if !org.admin() {
        body.push_str("<p>Only the organization owner and database admins can access credentials.</p>");
    } else if p.state == State::Paused {
        body.push_str("<p>Restore the project to see its keys.</p>");
    } else if matches!(p.state, State::Awake | State::Asleep) {
        for (kind, title, hint) in [
            ("anon", "Anon key", "Use in client apps with row-level security."),
            ("service", "Service key", "Server only. Bypasses row-level security."),
        ] {
            body.push_str(&format!(r#"<form class="credential" action="/projects/{r}/key" method=post>{hidden}
              <input type=hidden name=kind value="{kind}"><h3>{title}</h3><p>{hint}</p>
              <div class="secretline"><input aria-label="{title}" readonly placeholder="••••••••••••••••••••" autocomplete=off>
              <button class=line>Reveal</button><button type=button class="icon copy-key" hidden aria-label="Copy {title}">{}</button></div><small role=status></small></form>"#,glyph("copy")));
        }
    } else {
        body.push_str("<p>Keys are unavailable until this project is ready.</p>")
    }
    body.push_str("</section>");
    if org.owner == w.account.id {
        body.push_str(&format!(r#"<section class="panel"><h2>Project name</h2>
            <form method=post action="/projects/{r}/rename">{hidden}<label for=rename>Display name</label>
            <div class=row><div><input id=rename name=name value="{name}" required maxlength=64></div><button class=pri>Rename project</button></div></form></section>"#));
        body.push_str(&format!(r#"<details class="panel destructive" {}><summary>Delete project</summary>
            <p>Deleting this project permanently removes the database, files and project configuration.</p>
            <form method=post action="/projects/{r}/delete">{hidden}<label for=confirm>Type the project name, <strong>{name}</strong>, to confirm</label>
            <div class=row><div><input id=confirm name=confirm required autocomplete=off></div><button class=danger>Delete project</button></div></form></details>"#,if error.is_empty(){""}else{"open"}));
    }
    body.push_str(&format!(r#"</div><aside class="panel database"><h2>{} Database</h2>
        <dl><dt>Organization</dt><dd>{}</dd><dt>Engine</dt><dd>Chronos</dd><dt>Default database</dt><dd><code>main</code></dd>
        <dt>Project reference</dt><dd><code>{r}</code></dd><dt>Project URL</dt><dd><code>{url}</code></dd>
        <dt>REST endpoint</dt><dd><code>{url}/rest/v1</code></dd>
        <dt>Project MCP</dt><dd><code>{url}/mcp</code></dd></dl>
        <a href="https://forkbase.tech/docs" rel="noreferrer" target="_blank">Connection docs ↗</a></aside></div>"#,glyph("db"),html(&org.name)));
    page(cloud, StatusCode::OK, &p.name, Some(w), &body)
}
