//! The projects of an organization, and one project's own page.

use super::workspace::{can_add, copy_row, field, glyph, section, suffix};
use super::*;

/// 24 hourly bars: what succeeded, with what failed on top.
fn bars(first: u64, traffic: &[(u64, u64, u64)]) -> String {
    let max = traffic.iter().map(|t| t.1).max().unwrap_or(0).max(1) as f64;
    let mut svg = String::from(r#"<svg class="bars" viewBox="0 0 120 36" preserveAspectRatio="none" aria-hidden="true">"#);
    for i in 0..24u64 {
        let (n, bad) = traffic.iter().find(|t| t.0 == first + i).map_or((0, 0), |t| (t.1, t.2));
        let x = i * 5;
        if n == 0 {
            svg.push_str(&format!(r#"<rect class="b0" x="{x}" y="35" width="4" height="1"/>"#));
            continue;
        }
        let h = (n as f64 / max * 34.0).max(2.0);
        svg.push_str(&format!(r#"<rect x="{x}" y="{:.1}" width="4" height="{h:.1}"/>"#, 36.0 - h));
        if bad > 0 {
            let e = (bad as f64 / max * 34.0).clamp(1.5, h);
            svg.push_str(&format!(r#"<rect class="b1" x="{x}" y="{:.1}" width="4" height="{e:.1}"/>"#, 36.0 - h));
        }
    }
    svg.push_str("</svg>");
    svg
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// When a paused project stops being restorable, in words.
fn deadline(cloud: &Cloud, p: &Project) -> String {
    let due = p.paused_at.unwrap_or(0).saturating_add(cloud.config.delete_after_s);
    let now = cloud.now();
    if cloud.config.resident(&p.plan) {
        "Its scheduled jobs are stopped until you restore it.".to_owned()
    } else if due > now {
        format!(
            r#"Restore it <time data-unix="{due}" data-deadline>within {}</time> to keep its data."#,
            span(due - now)
        )
    } else {
        "Its time is up. Restore it now to keep its data.".to_owned()
    }
}

fn restore_form(w: &Who, r: &str) -> String {
    format!(
        r#"<form method=post action="/projects/{r}/restore">{}<input type=hidden name=next value=dashboard><button class="btn btn-primary">Restore project</button></form>"#,
        field(w)
    )
}

fn row(cloud: &Cloud, w: &Who, p: &Project, current: bool, first: u64, traffic: &[(u64, u64, u64)]) -> String {
    let d = cloud.describe(p);
    let state = d["state"].as_str().unwrap_or("unknown");
    let (name, r) = (html(&p.name), html(&p.reference));
    let url = cloud.config.project_url(&p.reference);
    let host = html(url.split("://").nth(1).unwrap_or(&url));
    let admin = w.active.as_ref().is_some_and(Org::admin);
    let opens = admin && matches!(state, "awake" | "asleep");
    let mark = if current { "<span class=current>Current</span>" } else { "" };
    let now = cloud.now();
    let hidden = field(w);

    // The name covers the whole row, so anywhere on it opens the project.
    let title = if opens {
        format!(r#"<button class="p-name" form="open-{r}" aria-label="Open {name}">{name}</button>"#)
    } else {
        format!(r#"<a class="p-name" href="/projects/{r}">{name}</a>"#)
    };
    let middle = match state {
        "paused" => format!(
            r#"<p class="p-paused">Paused {}. {}</p>"#,
            age(now, p.paused_at.unwrap_or(now)).to_lowercase(),
            deadline(cloud, p)
        ),
        _ => {
            let n: u64 = traffic.iter().map(|t| t.1).sum();
            let bad: u64 = traffic.iter().map(|t| t.2).sum();
            let failed = if bad > 0 { format!(r#"<span class="bad">{bad} failed</span>"#) } else { String::new() };
            if n == 0 {
                r#"<div class="p-traffic"><p>No API calls in 24 hours</p></div>"#.to_owned()
            } else {
                format!(
                r#"<div class="p-traffic">{}<p><span>{} in 24 hours</span>{failed}</p></div>"#,
                bars(first, traffic),
                count(n, "API call", "API calls")
            )
            }
        }
    };
    let action = match state {
        "busy" | "creating" => format!(r#"<span class="pending" data-watch="{r}">Updating…</span>"#),
        "paused" if admin => restore_form(w, &r),
        _ if opens => {
            let mut items = String::new();
            for (to, text) in [("tables", "Tables"), ("branches", "Branches"), ("functions", "Functions"), ("logs", "Logs")] {
                items.push_str(&format!(
                    r#"<button class="pop-item" form="open-{r}" name=next value="{to}">{}{text}</button>"#,
                    glyph(to)
                ));
            }
            format!(
                r#"<details class="pop p-more"><summary class="btn btn-icon btn-ghost" aria-label="More for {name}">{}</summary>
                <div class="menu-pop">{items}<div class="pop-sep"></div><a class="pop-item" href="/projects/{r}">{}Keys and settings</a></div></details>"#,
                glyph("more"),
                glyph("settings")
            )
        }
        _ => String::new(),
    };
    let form = if opens {
        format!(r#"<form id="open-{r}" method=post action="/projects/{r}/open" hidden>{hidden}</form>"#)
    } else {
        String::new()
    };
    let live = if opens && state == "awake" { format!(r#" data-live="{r}""#) } else { String::new() };
    format!(
        r#"<li class="project" data-state="{state}" data-filter-item="{} {}">{form}
          <div class="p-id"><h2>{title}</h2>{mark}{}<p class="p-host"><code>{host}</code></p></div>
          {middle}
          <p class="p-live"{live}><span>Used {}</span></p>
          <div class="p-act">{action}</div></li>"#,
        html(&p.name),
        html(&p.reference),
        state_mark(state),
        age(now, d["last_active"].as_u64().unwrap_or(p.last_active)).to_lowercase(),
    )
}

pub(super) fn list(cloud: &Cloud, w: &Who, m: Option<&str>, error: &str, from: Option<&str>, draft: &Draft) -> Response<Out> {
    let Some(org) = w.active.as_ref() else {
        return start::empty(cloud, w, m, error, draft);
    };
    let projects = match cloud.store().org_projects(w.account.id, org.id) {
        Ok(rows) => rows,
        Err(e) => return failed(cloud, e),
    };
    let add = match can_add(cloud, w) {
        Ok(yes) => yes,
        Err(e) => return failed(cloud, e),
    };
    if projects.is_empty() && add {
        return start::new_project(cloud, w, true, m, error, draft);
    }
    let ok = match m {
        Some("welcome") => "Welcome to Forkbase Cloud.",
        Some("deleted") => "The project is deleted.",
        Some("verified") => "Your email is confirmed.",
        Some("sent") => "We sent you another link.",
        _ => "",
    };
    let hidden = field(w);
    let button = if add {
        format!(r#"<a class="btn btn-primary" href="/projects/new{}">{}New project</a>"#, suffix(w), glyph("plus"))
    } else {
        String::new()
    };
    let filter = if projects.len() > 6 {
        format!(
            r##"<label class="field">{}<input type="search" placeholder="Find a project" aria-label="Find a project" data-filter="#projects"></label>"##,
            glyph("search")
        )
    } else {
        String::new()
    };
    let mut body = format!(
        r#"<div class="head"><h1>Projects</h1><div class="head-act">{filter}{button}</div></div>{}{}"#,
        notice(ok, "ok"),
        notice(error, "err")
    );
    if w.account.verified_at.is_none() {
        body.push_str(&format!(
            r#"<div class="note warn"><span>Confirm your email to make a project. We sent a link to {}.</span>
            <form method=post action=/verify/resend>{hidden}<button class="btn btn-sm">Send another link</button></form></div>"#,
            html(&w.account.email),
        ));
    }
    if projects.is_empty() {
        if w.account.verified_at.is_some() {
            body.push_str(r#"<p class="lede">No projects here yet. The organization's owner makes them.</p>"#);
        }
        return page(cloud, StatusCode::OK, "Projects", Some(w), &body);
    }
    let _ = cloud.flush_traffic();
    let first = (cloud.now() / 3600).saturating_sub(23);
    body.push_str(r#"<ul class="projects" id="projects">"#);
    for p in &projects {
        let traffic = cloud.store().traffic(w.account.id, org.id, Some(&p.reference), first).unwrap_or_default();
        body.push_str(&row(cloud, w, p, Some(p.reference.as_str()) == from, first, &traffic));
    }
    body.push_str("</ul>");
    if org.owner == w.account.id {
        let (used, limit) = match workspace::slots(cloud, org) {
            Ok(x) => x,
            Err(e) => return failed(cloud, e),
        };
        let says = if used >= limit {
            format!("Free plan limit reached: {used} of {limit} projects. Delete one to make room.")
        } else {
            format!("{used} of {limit} projects on the Free plan.")
        };
        body.push_str(&format!(
            r#"<p class="plan-line"><span>{says} {}</span><a href="/usage{}#plan">What the plan includes</a></p>"#,
            workspace::idle_rule(cloud),
            suffix(w)
        ));
    }
    page(cloud, StatusCode::OK, "Projects", Some(w), &body)
}

pub(super) fn details(cloud: &Cloud, w: &Who, p: &Project, m: Option<&str>, error: &str) -> Response<Out> {
    let Some(org) = w.active.as_ref().filter(|o| Some(o.id) == p.org_id) else {
        return not_found(cloud);
    };
    let (name, r) = (html(&p.name), html(&p.reference));
    let url = cloud.config.project_url(&p.reference);
    let (hidden, q, now) = (field(w), suffix(w), cloud.now());
    let d = cloud.describe(p);
    let state = d["state"].as_str().unwrap_or("unknown");
    let ok = match m {
        Some("renamed") => "Project renamed. Its address stays the same.",
        Some("made") => "Your project is ready.",
        Some("no-template") => "Your project is ready, but the template's tables couldn't be added. Make your own in the dashboard's Table editor, or delete this project and try again.",
        Some("restored") => "Your project is back.",
        _ => "",
    };
    let action = match state {
        "busy" | "creating" => format!(r#"<span class="pending" data-watch="{r}">Updating…</span>"#),
        "paused" if org.admin() => restore_form(w, &r),
        "awake" | "asleep" if org.admin() => {
            format!(r#"<form method=post action="/projects/{r}/open">{hidden}<button class="btn btn-primary">Open project</button></form>"#)
        }
        _ => String::new(),
    };
    let mut body = format!(
        r#"<p class="crumb"><a href="/projects{q}">Projects</a></p>
        <div class="head"><div class="head-id"><h1>{name}</h1>{}</div><div class="head-act">{action}</div></div>{}{}"#,
        state_mark(state),
        notice(ok, "ok"),
        notice(error, "err")
    );
    if state == "paused" {
        body.push_str(&format!(r#"<p class="note warn"><span>{}</span></p>"#, deadline(cloud, p)));
    }
    body.push_str(&section(
        "connect",
        "Connect",
        r#"supabase-js works with the project URL as it is. <a href="https://forkbase.tech/docs" rel="noreferrer" target="_blank">Read the docs</a>"#,
        &format!(
            r#"<div class="copy-list">{}{}{}</div>"#,
            copy_row("Project URL", &url),
            copy_row("REST", &format!("{url}/rest/v1")),
            copy_row("MCP", &format!("{url}/mcp"))
        ),
    ));
    let keys = if !org.admin() {
        "<p>Only the organization's owner and database admins can see keys.</p>".to_owned()
    } else if p.state == State::Paused {
        "<p>Restore the project to see its keys.</p>".to_owned()
    } else if matches!(p.state, State::Awake | State::Asleep) {
        let mut out = String::new();
        for (kind, title, hint) in [
            ("anon", "Anon key", "For browsers and apps. Row-level security applies."),
            ("service", "Service key", "For your server only. It skips row-level security."),
        ] {
            out.push_str(&format!(
                r#"<form class="credential" action="/projects/{r}/key" method=post>{hidden}
                <input type=hidden name=kind value="{kind}"><div><h3>{title}</h3><p>{hint}</p></div>
                <div class="secretline"><input class="in mono" aria-label="{title}" readonly placeholder="••••••••••••••••••••••••" autocomplete=off>
                <button type=button class="btn btn-icon copy-key" hidden aria-label="Copy {title}">{}</button><button class="btn reveal-key">Reveal</button></div><small role=status></small></form>"#,
                glyph("copy")
            ));
        }
        out
    } else {
        "<p>Keys appear once the project is ready.</p>".to_owned()
    };
    body.push_str(&section("keys", "API keys", "", &keys));
    let plan = if cloud.config.resident(&p.plan) {
        "Stays awake".to_owned()
    } else {
        format!("Sleeps after {} without requests", span(cloud.config.sleep_after_s))
    };
    body.push_str(&section(
        "about",
        "About",
        "",
        &format!(
            r#"<dl class="facts"><dt>Project ID</dt><dd><code>{r}</code></dd><dt>Organization</dt><dd>{}</dd><dt>Created</dt><dd>{}</dd><dt>Last used</dt><dd>{}</dd><dt>When idle</dt><dd>{plan}</dd></dl>"#,
            html(&org.name),
            age(now, p.created_at),
            age(now, d["last_active"].as_u64().unwrap_or(p.last_active)),
        ),
    ));
    if org.owner == w.account.id {
        body.push_str(&section(
            "name",
            "Name",
            "Only the name changes. The address and keys stay.",
            &format!(
                r#"<form method=post action="/projects/{r}/rename" class="one-line">{hidden}<input class="in" id=rename name=name aria-label="Project name" value="{name}" required maxlength=64><button class="btn">Rename</button></form>"#
            ),
        ));
        body.push_str(&section(
            "delete",
            "Delete project",
            "Removes the database, its files and its settings for good.",
            &format!(
                r#"<details class="destructive"{}><summary class="btn btn-danger">Delete this project</summary>
                <form method=post action="/projects/{r}/delete">{hidden}<label for=confirm>Type <strong>{name}</strong> to confirm</label>
                <div class="one-line"><input class="in" id=confirm name=confirm required autocomplete=off><button class="btn btn-destroy">Delete for good</button></div></form></details>"#,
                if error.is_empty() { "" } else { " open" }
            ),
        ));
    }
    page(cloud, StatusCode::OK, &p.name, Some(w), &body)
}
