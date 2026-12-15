//! Dedicated Platform Admin Mode (`/admin` and `/admin/*`), gated by `config.admin_emails`.
//! Full God View operator console modeled after Supabase / Neon / Vercel internal ops consoles.

use super::{Who, failed, full, keys, not_found, notice, page, redirect, set_project_cookie, with_headers};
use crate::saas::config::{ArchiveConfig, MailConfig};
use crate::saas::router::Out;
use crate::saas::service::{Cloud, Entry, span};
use crate::saas::store::State;
use crate::saas::util::html;
use hyper::{Method, Response, StatusCode};
use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

pub fn is_admin_path(path: &str) -> bool {
    path == "/admin" || path.starts_with("/admin/")
}

/// Dedicated Admin Mode application shell (reuses shared `.console` + `#side` + `.finder` layout).
pub fn shell(cloud: &Cloud, w: &Who, logo: &str, theme: &str, body: &str) -> String {
    let nav = [
        ("Platform", "/admin", "Overview", "grid"),
        ("Platform", "/admin/projects", "Projects", "db"),
        ("Platform", "/admin/users", "Users", "users"),
        ("Platform", "/admin/orgs", "Organizations", "org"),
        ("Operations", "/admin/traffic", "Traffic", "chart"),
        ("Operations", "/admin/mcp", "MCP & OAuth", "plug"),
        ("Operations", "/admin/sql", "SQL Console", "terminal"),
        ("Operations", "/admin/audit", "Audit log", "shield"),
        ("Operations", "/admin/system", "System", "sliders"),
    ];
    let mut links = String::new();
    let mut results = String::new();
    let mut group = "";
    for (g, href, label, ic) in nav {
        if g != group {
            if !group.is_empty() {
                links.push_str(r#"<hr class="nav-sep">"#);
            }
            links.push_str(&format!(r#"<p class="nav-label">{g}</p>"#));
            group = g;
        }
        let active = if (href == "/admin" && w.path == "/admin")
            || (href != "/admin" && (w.path == href || w.path.starts_with(&format!("{href}/"))))
        {
            r#" aria-current="page""#
        } else {
            ""
        };
        links.push_str(&format!(
            r#"<a href="{href}"{active}>{}<span class="tx">{label}</span></a>"#,
            icon(ic)
        ));
        results.push_str(&format!(
            r#"<a href="{href}"{active}>{}<span>{label}</span><span class="g">{g}</span></a>"#,
            icon(ic)
        ));
    }
    links.push_str(&format!(
        r#"<hr class="nav-sep"><p class="nav-label">Console</p><a href="/projects">{}<span class="tx">Exit Admin Mode</span></a>"#,
        icon("back")
    ));
    results.push_str(&format!(
        r#"<a href="/projects">{}<span>Exit Admin Mode</span><span class="g">Console</span></a>"#,
        icon("back")
    ));
    // Populate global ⌘K search with all platform projects & users
    if let Ok(projects) = cloud.store().admin_projects(cloud.now()) {
        for (p, _, _, _) in projects.into_iter().take(50) {
            results.push_str(&format!(
                r#"<a href="/admin/projects/{}">{}<span>{} · <code style="opacity:.7">{}</code></span><span class="g">Project</span></a>"#,
                html(&p.reference),
                icon("db"),
                html(&p.name),
                html(&p.reference),
            ));
        }
    }
    if let Ok(accounts) = cloud.store().admin_accounts(cloud.now()) {
        for a in accounts.into_iter().take(40) {
            results.push_str(&format!(
                r#"<a href="/admin/users/{}">{}<span>{}</span><span class="g">User</span></a>"#,
                a.id,
                icon("users"),
                html(&a.email),
            ));
        }
    }

    let section = match w.path.as_str() {
        "/admin" => "God View Overview",
        p if p.starts_with("/admin/projects") => "Projects Fleet",
        p if p.starts_with("/admin/users") => "Users & Quotas",
        p if p.starts_with("/admin/orgs") => "Organizations",
        p if p.starts_with("/admin/traffic") => "Traffic & Telemetry",
        p if p.starts_with("/admin/mcp") => "MCP & OAuth",
        p if p.starts_with("/admin/sql") => "SQL Console",
        p if p.starts_with("/admin/audit") => "Audit Log",
        p if p.starts_with("/admin/system") => "System & Lifecycle",
        _ => "Admin",
    };

    let init = initials(&w.account.email);
    let email = html(&w.account.email);
    let csrf = html(&w.csrf);
    let runtime = if cloud.config.local_development { "Local dev" } else { "Production" };

    format!(
        r#"<div class="console admin-mode">
          <aside id="side" aria-label="Admin navigation">
            <div class="side-brand">{logo}</div>
            <nav aria-label="Admin">{links}</nav>
            <div class="side-foot"><span class="side-foot-label">GOD VIEW</span><strong>{runtime}</strong><span>Full operator access</span></div>
          </aside>
          <div class="console-main">
            <header><div class="in">
              <button type="button" class="btn btn-icon nav-toggle" aria-label="Navigation" aria-controls="side" aria-expanded="false">{menu}</button>
              <div class="top-ctx">
                <a href="/admin" class="pill brand" style="text-decoration:none;font-weight:600;letter-spacing:.04em;gap:6px"><i class="adm-live-dot" aria-hidden="true"></i>ADMIN MODE</a>
                <span class="ctx-slash">/</span>
                <span class="ctx-page">{section}</span>
                <span class="agst"><i class="agst-dot"></i>{runtime}</span>
              </div>
              <button hidden class="search-btn find" aria-label="Search projects, users, ops">{search}<span>Jump to project, user, SQL, ops…</span><kbd>⌘K</kbd></button>
              <div class="who">
                <a href="/admin/sql" class="btn btn-sm">{terminal}<span>SQL</span></a>
                <a href="/projects" class="btn btn-sm">{back}<span>Exit Admin</span></a>
                {theme}
                <details class="profile pop">
                  <summary class="avatar-btn" aria-label="Operator menu">{init}</summary>
                  <div class="menu-pop">
                    <div class="pop-head">
                      <span class="av-sm brand-av">{init}</span>
                      <div class="pop-user"><strong>Platform Operator</strong><small>{email}</small></div>
                    </div>
                    <div class="pop-sep"></div>
                    <a href="/projects" class="pop-item">{back}<span>Customer Console</span></a>
                    <a href="/admin/sql" class="pop-item">{terminal}<span>Registry SQL Console</span></a>
                    <a href="/admin/audit" class="pop-item">{shield}<span>Audit log</span></a>
                    <a href="/admin/system" class="pop-item">{sliders}<span>System &amp; Lifecycle</span></a>
                    <div class="pop-sep"></div>
                    <form method="post" action="/signout">
                      <input type="hidden" name="csrf" value="{csrf}">
                      <button class="pop-item danger">{logout}<span>Sign out</span></button>
                    </form>
                  </div>
                </details>
              </div>
            </div></header>
            <div class="console-body"><main class="workspace">{body}</main></div>
          </div>
          <dialog class="finder palette" aria-label="Admin search">
            <div class="p-in">{search}<input type="search" aria-label="Search" placeholder="Jump to project, user, or admin section…" autocomplete="off">
            <button type="button" class="btn btn-ghost btn-sm" aria-label="Close search"><kbd>ESC</kbd></button></div>
            <nav>{results}<p class="p-empty" hidden>No matches</p></nav>
          </dialog>
          {tour}
        </div>"#,
        menu = icon("menu"),
        back = icon("back"),
        search = icon("search"),
        terminal = icon("terminal"),
        shield = icon("shield"),
        sliders = icon("sliders"),
        logout = icon("logout"),
        tour = super::workspace::walkthrough(cloud, w),
    )
}

pub async fn route(
    cloud: &Cloud,
    w: &Who,
    method: &Method,
    parts: &[&str],
    form: &HashMap<String, String>,
    query: &HashMap<String, String>,
) -> Response<Out> {
    if !cloud.config.is_admin(&w.account.email) {
        return not_found(cloud);
    }
    let f = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    let now = cloud.now();
    match (method, parts) {
        (&Method::GET, ["admin"]) => view_overview(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "projects"]) => view_projects(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "projects", r]) => {
            view_project_detail(cloud, w, r, query).unwrap_or_else(|e| failed(cloud, e))
        }
        (&Method::GET, ["admin", "users"]) => view_users(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "users", id_str]) => {
            let Ok(id) = id_str.parse::<i64>() else {
                return not_found(cloud);
            };
            view_user_detail(cloud, w, id, query).unwrap_or_else(|e| failed(cloud, e))
        }
        (&Method::GET, ["admin", "orgs"]) => view_orgs(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "traffic"]) => view_traffic(cloud, w).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "mcp"]) => view_mcp(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "sql"]) => {
            let q = query.get("q").map(String::as_str).unwrap_or("");
            view_sql(cloud, w, q, false).unwrap_or_else(|e| failed(cloud, e))
        }
        (&Method::POST, ["admin", "sql"]) => {
            let sql = f("sql");
            view_sql(cloud, w, sql, true).unwrap_or_else(|e| failed(cloud, e))
        }
        (&Method::GET, ["admin", "audit"]) => view_audit(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "audit.csv"]) => export_audit_csv(cloud).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "system"]) => view_system(cloud, w, query).unwrap_or_else(|e| failed(cloud, e)),
        (&Method::GET, ["admin", "api", "telemetry"]) => {
            api_telemetry(cloud).unwrap_or_else(|e| failed(cloud, e))
        }

        // Fleet bulk lifecycle operations
        (&Method::POST, ["admin", "projects", "bulk-sleep"]) => {
            let targets: Vec<String> = cloud
                .store()
                .admin_projects(now)
                .unwrap_or_default()
                .into_iter()
                .filter(|(p, _, _, _)| p.state == State::Awake)
                .map(|(p, _, _, _)| p.reference)
                .collect();
            let mut count = 0usize;
            for r in &targets {
                if cloud.sleep(r, true).await.is_ok() {
                    count += 1;
                }
            }
            let _ = cloud.store().log_admin_action(
                &w.account.email,
                "project.bulk_sleep",
                "fleet",
                &format!("{count}/{} projects put to sleep", targets.len()),
                now,
            );
            let back = if f("return") == "overview" { "/admin" } else { "/admin/projects" };
            redirect(&format!("{back}?m=bulk_sleep"), None)
        }
        (&Method::POST, ["admin", "projects", "bulk-wake"]) => {
            let targets: Vec<String> = cloud
                .store()
                .admin_projects(now)
                .unwrap_or_default()
                .into_iter()
                .filter(|(p, _, _, _)| p.state == State::Asleep)
                .map(|(p, _, _, _)| p.reference)
                .collect();
            let mut count = 0usize;
            for r in &targets {
                if matches!(cloud.enter(r, false).await, Entry::Go(_, _)) {
                    count += 1;
                }
            }
            let _ = cloud.store().log_admin_action(
                &w.account.email,
                "project.bulk_wake",
                "fleet",
                &format!("{count}/{} projects woken", targets.len()),
                now,
            );
            let back = if f("return") == "overview" { "/admin" } else { "/admin/projects" };
            redirect(&format!("{back}?m=bulk_wake"), None)
        }

        // Open ANY customer's project dashboard directly inside unified app.forkbase.tech/dashboard/
        (&Method::POST, ["admin", "projects", r, "open"]) => {
            let Ok(Some(p)) = cloud.get(r) else {
                return not_found(cloud);
            };
            if !matches!(p.state, State::Awake | State::Asleep) {
                return redirect(&format!("/admin/projects/{r}?e=state"), None);
            }
            let _ = cloud
                .store()
                .log_admin_action(&w.account.email, "project.impersonate", r, &p.owner_email, now);
            redirect("/dashboard/", Some(set_project_cookie(cloud, r)))
        }

        // Switch project resource plan
        (&Method::POST, ["admin", "projects", r, "plan"]) => {
            let plan = f("plan").trim();
            if !cloud.config.plans.contains_key(plan) {
                return redirect(&format!("/admin/projects/{r}?e=action"), None);
            }
            match cloud.store().set_project_plan(r, plan) {
                Ok(true) => {
                    let _ = cloud
                        .store()
                        .log_admin_action(&w.account.email, "project.plan", r, plan, now);
                    redirect(&format!("/admin/projects/{r}?m=plan"), None)
                }
                Ok(false) => not_found(cloud),
                Err(e) => failed(cloud, e),
            }
        }

        // Lifecycle actions on any project
        (&Method::POST, ["admin", "projects", r, action @ ("wake" | "sleep" | "pause" | "restore" | "delete")]) => {
            let return_to = if f("return") == "detail" && *action != "delete" {
                format!("/admin/projects/{r}")
            } else {
                "/admin/projects".to_string()
            };
            let res = match *action {
                "wake" => match cloud.enter(r, false).await {
                    Entry::Go(_, _) => Ok(()),
                    Entry::Unavailable(why) => Err(anyhow::anyhow!(why)),
                    _ => Err(anyhow::anyhow!("project cannot be woken in its current state")),
                },
                "sleep" => cloud.sleep(r, true).await.map(|_| ()),
                "pause" => cloud.pause(r).await.map(|_| ()),
                "restore" => cloud.restore(r).await,
                "delete" => {
                    if f("confirm") != *r {
                        return redirect(&format!("{return_to}?e=confirm"), None);
                    }
                    cloud.delete(r).await.map(|_| ())
                }
                _ => Ok(()),
            };
            match res {
                Ok(()) => {
                    let _ = cloud
                        .store()
                        .log_admin_action(&w.account.email, &format!("project.{action}"), r, "", now);
                    redirect(&format!("{return_to}?m={action}"), None)
                }
                Err(e) => {
                    tracing::warn!(project = r, action, error = %format!("{e:#}"), "admin project action");
                    redirect(&format!("{return_to}?e=action"), None)
                }
            }
        }

        // User moderation: revoke sessions, verify, suspend/unsuspend, quota override
        (&Method::POST, ["admin", "accounts", id_str, "revoke"]) => {
            let Ok(id) = id_str.parse::<i64>() else {
                return not_found(cloud);
            };
            let dest = if f("return") == "detail" { format!("/admin/users/{id}") } else { "/admin/users".into() };
            match cloud.store().revoke_account_sessions(id) {
                Ok(()) => {
                    let _ = cloud
                        .store()
                        .log_admin_action(&w.account.email, "account.revoke_sessions", id_str, "", now);
                    redirect(&format!("{dest}?m=revoked"), None)
                }
                Err(e) => failed(cloud, e),
            }
        }
        (&Method::POST, ["admin", "accounts", id_str, "verify"]) => {
            let Ok(id) = id_str.parse::<i64>() else {
                return not_found(cloud);
            };
            let dest = if f("return") == "detail" { format!("/admin/users/{id}") } else { "/admin/users".into() };
            match cloud.store().set_verified(id, now) {
                Ok(()) => {
                    let _ = cloud
                        .store()
                        .log_admin_action(&w.account.email, "account.verify", id_str, "", now);
                    redirect(&format!("{dest}?m=verified"), None)
                }
                Err(e) => failed(cloud, e),
            }
        }
        (&Method::POST, ["admin", "accounts", id_str, action @ ("suspend" | "unsuspend")]) => {
            let Ok(id) = id_str.parse::<i64>() else {
                return not_found(cloud);
            };
            let dest = if f("return") == "detail" { format!("/admin/users/{id}") } else { "/admin/users".into() };
            if id == w.account.id && *action == "suspend" {
                return redirect(&format!("{dest}?e=self"), None);
            }
            let suspend = *action == "suspend";
            match cloud.store().set_account_suspended(id, suspend, now) {
                Ok(()) => {
                    let _ = cloud
                        .store()
                        .log_admin_action(&w.account.email, &format!("account.{action}"), id_str, "", now);
                    redirect(&format!("{dest}?m={action}"), None)
                }
                Err(e) => failed(cloud, e),
            }
        }
        (&Method::POST, ["admin", "accounts", id_str, "quota"]) => {
            let Ok(id) = id_str.parse::<i64>() else {
                return not_found(cloud);
            };
            let dest = if f("return") == "detail" { format!("/admin/users/{id}") } else { "/admin/users".into() };
            let raw = f("limit").trim();
            let limit = if raw.is_empty() {
                None
            } else if let Ok(n) = raw.parse::<usize>()
                && n <= 100
            {
                Some(n)
            } else {
                return redirect(&format!("{dest}?e=quota"), None);
            };
            match cloud.store().set_account_project_limit(id, limit) {
                Ok(()) => {
                    let detail = limit.map_or("default".into(), |n| n.to_string());
                    let _ = cloud
                        .store()
                        .log_admin_action(&w.account.email, "account.quota", id_str, &detail, now);
                    redirect(&format!("{dest}?m=quota"), None)
                }
                Err(e) => failed(cloud, e),
            }
        }

        // Revoke global MCP OAuth or bearer grant
        (&Method::POST, ["admin", "mcp", kind @ ("oauth" | "bearer"), id_str, "revoke"]) => {
            let Ok(id) = id_str.parse::<i64>() else {
                return not_found(cloud);
            };
            match cloud.store().admin_revoke_mcp_grant(kind, id) {
                Ok(()) => {
                    let _ = cloud.store().log_admin_action(
                        &w.account.email,
                        "mcp.revoke",
                        &format!("{kind}:{id}"),
                        "",
                        now,
                    );
                    redirect("/admin/mcp?m=revoked", None)
                }
                Err(e) => failed(cloud, e),
            }
        }

        // Trigger lifecycle sweep immediately
        (&Method::POST, ["admin", "system", "sweep"]) => {
            cloud.sweep().await;
            let _ = cloud
                .store()
                .log_admin_action(&w.account.email, "system.sweep", "lifecycle", "manual trigger", now);
            let dest = if f("return") == "overview" { "/admin" } else { "/admin/system" };
            redirect(&format!("{dest}?m=swept"), None)
        }
        _ => not_found(cloud),
    }
}

// ---------------------------------------------------------------- Views

fn view_overview(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let (summary, hourly, projects, audit) = {
        let store = cloud.store();
        (
            store.admin_summary(now)?,
            store.admin_hourly_traffic(now, 24)?,
            store.admin_projects(now)?,
            store.admin_audit_log(10)?,
        )
    };
    let host = host_telemetry(&cloud.config.data_root);
    let err_rate = if summary.req_24h > 0 {
        (summary.err_24h as f64 / summary.req_24h as f64) * 100.0
    } else {
        0.0
    };
    let verified_pct = if summary.total_accounts > 0 {
        (summary.verified_accounts as f64 / summary.total_accounts as f64) * 100.0
    } else {
        0.0
    };
    let total_p = summary.total_projects.max(1) as f64;
    let awake_pct = (summary.awake as f64 / total_p) * 100.0;
    let asleep_pct = (summary.asleep as f64 / total_p) * 100.0;
    let paused_pct = (summary.paused as f64 / total_p) * 100.0;
    let failed_pct = (summary.failed as f64 / total_p) * 100.0;

    let chart = traffic_svg(&hourly);
    let spark = sparkline_svg(&hourly);
    let csrf = format!(r#"<input type=hidden name=csrf value="{}"><input type=hidden name=return value=overview>"#, html(&w.csrf));

    let mut proj_rows = String::new();
    for (p, org, reqs, errs) in projects.iter().take(7) {
        let r = html(&p.reference);
        let pill = state_pill(p.state);
        let open_btn = if matches!(p.state, State::Awake | State::Asleep) {
            format!(
                r#"<form method=post action="/admin/projects/{r}/open" class="inline">{csrf}<button class="btn btn-sm">Dashboard</button></form>"#
            )
        } else {
            format!(r#"<a class="btn btn-sm" href="/admin/projects/{r}">Inspect</a>"#)
        };
        proj_rows.push_str(&format!(
            r#"<tr>
              <td><a href="/admin/projects/{r}" style="text-decoration:none;font-weight:600">{}</a><div class="muted mono" style="font-size:var(--text-xs)">{r}</div></td>
              <td class="muted">{}</td>
              <td>{pill}</td>
              <td class="mono" style="text-align:right">{reqs} / <span style="color:var(--destructive)">{errs}</span></td>
              <td style="text-align:right;white-space:nowrap">{open_btn}</td>
            </tr>"#,
            html(&p.name),
            if org.is_empty() { html(&p.owner_email) } else { html(org) },
        ));
    }
    if proj_rows.is_empty() {
        proj_rows.push_str(r#"<tr><td colspan=5 class="muted" style="text-align:center;padding:24px">No projects provisioned yet.</td></tr>"#);
    }

    let mut audit_rows = String::new();
    for a in &audit {
        audit_rows.push_str(&format!(
            r#"<tr>
              <td><span class="pill">{}</span></td>
              <td class="mono" style="font-size:var(--text-xs)">{}</td>
              <td class="muted" style="font-size:var(--text-xs);white-space:nowrap">{}</td>
            </tr>"#,
            html(&a.action),
            html(&a.target),
            ago(now, a.created_at),
        ));
    }
    if audit_rows.is_empty() {
        audit_rows.push_str(r#"<tr><td colspan=3 class="muted" style="text-align:center;padding:24px">No operator actions logged yet.</td></tr>"#);
    }

    let anomaly_pill = if err_rate >= 5.0 {
        format!(r#"<span class="pill failed">Elevated errors ({err_rate:.1}%)</span>"#)
    } else {
        r#"<span class="pill awake">Nominal</span>"#.into()
    };

    let flash = flash_banner(query);
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Platform God View</h1>
            <p>Live fleet command center for <code>{}</code> ({:?} runtime · {} orgs).</p>
          </div>
          <div class="head-act">
            <a class="btn btn-sm" href="/admin/sql">{}<span>SQL Console</span></a>
            <form method=post action="/admin/system/sweep" class="inline">{csrf}<button class="btn btn-sm">Run Sweep</button></form>
            <a class="btn btn-sm btn-primary" href="/admin/projects">Manage Fleet</a>
          </div>
        </div>
        {flash}
        <div class="adm-kpis">
          <div class="adm-kpi">
            <div class="adm-kpi-top"><span class="adm-kpi-label">Accounts</span><span class="pill">{verified_pct:.0}% verified</span></div>
            <div class="adm-kpi-val">{}</div>
            <div class="adm-meter"><i class="m-ok" style="width:{verified_pct:.1}%"></i></div>
            <div class="adm-kpi-sub"><span>{} verified · {} orgs</span><span class="mono">{} sessions</span></div>
          </div>
          <div class="adm-kpi">
            <div class="adm-kpi-top"><span class="adm-kpi-label">Projects Fleet</span><span class="pill awake">{} awake</span></div>
            <div class="adm-kpi-val">{}</div>
            <div class="adm-meter">
              <i class="m-ok" style="width:{awake_pct:.1}%"></i>
              <i class="m-muted" style="width:{asleep_pct:.1}%"></i>
              <i class="m-warn" style="width:{paused_pct:.1}%"></i>
              <i class="m-err" style="width:{failed_pct:.1}%"></i>
            </div>
            <div class="adm-kpi-sub"><span>{} asleep · {} paused</span><span>{}</span></div>
          </div>
          <div class="adm-kpi">
            <div class="adm-kpi-top"><span class="adm-kpi-label">24h Requests</span>{anomaly_pill}</div>
            <div class="adm-kpi-val">{}</div>
            {spark}
            <div class="adm-kpi-sub"><span>{err_rate:.1}% error rate</span><span class="mono">{} (7d)</span></div>
          </div>
          <div class="adm-kpi">
            <div class="adm-kpi-top"><span class="adm-kpi-label">Host Capacity</span><span class="pill">{:.0}% disk</span></div>
            <div class="adm-kpi-val" style="font-size:21px;line-height:1.35">{}</div>
            <div class="adm-meter"><i class="{}" style="width:{:.1}%"></i></div>
            <div class="adm-kpi-sub"><span>{}</span></div>
          </div>
        </div>
        <section class="card ov-card">
          <div class="ov-card-h">
            <h2>Fleet State Distribution</h2>
            <span class="sp"></span>
            <div class="head-act">
              <form method=post action="/admin/projects/bulk-wake" class="inline">{csrf}<button class="btn btn-sm">Wake All Asleep ({})</button></form>
              <form method=post action="/admin/projects/bulk-sleep" class="inline">{csrf}<button class="btn btn-sm">Sleep All Awake ({})</button></form>
            </div>
          </div>
          <div class="ov-card-b" style="display:flex;flex-direction:column;gap:12px">
            <div class="adm-fleet-bar" role="img" aria-label="Fleet state distribution">
              <span class="s-awake" style="width:{awake_pct:.1}%" title="Awake: {}"></span>
              <span class="s-asleep" style="width:{asleep_pct:.1}%" title="Asleep: {}"></span>
              <span class="s-paused" style="width:{paused_pct:.1}%" title="Paused: {}"></span>
              <span class="s-failed" style="width:{failed_pct:.1}%" title="Failed: {}"></span>
            </div>
            <div class="adm-legend">
              <span><i style="background:var(--success)"></i>Awake: <strong>{}</strong></span>
              <span><i style="background:var(--fg-muted);opacity:.6"></i>Asleep: <strong>{}</strong></span>
              <span><i style="background:var(--warning)"></i>Paused (S3): <strong>{}</strong></span>
              <span><i style="background:var(--destructive)"></i>Failed: <strong>{}</strong></span>
            </div>
          </div>
        </section>
        <section class="card ov-card">
          <div class="ov-card-h">
            <h2>Request Volume &amp; Error Telemetry (24h)</h2>
            <span class="sp"></span>
            <span class="pill">{} req · {} err</span>
            <a class="btn btn-sm" href="/admin/traffic">Deep dive</a>
          </div>
          <div class="ov-card-b adm-chart-wrap">{chart}</div>
        </section>
        <div class="adm-split">
          <section class="card ov-card">
            <div class="ov-card-h"><h2>Active Fleet</h2><span class="sp"></span><a class="btn btn-sm" href="/admin/projects">All {} projects</a></div>
            <div class="scroll"><table class="ov-table"><thead><tr><th>Project</th><th>Org / Owner</th><th>State</th><th style="text-align:right">24h Req/Err</th><th style="text-align:right">Access</th></tr></thead><tbody>{proj_rows}</tbody></table></div>
          </section>
          <section class="card ov-card">
            <div class="ov-card-h"><h2>Operator Audit Trail</h2><span class="sp"></span><a class="btn btn-sm" href="/admin/audit">Full log</a></div>
            <div class="scroll"><table class="ov-table"><thead><tr><th>Action</th><th>Target</th><th>When</th></tr></thead><tbody>{audit_rows}</tbody></table></div>
          </section>
        </div>"#,
        html(&cloud.config.base_domain),
        cloud.config.runtime,
        summary.total_orgs,
        icon("terminal"),
        summary.total_accounts,
        summary.verified_accounts,
        summary.total_orgs,
        summary.active_sessions,
        summary.awake,
        summary.total_projects,
        summary.asleep,
        summary.paused,
        if summary.failed > 0 { format!("{} failed", summary.failed) } else { "0 failed".into() },
        summary.req_24h,
        summary.req_7d,
        host.disk_pct,
        html(&host.primary),
        if host.disk_pct > 85.0 { "m-err" } else if host.disk_pct > 70.0 { "m-warn" } else { "m-brand" },
        host.disk_pct.min(100.0),
        html(&host.secondary),
        summary.asleep,
        summary.awake,
        summary.awake,
        summary.asleep,
        summary.paused,
        summary.failed,
        summary.awake,
        summary.asleep,
        summary.paused,
        summary.failed,
        summary.req_24h,
        summary.err_24h,
        summary.total_projects,
    );
    Ok(page(cloud, StatusCode::OK, "God View · Admin", Some(w), &body))
}

fn view_projects(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let filter_state = query.get("state").map(String::as_str).unwrap_or("all");
    let q = query.get("q").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    let projects = cloud.store().admin_projects(now)?;
    let csrf = format!(r#"<input type=hidden name=csrf value="{}">"#, html(&w.csrf));
    let quota_mb = cloud.config.disk_quota_mb.max(1) as f64;

    let mut c_awake = 0usize;
    let mut c_asleep = 0usize;
    let mut c_paused = 0usize;
    let mut c_failed = 0usize;
    for (p, _, _, _) in &projects {
        match p.state {
            State::Awake | State::Creating => c_awake += 1,
            State::Asleep => c_asleep += 1,
            State::Paused => c_paused += 1,
            State::Failed => c_failed += 1,
            _ => {}
        }
    }

    let state_tab = |s: &str, label: &str, count: usize| {
        let cur = if filter_state == s { r#" aria-current="page""# } else { "" };
        format!(r#"<a class="adm-seg" href="/admin/projects?state={s}"{cur}>{label} <b>{count}</b></a>"#)
    };

    let mut rows = String::new();
    let mut shown = 0usize;
    for (p, org_name, reqs, errs) in &projects {
        if filter_state != "all" && p.state.as_str() != filter_state {
            continue;
        }
        if !q.is_empty()
            && !p.name.to_ascii_lowercase().contains(&q)
            && !p.reference.to_ascii_lowercase().contains(&q)
            && !p.owner_email.to_ascii_lowercase().contains(&q)
            && !org_name.to_ascii_lowercase().contains(&q)
        {
            continue;
        }
        shown += 1;
        let r = html(&p.reference);
        let disk_mb = dir_size_bytes(&cloud.config.data_root.join(&p.reference)) as f64 / (1024.0 * 1024.0);
        let disk_pct = ((disk_mb / quota_mb) * 100.0).min(100.0);
        let disk_cls = if disk_pct > 85.0 { "m-err" } else if disk_pct > 65.0 { "m-warn" } else { "m-brand" };
        let mut actions = String::new();
        if matches!(p.state, State::Awake | State::Asleep) {
            actions.push_str(&format!(
                r#"<form method=post action="/admin/projects/{r}/open" class="inline">{csrf}<button class="btn btn-sm btn-primary">Dashboard</button></form> "#
            ));
        }
        match p.state {
            State::Awake => {
                actions.push_str(&format!(
                    r#"<form method=post action="/admin/projects/{r}/sleep" class="inline">{csrf}<button class="btn btn-sm">Sleep</button></form> "#
                ));
                actions.push_str(&format!(
                    r#"<form method=post action="/admin/projects/{r}/pause" class="inline">{csrf}<button class="btn btn-sm">Pause</button></form>"#
                ));
            }
            State::Asleep => {
                actions.push_str(&format!(
                    r#"<form method=post action="/admin/projects/{r}/wake" class="inline">{csrf}<button class="btn btn-sm">Wake</button></form> "#
                ));
                actions.push_str(&format!(
                    r#"<form method=post action="/admin/projects/{r}/pause" class="inline">{csrf}<button class="btn btn-sm">Pause</button></form>"#
                ));
            }
            State::Paused => {
                actions.push_str(&format!(
                    r#"<form method=post action="/admin/projects/{r}/restore" class="inline">{csrf}<button class="btn btn-sm btn-primary">Restore</button></form>"#
                ));
            }
            _ => {}
        }
        rows.push_str(&format!(
            r#"<tr>
              <td><a href="/admin/projects/{r}" style="font-weight:600;text-decoration:none">{}</a><div class="muted mono" style="font-size:var(--text-xs)">{r} · :{} · {}</div></td>
              <td>{}<div class="muted" style="font-size:var(--text-xs)">{}</div></td>
              <td>{}</td>
              <td class="mono">{reqs} / <span style="color:var(--destructive)">{errs}</span></td>
              <td><div class="adm-disk-cell"><span class="mono">{disk_mb:.1} MB</span><div class="adm-meter"><i class="{disk_cls}" style="width:{disk_pct:.1}%"></i></div></div></td>
              <td class="muted" style="white-space:nowrap">{}</td>
              <td style="text-align:right;white-space:nowrap">{actions}</td>
            </tr>"#,
            html(&p.name),
            p.port,
            html(&p.plan),
            html(&p.owner_email),
            if org_name.is_empty() { "CLI / Direct".into() } else { html(org_name) },
            state_pill(p.state),
            ago(now, p.last_active),
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan=7 class="muted" style="text-align:center;padding:28px">No projects match this filter.</td></tr>"#);
    }

    let flash = flash_banner(query);
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Projects Fleet</h1>
            <p>Inspect, impersonate, wake, sleep, archive, switch plans, or delete any hosted tenant.</p>
          </div>
          <div class="head-act">
            <form method=post action="/admin/projects/bulk-wake" class="inline">{csrf}<button class="btn btn-sm">Wake All ({c_asleep})</button></form>
            <form method=post action="/admin/projects/bulk-sleep" class="inline">{csrf}<button class="btn btn-sm">Sleep All ({c_awake})</button></form>
            <span class="pill">{shown} / {} shown</span>
          </div>
        </div>
        {flash}
        <div class="adm-toolbar">
          <div class="adm-segs">
            {} {} {} {} {}
          </div>
          <form method=get action="/admin/projects" style="display:flex;gap:8px;align-items:center">
            <input type=hidden name=state value="{}">
            <input class="in" name=q value="{}" placeholder="Search name, ref, owner, org…" style="width:240px;height:32px;font-size:var(--text-sm)">
            <button class="btn btn-sm">Filter</button>
          </form>
        </div>
        <section class="card ov-card">
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>Project</th><th>Owner &amp; Org</th><th>State</th><th>24h Req/Err</th><th>Disk</th><th>Last active</th><th style="text-align:right">Actions</th></tr></thead>
            <tbody>{rows}</tbody>
          </table></div>
        </section>"#,
        projects.len(),
        state_tab("all", "All", projects.len()),
        state_tab("awake", "Awake", c_awake),
        state_tab("asleep", "Asleep", c_asleep),
        state_tab("paused", "Paused", c_paused),
        state_tab("failed", "Failed", c_failed),
        html(filter_state),
        html(query.get("q").map(String::as_str).unwrap_or("")),
    );
    Ok(page(cloud, StatusCode::OK, "Projects · Admin", Some(w), &body))
}

fn view_project_detail(
    cloud: &Cloud,
    w: &Who,
    reference: &str,
    query: &HashMap<String, String>,
) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let Some(p) = cloud.get(reference)? else {
        return Ok(not_found(cloud));
    };
    let r = html(&p.reference);
    let pub_url = cloud.config.project_url(&p.reference);
    let disk_mb = dir_size_bytes(&cloud.config.data_root.join(&p.reference)) as f64 / (1024.0 * 1024.0);
    let quota_mb = cloud.config.disk_quota_mb.max(1) as f64;
    let disk_pct = ((disk_mb / quota_mb) * 100.0).min(100.0);
    let csrf = format!(r#"<input type=hidden name=csrf value="{}"><input type=hidden name=return value=detail>"#, html(&w.csrf));
    let flash = flash_banner(query);

    let mut ops = String::new();
    if matches!(p.state, State::Awake | State::Asleep) {
        ops.push_str(&format!(
            r#"<form method=post action="/admin/projects/{r}/open" class="inline">{csrf}<button class="btn btn-primary">Open Dashboard (God View)</button></form> "#
        ));
    }
    match p.state {
        State::Awake => {
            ops.push_str(&format!(
                r#"<form method=post action="/admin/projects/{r}/sleep" class="inline">{csrf}<button class="btn">Sleep</button></form> "#
            ));
            ops.push_str(&format!(
                r#"<form method=post action="/admin/projects/{r}/pause" class="inline">{csrf}<button class="btn">Pause to S3</button></form>"#
            ));
        }
        State::Asleep => {
            ops.push_str(&format!(
                r#"<form method=post action="/admin/projects/{r}/wake" class="inline">{csrf}<button class="btn">Wake</button></form> "#
            ));
            ops.push_str(&format!(
                r#"<form method=post action="/admin/projects/{r}/pause" class="inline">{csrf}<button class="btn">Pause to S3</button></form>"#
            ));
        }
        State::Paused => {
            ops.push_str(&format!(
                r#"<form method=post action="/admin/projects/{r}/restore" class="inline">{csrf}<button class="btn btn-primary">Restore from S3</button></form>"#
            ));
        }
        _ => {}
    }

    let mut plan_opts = String::new();
    for name in cloud.config.plans.keys() {
        let sel = if *name == p.plan { " selected" } else { "" };
        plan_opts.push_str(&format!(r#"<option value="{}"{sel}>{}</option>"#, html(name), html(name)));
    }

    let creds_html = if matches!(p.state, State::Awake | State::Asleep)
        && let Some((anon, service)) = keys(cloud, &p)
    {
        format!(
            r#"<details style="margin-top:8px">
                <summary class="btn btn-sm" style="width:fit-content">Reveal Anon &amp; Service Keys</summary>
                <div style="display:flex;flex-direction:column;gap:12px;margin-top:12px">
                  <div>
                    <div class="muted" style="font-size:var(--text-xs);margin-bottom:4px">Anon Key (RLS)</div>
                    <div class="adm-code-row"><code class="key">{}</code><button type="button" class="btn btn-sm" data-copy-value="{}">Copy</button></div>
                  </div>
                  <div>
                    <div class="muted" style="font-size:var(--text-xs);margin-bottom:4px">Service Role Key (Bypasses RLS)</div>
                    <div class="adm-code-row"><code class="key">{}</code><button type="button" class="btn btn-sm" data-copy-value="{}">Copy</button></div>
                  </div>
                </div>
              </details>"#,
            html(&anon),
            html(&anon),
            html(&service),
            html(&service),
        )
    } else {
        r#"<p class="muted" style="margin:0">Restore or wake project to inspect runtime API keys.</p>"#.into()
    };

    let body = format!(
        r#"<div class="crumb"><a href="/admin/projects">← Projects Fleet</a></div>
        <div class="head">
          <div>
            <h1>{}</h1>
            <p><code class="mono">{r}</code> · {}</p>
          </div>
          <div class="head-act">{} {ops}</div>
        </div>
        {flash}
        <div class="adm-split">
          <section class="card ov-card">
            <div class="ov-card-h">
              <h2>Tenant Specification</h2>
              <span class="sp"></span>
              <form method=post action="/admin/projects/{r}/plan" style="display:inline-flex;gap:6px;align-items:center">
                {csrf}
                <select class="in" name=plan style="height:28px;padding:0 8px;font-size:12px;width:auto">{plan_opts}</select>
                <button class="btn btn-sm">Switch Plan</button>
              </form>
            </div>
            <div class="ov-card-b">
              <dl class="kv">
                <dt>Public API URL</dt><dd><div class="adm-code-row"><code>{}</code><button type="button" class="btn btn-sm" data-copy-value="{}">Copy</button></div></dd>
                <dt>REST Endpoint</dt><dd><div class="adm-code-row"><code>{}/rest/v1</code><button type="button" class="btn btn-sm" data-copy-value="{}/rest/v1">Copy</button></div></dd>
                <dt>MCP Endpoint</dt><dd><div class="adm-code-row"><code>{}/mcp</code><button type="button" class="btn btn-sm" data-copy-value="{}/mcp">Copy</button></div></dd>
                <dt>Owner Email</dt><dd>{}</dd>
                <dt>Internal Port</dt><dd class="mono">127.0.0.1:{}</dd>
                <dt>Runtime Image</dt><dd class="mono">{}</dd>
                <dt>Disk Footprint</dt><dd><div class="adm-disk-cell"><span class="mono">{disk_mb:.2} MB / {} MB ({disk_pct:.1}%)</span><div class="adm-meter"><i class="m-brand" style="width:{disk_pct:.1}%"></i></div></div></dd>
                <dt>Created</dt><dd>{}</dd>
                <dt>Last Active</dt><dd>{}</dd>
                <dt>Archive Key</dt><dd class="mono">{}</dd>
              </dl>
            </div>
          </section>
          <div style="display:flex;flex-direction:column;gap:var(--gap)">
            <section class="card ov-card">
              <div class="ov-card-h"><h2>God View Credentials</h2><span class="sp"></span><span class="pill brand">Super Admin</span></div>
              <div class="ov-card-b">{creds_html}</div>
            </section>
            <section class="card ov-card" style="border-color:var(--destructive-border)">
              <div class="ov-card-h"><h2>Danger Zone — Permanent Delete</h2></div>
              <div class="ov-card-b">
                <p class="muted" style="margin:0 0 12px">Stops worker, removes local disk data, and deletes any S3 archive. Type <code>{r}</code> to confirm.</p>
                <form method=post action="/admin/projects/{r}/delete" style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">
                  {csrf}
                  <input class="in" name=confirm placeholder="{r}" style="flex:1;min-width:160px" required>
                  <button class="btn btn-danger">Permanently delete</button>
                </form>
              </div>
            </section>
          </div>
        </div>"#,
        html(&p.name),
        html(&p.owner_email),
        state_pill(p.state),
        html(&pub_url),
        html(&pub_url),
        html(&pub_url),
        html(&pub_url),
        html(&pub_url),
        html(&pub_url),
        html(&p.owner_email),
        p.port,
        html(&p.image),
        cloud.config.disk_quota_mb,
        ago(now, p.created_at),
        ago(now, p.last_active),
        html(p.archive_key.as_deref().unwrap_or("—")),
    );
    Ok(page(cloud, StatusCode::OK, &format!("{} · Admin", p.name), Some(w), &body))
}

fn view_users(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let status_f = query.get("status").map(String::as_str).unwrap_or("all");
    let q = query.get("q").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    let accounts = cloud.store().admin_accounts(now)?;
    let default_limit = cloud.config.max_projects_per_account;
    let csrf = format!(r#"<input type=hidden name=csrf value="{}">"#, html(&w.csrf));

    let c_active = accounts.iter().filter(|a| a.suspended_at.is_none() && a.verified_at.is_some()).count();
    let c_susp = accounts.iter().filter(|a| a.suspended_at.is_some()).count();
    let c_unv = accounts.iter().filter(|a| a.suspended_at.is_none() && a.verified_at.is_none()).count();

    let tab = |s: &str, label: &str, n: usize| {
        let cur = if status_f == s { r#" aria-current="page""# } else { "" };
        format!(r#"<a class="adm-seg" href="/admin/users?status={s}"{cur}>{label} <b>{n}</b></a>"#)
    };

    let mut rows = String::new();
    for a in accounts.iter().filter(|a| {
        let ok_status = match status_f {
            "active" => a.suspended_at.is_none() && a.verified_at.is_some(),
            "suspended" => a.suspended_at.is_some(),
            "unverified" => a.suspended_at.is_none() && a.verified_at.is_none(),
            _ => true,
        };
        ok_status
            && (q.is_empty()
                || a.email.to_ascii_lowercase().contains(&q)
                || a.name.to_ascii_lowercase().contains(&q))
    }) {
        let auth_pill = if a.clerk_user_id.is_some() {
            r#"<span class="pill info-p">Clerk</span>"#
        } else {
            r#"<span class="pill">Local</span>"#
        };
        let status_pill = if a.suspended_at.is_some() {
            r#"<span class="pill failed">Suspended</span>"#
        } else if a.verified_at.is_some() {
            r#"<span class="pill awake">Active</span>"#
        } else {
            r#"<span class="pill paused">Unverified</span>"#
        };
        let eff_limit = a.max_projects_override.unwrap_or(default_limit);
        let override_val = a.max_projects_override.map(|v| v.to_string()).unwrap_or_default();
        let is_op = cloud.config.is_admin(&a.email);

        let mut ops = String::new();
        if a.verified_at.is_none() {
            ops.push_str(&format!(
                r#"<form method=post action="/admin/accounts/{}/verify" class="inline">{csrf}<button class="btn btn-sm">Verify</button></form> "#,
                a.id
            ));
        }
        if a.active_sessions > 0 {
            ops.push_str(&format!(
                r#"<form method=post action="/admin/accounts/{}/revoke" class="inline">{csrf}<button class="btn btn-sm">Revoke ({})</button></form> "#,
                a.id, a.active_sessions
            ));
        }
        if a.id != w.account.id {
            if a.suspended_at.is_some() {
                ops.push_str(&format!(
                    r#"<form method=post action="/admin/accounts/{}/unsuspend" class="inline">{csrf}<button class="btn btn-sm btn-primary">Unsuspend</button></form>"#,
                    a.id
                ));
            } else {
                ops.push_str(&format!(
                    r#"<form method=post action="/admin/accounts/{}/suspend" class="inline">{csrf}<button class="btn btn-sm btn-danger">Suspend</button></form>"#,
                    a.id
                ));
            }
        }
        rows.push_str(&format!(
            r#"<tr>
              <td>
                <div class="av-cell">
                  <span class="av-sm {}">{}</span>
                  <div>
                    <a href="/admin/users/{}" style="font-weight:600;text-decoration:none">{}</a>{}
                    <div class="muted" style="font-size:var(--text-xs)">{} · #{}</div>
                  </div>
                </div>
              </td>
              <td>{auth_pill} {status_pill}</td>
              <td class="mono">{}</td>
              <td>
                <form method=post action="/admin/accounts/{}/quota" style="display:inline-flex;gap:4px;align-items:center">{csrf}
                  <span class="mono">{}/</span>
                  <input class="in" name=limit value="{override_val}" placeholder="{default_limit}" style="width:52px;height:26px;padding:0 6px;font-size:12px" title="Custom project limit (blank = default {default_limit})">
                  <button class="btn btn-sm" style="height:26px;padding:0 8px">Set</button>
                </form>
                <div class="muted" style="font-size:11px">cap: {eff_limit}</div>
              </td>
              <td class="muted" style="white-space:nowrap">{}</td>
              <td style="text-align:right;white-space:nowrap">{ops}</td>
            </tr>"#,
            if is_op { "brand-av" } else { "" },
            initials(&a.email),
            a.id,
            if a.name.is_empty() { html(&a.email) } else { html(&a.name) },
            if is_op { r#" <span class="pill brand">Admin</span>"# } else { "" },
            html(&a.email),
            a.id,
            a.org_count,
            a.id,
            a.project_count,
            ago(now, a.created_at),
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan=6 class="muted" style="text-align:center;padding:28px">No users match.</td></tr>"#);
    }

    let flash = flash_banner(query);
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Users &amp; Quotas</h1>
            <p>Click any user for full God View inspection, override project caps, revoke sessions, or suspend accounts.</p>
          </div>
          <span class="pill">{} total</span>
        </div>
        {flash}
        <div class="adm-toolbar">
          <div class="adm-segs">
            {} {} {} {}
          </div>
          <form method=get action="/admin/users" style="display:flex;gap:8px">
            <input type=hidden name=status value="{}">
            <input class="in" name=q value="{}" placeholder="Search by name or email…" style="width:260px;height:32px;font-size:var(--text-sm)">
            <button class="btn btn-sm">Filter</button>
          </form>
        </div>
        <section class="card ov-card">
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>User</th><th>Auth &amp; Status</th><th>Orgs</th><th>Projects / Quota</th><th>Joined</th><th style="text-align:right">Moderation</th></tr></thead>
            <tbody>{rows}</tbody>
          </table></div>
        </section>"#,
        accounts.len(),
        tab("all", "All", accounts.len()),
        tab("active", "Active", c_active),
        tab("suspended", "Suspended", c_susp),
        tab("unverified", "Unverified", c_unv),
        html(status_f),
        html(query.get("q").map(String::as_str).unwrap_or("")),
    );
    Ok(page(cloud, StatusCode::OK, "Users · Admin", Some(w), &body))
}

fn view_user_detail(
    cloud: &Cloud,
    w: &Who,
    id: i64,
    query: &HashMap<String, String>,
) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let Some((a, orgs, projects)) = cloud.store().admin_account_detail(id, now)? else {
        return Ok(not_found(cloud));
    };
    let default_limit = cloud.config.max_projects_per_account;
    let eff_limit = a.max_projects_override.unwrap_or(default_limit);
    let override_val = a.max_projects_override.map(|v| v.to_string()).unwrap_or_default();
    let csrf = format!(r#"<input type=hidden name=csrf value="{}"><input type=hidden name=return value=detail>"#, html(&w.csrf));
    let flash = flash_banner(query);

    let mut org_rows = String::new();
    for (oid, oname, role) in &orgs {
        org_rows.push_str(&format!(
            r#"<tr><td><strong>{}</strong> <span class="muted mono">#{oid}</span></td><td><span class="pill">{}</span></td></tr>"#,
            html(oname),
            html(role),
        ));
    }
    if org_rows.is_empty() {
        org_rows.push_str(r#"<tr><td colspan=2 class="muted" style="text-align:center;padding:18px">No organizations.</td></tr>"#);
    }

    let mut proj_rows = String::new();
    for p in &projects {
        let r = html(&p.reference);
        let open_btn = if matches!(p.state, State::Awake | State::Asleep) {
            format!(
                r#"<form method=post action="/admin/projects/{r}/open" class="inline">{csrf}<button class="btn btn-sm btn-primary">Dashboard</button></form>"#
            )
        } else {
            String::new()
        };
        proj_rows.push_str(&format!(
            r#"<tr>
              <td><a href="/admin/projects/{r}" style="font-weight:600;text-decoration:none">{}</a><div class="muted mono" style="font-size:var(--text-xs)">{r}</div></td>
              <td>{}</td>
              <td class="mono">{}</td>
              <td style="text-align:right">{open_btn}</td>
            </tr>"#,
            html(&p.name),
            state_pill(p.state),
            html(&p.plan),
        ));
    }
    if proj_rows.is_empty() {
        proj_rows.push_str(r#"<tr><td colspan=4 class="muted" style="text-align:center;padding:18px">No projects owned.</td></tr>"#);
    }

    let mut mod_btns = String::new();
    if a.verified_at.is_none() {
        mod_btns.push_str(&format!(
            r#"<form method=post action="/admin/accounts/{id}/verify" class="inline">{csrf}<button class="btn btn-sm">Verify Email</button></form>"#
        ));
    }
    if a.active_sessions > 0 {
        mod_btns.push_str(&format!(
            r#"<form method=post action="/admin/accounts/{id}/revoke" class="inline">{csrf}<button class="btn btn-sm">Revoke {} Sessions</button></form>"#,
            a.active_sessions
        ));
    }
    if a.id != w.account.id {
        if a.suspended_at.is_some() {
            mod_btns.push_str(&format!(
                r#"<form method=post action="/admin/accounts/{id}/unsuspend" class="inline">{csrf}<button class="btn btn-sm btn-primary">Unsuspend Account</button></form>"#
            ));
        } else {
            mod_btns.push_str(&format!(
                r#"<form method=post action="/admin/accounts/{id}/suspend" class="inline">{csrf}<button class="btn btn-sm btn-danger">Suspend Account</button></form>"#
            ));
        }
    }

    let body = format!(
        r#"<div class="crumb"><a href="/admin/users">← Users &amp; Quotas</a></div>
        <div class="head">
          <div class="profile-row">
            <span class="av-lg">{}</span>
            <div class="profile-meta">
              <h1>{}</h1>
              <p class="mono">{}</p>
            </div>
          </div>
          <div class="head-act">{mod_btns}</div>
        </div>
        {flash}
        <div class="adm-split">
          <section class="card ov-card">
            <div class="ov-card-h"><h2>Owned Projects ({})</h2></div>
            <div class="scroll"><table class="ov-table"><thead><tr><th>Project</th><th>State</th><th>Plan</th><th style="text-align:right">Access</th></tr></thead><tbody>{proj_rows}</tbody></table></div>
          </section>
          <div style="display:flex;flex-direction:column;gap:var(--gap)">
            <section class="card ov-card">
              <div class="ov-card-h"><h2>Identity &amp; Quota</h2></div>
              <div class="ov-card-b">
                <dl class="kv">
                  <dt>Account ID</dt><dd class="mono">#{id}</dd>
                  <dt>Clerk User ID</dt><dd class="mono">{}</dd>
                  <dt>Active Sessions</dt><dd class="mono">{}</dd>
                  <dt>Joined</dt><dd>{}</dd>
                  <dt>Project Cap</dt>
                  <dd>
                    <form method=post action="/admin/accounts/{id}/quota" style="display:flex;gap:8px;align-items:center">{csrf}
                      <input class="in" name=limit value="{override_val}" placeholder="{default_limit}" style="width:90px;height:30px">
                      <button class="btn btn-sm">Update (cap: {eff_limit})</button>
                    </form>
                  </dd>
                </dl>
              </div>
            </section>
            <section class="card ov-card">
              <div class="ov-card-h"><h2>Organizations ({})</h2></div>
              <div class="scroll"><table class="ov-table"><thead><tr><th>Organization</th><th>Role</th></tr></thead><tbody>{org_rows}</tbody></table></div>
            </section>
          </div>
        </div>"#,
        initials(&a.email),
        if a.name.is_empty() { html(&a.email) } else { html(&a.name) },
        html(&a.email),
        projects.len(),
        html(a.clerk_user_id.as_deref().unwrap_or("Local Argon2id")),
        a.active_sessions,
        ago(now, a.created_at),
        orgs.len(),
    );
    Ok(page(cloud, StatusCode::OK, &format!("{} · User · Admin", a.email), Some(w), &body))
}

fn view_orgs(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let q = query.get("q").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    let orgs = cloud.store().admin_orgs()?;
    let mut rows = String::new();
    for o in orgs.iter().filter(|o| {
        q.is_empty()
            || o.name.to_ascii_lowercase().contains(&q)
            || o.owner_email.to_ascii_lowercase().contains(&q)
    }) {
        rows.push_str(&format!(
            r#"<tr>
              <td><div class="av-cell"><span class="org-ic">{}</span><div><strong>{}</strong> <span class="muted mono">#{}</span></div></div></td>
              <td>{}</td>
              <td class="mono">{}</td>
              <td class="mono">{}</td>
              <td style="text-align:right"><a class="btn btn-sm" href="/admin/projects?q={}">View projects</a></td>
            </tr>"#,
            initials(&o.name),
            html(&o.name),
            o.id,
            html(&o.owner_email),
            o.member_count,
            o.project_count,
            crate::saas::util::encode(&o.name),
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan=5 class="muted" style="text-align:center;padding:28px">No organizations match.</td></tr>"#);
    }
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Organizations</h1>
            <p>All customer workspaces across the platform.</p>
          </div>
          <span class="pill">{} total</span>
        </div>
        <div class="adm-toolbar">
          <span class="muted" style="font-size:var(--text-xs)">Filter workspaces by name or owner email</span>
          <form method=get action="/admin/orgs" style="display:flex;gap:8px">
            <input class="in" name=q value="{}" placeholder="Search org or owner…" style="width:260px;height:32px;font-size:var(--text-sm)">
            <button class="btn btn-sm">Filter</button>
          </form>
        </div>
        <section class="card ov-card">
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>Organization</th><th>Owner</th><th>Members</th><th>Projects</th><th style="text-align:right">Inspect</th></tr></thead>
            <tbody>{rows}</tbody>
          </table></div>
        </section>"#,
        orgs.len(),
        html(query.get("q").map(String::as_str).unwrap_or("")),
    );
    Ok(page(cloud, StatusCode::OK, "Organizations · Admin", Some(w), &body))
}

fn view_traffic(cloud: &Cloud, w: &Who) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let (summary, hourly, mut projects) = {
        let store = cloud.store();
        (
            store.admin_summary(now)?,
            store.admin_hourly_traffic(now, 24)?,
            store.admin_projects(now)?,
        )
    };
    projects.sort_by(|a, b| b.2.cmp(&a.2));
    let mut rows = String::new();
    for (p, org, reqs, errs) in &projects {
        let rate = if *reqs > 0 { (*errs as f64 / *reqs as f64) * 100.0 } else { 0.0 };
        rows.push_str(&format!(
            r#"<tr>
              <td><a href="/admin/projects/{}" style="font-weight:600;text-decoration:none">{}</a> <span class="muted mono">{}</span></td>
              <td class="muted">{}</td>
              <td>{}</td>
              <td class="mono">{reqs}</td>
              <td class="mono" style="color:var(--destructive)">{errs}</td>
              <td class="mono">{rate:.1}%</td>
            </tr>"#,
            html(&p.reference),
            html(&p.name),
            html(&p.reference),
            if org.is_empty() { html(&p.owner_email) } else { html(org) },
            state_pill(p.state),
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan=6 class="muted" style="text-align:center;padding:28px">No traffic recorded yet.</td></tr>"#);
    }
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Traffic &amp; Error Rates</h1>
            <p>24-hour and 7-day request telemetry across all hosted projects.</p>
          </div>
          <span class="pill">{} req (24h) · {} req (7d)</span>
        </div>
        <section class="card ov-card">
          <div class="ov-card-h"><h2>Hourly Request Distribution (24h)</h2><span class="sp"></span><span class="pill">{} errors</span></div>
          <div class="ov-card-b adm-chart-wrap">{}</div>
        </section>
        <section class="card ov-card">
          <div class="ov-card-h"><h2>Top Projects by 24h Traffic</h2></div>
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>Project</th><th>Org / Owner</th><th>State</th><th>24h Requests</th><th>24h Errors</th><th>Error Rate</th></tr></thead>
            <tbody>{rows}</tbody>
          </table></div>
        </section>"#,
        summary.req_24h,
        summary.req_7d,
        summary.err_24h,
        traffic_svg(&hourly),
    );
    Ok(page(cloud, StatusCode::OK, "Traffic · Admin", Some(w), &body))
}

fn view_mcp(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let grants = cloud.store().admin_mcp_grants(now)?;
    let csrf = format!(r#"<input type=hidden name=csrf value="{}">"#, html(&w.csrf));
    let mut rows = String::new();
    for g in &grants {
        let kind_pill = if g.kind == "oauth" {
            r#"<span class="pill brand">OAuth 2.1</span>"#
        } else {
            r#"<span class="pill">Bearer</span>"#
        };
        let scope_pill = if g.writable {
            r#"<span class="pill paused">Full admin</span>"#
        } else {
            r#"<span class="pill info-p">Read only</span>"#
        };
        let rem = if g.expires_at > now {
            format!("in {}", span(g.expires_at - now))
        } else {
            "refreshable".into()
        };
        rows.push_str(&format!(
            r#"<tr>
              <td><strong>{}</strong></td>
              <td>{kind_pill} {scope_pill}</td>
              <td>{}<div class="muted" style="font-size:var(--text-xs)">{}</div></td>
              <td class="muted">{rem}</td>
              <td style="text-align:right">
                <form method=post action="/admin/mcp/{}/{}/revoke" class="inline">{csrf}<button class="btn btn-sm btn-danger">Revoke</button></form>
              </td>
            </tr>"#,
            html(&g.client_name),
            html(&g.account_email),
            html(&g.org_name),
            g.kind,
            g.id,
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan=5 class="muted" style="text-align:center;padding:28px">No active MCP OAuth grants or bearer tokens.</td></tr>"#);
    }
    let flash = flash_banner(query);
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>MCP &amp; OAuth Connections</h1>
            <p>All active control-plane MCP OAuth 2.1 grants and bearer tokens across organizations.</p>
          </div>
          <span class="pill">{} active</span>
        </div>
        {flash}
        <section class="card ov-card">
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>Client / Agent</th><th>Auth &amp; Scope</th><th>Account &amp; Org</th><th>Expires</th><th style="text-align:right">Action</th></tr></thead>
            <tbody>{rows}</tbody>
          </table></div>
        </section>"#,
        grants.len(),
    );
    Ok(page(cloud, StatusCode::OK, "MCP & OAuth · Admin", Some(w), &body))
}

fn view_sql(cloud: &Cloud, w: &Who, sql: &str, execute: bool) -> anyhow::Result<Response<Out>> {
    let presets = [
        ("Tables", "SELECT name, type FROM sqlite_master WHERE type IN ('table','index') ORDER BY type, name"),
        ("Top Traffic (7d)", "SELECT project, SUM(requests) AS reqs, SUM(errors) AS errs FROM request_hours GROUP BY project ORDER BY reqs DESC LIMIT 25"),
        ("Active Sessions", "SELECT a.email, COUNT(*) AS sessions, MAX(s.expires_at) AS latest_exp FROM sessions s JOIN accounts a ON a.id = s.account_id GROUP BY a.email ORDER BY sessions DESC"),
        ("Project States", "SELECT state, plan, COUNT(*) AS total FROM projects GROUP BY state, plan ORDER BY total DESC"),
        ("Recent Audit", "SELECT id, admin_email, action, target, detail FROM admin_audit ORDER BY id DESC LIMIT 30"),
    ];
    let default_sql = presets[0].1;
    let active_sql = if sql.trim().is_empty() { default_sql } else { sql.trim() };
    let csrf = format!(r#"<input type=hidden name=csrf value="{}">"#, html(&w.csrf));

    let mut preset_links = String::new();
    for (label, q) in presets {
        preset_links.push_str(&format!(
            r#"<a class="adm-preset" href="/admin/sql?q={}">{label}</a>"#,
            crate::saas::util::encode(q),
        ));
    }

    let result_html = if execute || !sql.trim().is_empty() {
        let t0 = Instant::now();
        let res = cloud.store().admin_readonly_sql(active_sql, 200);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if execute {
            let preview: String = active_sql.chars().take(120).collect();
            let _ = cloud
                .store()
                .log_admin_action(&w.account.email, "sql.query", "registry", &preview, cloud.now());
        }
        match res {
            Ok((cols, rows, truncated)) => {
                let mut th = String::new();
                for c in &cols {
                    th.push_str(&format!("<th>{}</th>", html(c)));
                }
                let mut tb = String::new();
                for r in &rows {
                    tb.push_str("<tr>");
                    for cell in r {
                        tb.push_str(&format!(r#"<td class="mono">{}</td>"#, html(cell)));
                    }
                    tb.push_str("</tr>");
                }
                if tb.is_empty() {
                    tb.push_str(&format!(
                        r#"<tr><td colspan={} class="muted" style="text-align:center;padding:20px">Query returned 0 rows.</td></tr>"#,
                        cols.len().max(1)
                    ));
                }
                let trunc_note = if truncated { " (capped at 200)" } else { "" };
                format!(
                    r#"<section class="card ov-card">
                      <div class="ov-card-h">
                        <h2>Query Results</h2>
                        <span class="sp"></span>
                        <span class="pill awake">{} rows{trunc_note} · {elapsed_ms:.2} ms</span>
                      </div>
                      <div class="scroll"><table class="ov-table"><thead><tr>{th}</tr></thead><tbody>{tb}</tbody></table></div>
                    </section>"#,
                    rows.len()
                )
            }
            Err(e) => notice(&format!("SQL error: {e}"), "err"),
        }
    } else {
        String::new()
    };

    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Platform Registry SQL Console</h1>
            <p>Read-only SQLite God View over <code>accounts</code>, <code>organizations</code>, <code>projects</code>, <code>sessions</code>, <code>request_hours</code>, and <code>admin_audit</code>.</p>
          </div>
          <span class="pill info-p">Read-Only Guard Active</span>
        </div>
        <section class="card ov-card">
          <div class="ov-card-h"><h2>SQL Query</h2><span class="sp"></span><div class="adm-presets">{preset_links}</div></div>
          <div class="ov-card-b">
            <form method=post action="/admin/sql" style="display:flex;flex-direction:column;gap:12px">
              {csrf}
              <textarea class="adm-sql-box" name=sql spellcheck="false" aria-label="Read-only SQL query">{}</textarea>
              <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap">
                <span class="muted" style="font-size:var(--text-xs)">Enforced by SQLite <code>sqlite3_stmt_readonly</code> — writes are rejected at engine level.</span>
                <button class="btn btn-primary">Run Query</button>
              </div>
            </form>
          </div>
        </section>
        {result_html}"#,
        html(active_sql),
    );
    Ok(page(cloud, StatusCode::OK, "SQL Console · Admin", Some(w), &body))
}

fn view_audit(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let prefix = query.get("prefix").map(String::as_str).unwrap_or("");
    let entries = cloud.store().admin_audit_filtered(prefix, 200)?;

    let tab = |p: &str, label: &str| {
        let cur = if prefix == p { r#" aria-current="page""# } else { "" };
        let href = if p.is_empty() { "/admin/audit".into() } else { format!("/admin/audit?prefix={p}") };
        format!(r#"<a class="adm-seg" href="{href}"{cur}>{label}</a>"#)
    };

    let mut rows = String::new();
    for a in &entries {
        rows.push_str(&format!(
            r#"<tr>
              <td class="muted" style="white-space:nowrap">{}</td>
              <td>{}</td>
              <td><span class="pill">{}</span></td>
              <td class="mono">{}</td>
              <td class="muted">{}</td>
            </tr>"#,
            ago(now, a.created_at),
            html(&a.admin_email),
            html(&a.action),
            html(&a.target),
            if a.detail.is_empty() { "—".into() } else { html(&a.detail) },
        ));
    }
    if rows.is_empty() {
        rows.push_str(r#"<tr><td colspan=5 class="muted" style="text-align:center;padding:28px">No operator actions recorded for this filter.</td></tr>"#);
    }
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>Operator Audit Log</h1>
            <p>Immutable trail of all super-admin lifecycle, quota, moderation, SQL, and impersonation actions.</p>
          </div>
          <div class="head-act">
            <a class="btn btn-sm" href="/admin/audit.csv">Export CSV</a>
            <span class="pill">{} entries</span>
          </div>
        </div>
        <div class="adm-toolbar">
          <div class="adm-segs">
            {} {} {} {} {} {}
          </div>
        </div>
        <section class="card ov-card">
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>When</th><th>Operator</th><th>Action</th><th>Target</th><th>Detail</th></tr></thead>
            <tbody>{rows}</tbody>
          </table></div>
        </section>"#,
        entries.len(),
        tab("", "All"),
        tab("project.", "Projects"),
        tab("account.", "Users"),
        tab("mcp.", "MCP"),
        tab("system.", "System"),
        tab("sql.", "SQL"),
    );
    Ok(page(cloud, StatusCode::OK, "Audit Log · Admin", Some(w), &body))
}

fn export_audit_csv(cloud: &Cloud) -> anyhow::Result<Response<Out>> {
    let entries = cloud.store().admin_audit_log(1000)?;
    let mut csv = String::from("id,timestamp,operator,action,target,detail\n");
    for a in entries {
        let esc = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        csv.push_str(&format!(
            "{},{},{},{},{},{}\n",
            a.id,
            a.created_at,
            esc(&a.admin_email),
            esc(&a.action),
            esc(&a.target),
            esc(&a.detail),
        ));
    }
    let mut res = with_headers(full(StatusCode::OK, "text/csv; charset=utf-8", csv));
    res.headers_mut().insert(
        hyper::header::CONTENT_DISPOSITION,
        hyper::header::HeaderValue::from_static("attachment; filename=\"forkbase-admin-audit.csv\""),
    );
    Ok(res)
}

fn api_telemetry(cloud: &Cloud) -> anyhow::Result<Response<Out>> {
    let now = cloud.now();
    let s = cloud.store().admin_summary(now)?;
    let host = host_telemetry(&cloud.config.data_root);
    let body = serde_json::json!({
        "timestamp": now,
        "accounts": s.total_accounts,
        "verified_accounts": s.verified_accounts,
        "orgs": s.total_orgs,
        "projects": s.total_projects,
        "awake": s.awake,
        "asleep": s.asleep,
        "paused": s.paused,
        "failed": s.failed,
        "active_sessions": s.active_sessions,
        "req_24h": s.req_24h,
        "err_24h": s.err_24h,
        "req_7d": s.req_7d,
        "disk_pct": host.disk_pct,
        "host_primary": host.primary,
        "host_secondary": host.secondary,
    })
    .to_string();
    Ok(with_headers(full(StatusCode::OK, "application/json; charset=utf-8", body)))
}

fn view_system(cloud: &Cloud, w: &Who, query: &HashMap<String, String>) -> anyhow::Result<Response<Out>> {
    let c = &cloud.config;
    let csrf = format!(r#"<input type=hidden name=csrf value="{}">"#, html(&w.csrf));
    let clerk_desc = match &cloud.clerk {
        Some(ck) => format!("Enabled ({})", ck.frontend_api()),
        None => "Disabled (local Argon2id auth)".into(),
    };
    let mail_desc = match &c.mail {
        MailConfig::Log => "Log only (dev)".into(),
        MailConfig::Smtp { url, from, .. } => format!("{url} · {from}"),
    };
    let archive_desc = match &c.archive {
        ArchiveConfig::S3 { bucket, prefix } => format!("s3://{bucket}/{prefix}"),
        ArchiveConfig::Dir { dir } => format!("dir:{}", dir.display()),
    };
    let mut plan_rows = String::new();
    for (name, pl) in &c.plans {
        plan_rows.push_str(&format!(
            r#"<tr>
              <td><strong>{}</strong></td>
              <td class="mono">{} MB</td>
              <td class="mono">{:.2} vCPU</td>
              <td class="mono">{}</td>
              <td>{}</td>
            </tr>"#,
            html(name),
            pl.memory_mb,
            pl.cpus,
            pl.pids,
            if pl.sleeps {
                r#"<span class="pill awake">Sleeps after idle</span>"#
            } else {
                r#"<span class="pill info-p">Always awake</span>"#
            },
        ));
    }
    let flash = flash_banner(query);
    let body = format!(
        r#"<div class="head">
          <div>
            <h1>System &amp; Lifecycle</h1>
            <p>Live runtime configuration, telemetry API, and manual lifecycle controls.</p>
          </div>
          <div class="head-act">
            <a class="btn btn-sm" href="/admin/api/telemetry" target="_blank" rel="noopener">JSON Telemetry</a>
            <form method=post action="/admin/system/sweep" class="inline">
              {csrf}
              <button class="btn btn-primary">Run Lifecycle Sweep Now</button>
            </form>
          </div>
        </div>
        {flash}
        <section class="card ov-card">
          <div class="ov-card-h"><h2>Runtime Configuration</h2></div>
          <div class="ov-card-b">
            <dl class="kv">
              <dt>Runtime Mode</dt><dd class="mono">{:?}</dd>
              <dt>Base Domain</dt><dd class="mono">{}</dd>
              <dt>Console URL</dt><dd class="mono">{}</dd>
              <dt>Auth Provider</dt><dd>{}</dd>
              <dt>Archive Storage</dt><dd class="mono">{}</dd>
              <dt>SMTP Mailer</dt><dd class="mono">{}</dd>
              <dt>Idle Sleep Timer</dt><dd>{}</dd>
              <dt>Archive Pause Timer</dt><dd>{}</dd>
              <dt>Delete After Pause</dt><dd>{}</dd>
              <dt>Default Project Cap</dt><dd class="mono">{} per account</dd>
              <dt>Per-Project Disk Cap</dt><dd class="mono">{} MB</dd>
              <dt>Session TTL</dt><dd>{} (rolling)</dd>
              <dt>Admin Allowlist</dt><dd class="mono">{}</dd>
            </dl>
          </div>
        </section>
        <section class="card ov-card">
          <div class="ov-card-h"><h2>Resource Plans</h2></div>
          <div class="scroll"><table class="ov-table">
            <thead><tr><th>Plan</th><th>Memory</th><th>CPU</th><th>PIDs</th><th>Sleep Policy</th></tr></thead>
            <tbody>{plan_rows}</tbody>
          </table></div>
        </section>"#,
        c.runtime,
        html(&c.base_domain),
        html(&c.console_url),
        html(&clerk_desc),
        html(&archive_desc),
        html(&mail_desc),
        span(c.sleep_after_s),
        span(c.pause_after_s),
        span(c.delete_after_s),
        c.max_projects_per_account,
        c.disk_quota_mb,
        span(c.session_ttl_s),
        html(&c.admin_emails.join(", ")),
    );
    Ok(page(cloud, StatusCode::OK, "System · Admin", Some(w), &body))
}

// ---------------------------------------------------------------- Helpers

fn flash_banner(query: &HashMap<String, String>) -> String {
    let ok = match query.get("m").map(String::as_str) {
        Some("wake") => notice("Project woken.", "ok"),
        Some("sleep") => notice("Project put to sleep.", "ok"),
        Some("pause") => notice("Project archived to S3 and paused.", "ok"),
        Some("restore") => notice("Project restored from archive.", "ok"),
        Some("delete") => notice("Project permanently deleted.", "ok"),
        Some("plan") => notice("Project resource plan updated.", "ok"),
        Some("bulk_sleep") => notice("Fleet sleep sweep completed.", "ok"),
        Some("bulk_wake") => notice("Fleet wake sweep completed.", "ok"),
        Some("revoked") => notice("Sessions or credentials revoked.", "ok"),
        Some("verified") => notice("Account marked as verified.", "ok"),
        Some("suspend") => notice("Account suspended and all sessions revoked.", "ok"),
        Some("unsuspend") => notice("Account unsuspended.", "ok"),
        Some("quota") => notice("Account project quota updated.", "ok"),
        Some("swept") => notice("Lifecycle sweep completed.", "ok"),
        _ => String::new(),
    };
    let err = match query.get("e").map(String::as_str) {
        Some("confirm") => notice("Type the exact project ref to confirm permanent deletion.", "err"),
        Some("action") => notice("Action could not be completed. Check server logs.", "err"),
        Some("self") => notice("You cannot suspend your own super-admin account.", "err"),
        Some("quota") => notice("Enter a whole number between 0 and 100 (or blank for default).", "err"),
        Some("state") => notice("Restore a paused project before opening its dashboard.", "err"),
        _ => String::new(),
    };
    format!("{ok}{err}")
}

fn state_pill(state: State) -> String {
    let cls = match state {
        State::Awake => "awake",
        State::Paused => "paused",
        State::Failed | State::Deleted => "failed",
        _ => "",
    };
    format!(r#"<span class="pill {cls}">{}</span>"#, state.as_str())
}

fn sparkline_svg(hourly: &[(u64, u64, u64)]) -> String {
    let max_v = hourly.iter().map(|(_, r, _)| *r).max().unwrap_or(0).max(1) as f64;
    let w = 180.0_f64;
    let h = 24.0_f64;
    let n = hourly.len().max(2) as f64;
    let pts: Vec<String> = hourly
        .iter()
        .enumerate()
        .map(|(i, (_, r, _))| {
            let x = (i as f64 / (n - 1.0)) * w;
            let y = h - 2.0 - ((*r as f64 / max_v) * (h - 5.0));
            format!("{x:.1},{y:.1}")
        })
        .collect();
    format!(
        r#"<svg viewBox="0 0 {w} {h}" style="width:100%;height:24px;display:block" preserveAspectRatio="none" aria-hidden="true"><polyline fill="none" stroke="var(--brand-fill)" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" points="{}"/></svg>"#,
        pts.join(" ")
    )
}

fn traffic_svg(hourly: &[(u64, u64, u64)]) -> String {
    let max_v = hourly.iter().map(|(_, r, _)| *r).max().unwrap_or(0).max(4);
    let w = 720.0_f64;
    let h = 156.0_f64;
    let pad_l = 38.0_f64;
    let pad_b = 22.0_f64;
    let plot_w = w - pad_l - 8.0;
    let plot_h = h - pad_b - 10.0;
    let n = hourly.len().max(1);
    let step = plot_w / n as f64;
    let bar_w = (step * 0.62).max(5.0);

    let mut out = format!(
        r#"<svg viewBox="0 0 {w} {h}" style="width:100%;height:156px;display:block;overflow:visible" role="img" aria-label="Hourly requests bar chart">"#
    );
    for i in 0..=3 {
        let frac = i as f64 / 3.0;
        let y = 10.0 + plot_h * (1.0 - frac);
        let label = ((max_v as f64) * frac).round() as u64;
        out.push_str(&format!(
            r#"<line class="adm-chart-grid" x1="{pad_l}" y1="{y:.1}" x2="{:.1}" y2="{y:.1}"/>"#,
            w - 8.0
        ));
        out.push_str(&format!(
            r#"<text class="adm-chart-ax" x="{:.1}" y="{:.1}" text-anchor="end">{label}</text>"#,
            pad_l - 6.0,
            y + 3.0
        ));
    }
    for (i, (_, reqs, errs)) in hourly.iter().enumerate() {
        let x = pad_l + i as f64 * step + (step - bar_w) / 2.0;
        let bh = if *reqs > 0 {
            ((*reqs as f64 / max_v as f64) * plot_h).max(3.5)
        } else {
            1.5
        };
        let y = 10.0 + plot_h - bh;
        let fill = if *reqs == 0 {
            "var(--border-control)"
        } else {
            "var(--brand-fill)"
        };
        let ago_h = n.saturating_sub(1 + i);
        let lbl = if ago_h == 0 { "now".into() } else { format!("-{ago_h}h") };
        out.push_str(&format!(
            r#"<g><title>{lbl}: {reqs} requests, {errs} errors</title><rect x="{x:.1}" y="{y:.1}" width="{bar_w:.1}" height="{bh:.1}" rx="3" fill="{fill}"/>"#
        ));
        if *errs > 0 {
            let eh = ((*errs as f64 / max_v as f64) * plot_h).clamp(3.0, bh);
            let ey = 10.0 + plot_h - eh;
            out.push_str(&format!(
                r#"<rect x="{x:.1}" y="{ey:.1}" width="{bar_w:.1}" height="{eh:.1}" rx="2" fill="var(--destructive)"/>"#
            ));
        }
        out.push_str("</g>");
        if i % 4 == 0 || i + 1 == n {
            out.push_str(&format!(
                r#"<text class="adm-chart-ax" x="{:.1}" y="{:.1}" text-anchor="middle">{lbl}</text>"#,
                x + bar_w / 2.0,
                h - 4.0
            ));
        }
    }
    out.push_str("</svg>");
    out
}

fn initials(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("A");
    let mut chars = local.chars().filter(|c| c.is_ascii_alphanumeric());
    let a = chars.next().unwrap_or('A').to_ascii_uppercase();
    let b = chars.next().map(|c| c.to_ascii_uppercase());
    match b {
        Some(c) => format!("{a}{c}"),
        None => a.to_string(),
    }
}

fn ago(now: u64, ts: u64) -> String {
    if ts == 0 || ts > now {
        return "just now".into();
    }
    let d = now - ts;
    if d < 60 {
        "just now".into()
    } else {
        format!("{} ago", span(d))
    }
}

struct HostTelemetry {
    primary: String,
    secondary: String,
    disk_pct: f64,
}

fn host_telemetry(data_root: &Path) -> HostTelemetry {
    let mut disk_pct = 0.0_f64;
    let disk = fs_disk_usage(data_root).map(|(used, total)| {
        let pct = if total > 0 { (used as f64 / total as f64) * 100.0 } else { 0.0 };
        disk_pct = pct;
        format!(
            "{:.1}/{:.0} GB disk",
            used as f64 / (1024.0 * 1024.0 * 1024.0),
            total as f64 / (1024.0 * 1024.0 * 1024.0),
        )
    });
    let mem = linux_mem_usage();
    let load = linux_loadavg();
    let primary = disk.unwrap_or_else(|| "Healthy".into());
    let secondary = match (mem, load) {
        (Some(m), Some(l)) => format!("{m} · load {l}"),
        (Some(m), None) => m,
        (None, Some(l)) => format!("load {l}"),
        (None, None) => format!("root: {}", data_root.display()),
    };
    HostTelemetry { primary, secondary, disk_pct }
}

fn linux_mem_usage() -> Option<String> {
    let txt = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next()?.parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next()?.parse().ok()?;
        }
    }
    if total_kb == 0 {
        return None;
    }
    let used_mb = total_kb.saturating_sub(avail_kb) / 1024;
    let total_mb = total_kb / 1024;
    Some(format!("{used_mb}/{total_mb} MB RAM"))
}

fn linux_loadavg() -> Option<String> {
    let txt = std::fs::read_to_string("/proc/loadavg").ok()?;
    txt.split_whitespace().next().map(String::from)
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in rd.flatten() {
        let Ok(md) = entry.metadata() else { continue };
        if md.is_file() {
            total = total.saturating_add(md.len());
        } else if md.is_dir() {
            total = total.saturating_add(dir_size_bytes(&entry.path()));
        }
    }
    total
}

#[cfg(unix)]
fn fs_disk_usage(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let frsize = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
    let total = (stat.f_blocks as u64).saturating_mul(frsize);
    let avail = (stat.f_bavail as u64).saturating_mul(frsize);
    let used = total.saturating_sub(avail);
    Some((used, total))
}

#[cfg(not(unix))]
fn fs_disk_usage(_path: &Path) -> Option<(u64, u64)> {
    None
}

fn icon(name: &str) -> &'static str {
    match name {
        "grid" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/></svg>"#,
        "db" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><ellipse cx="12" cy="5" rx="8" ry="3"/><path d="M4 5v14c0 1.66 3.58 3 8 3s8-1.34 8-3V5"/><path d="M4 12c0 1.66 3.58 3 8 3s8-1.34 8-3"/></svg>"#,
        "users" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><circle cx="9" cy="8" r="3.5"/><path d="M3 20a6 6 0 0 1 12 0"/><circle cx="17" cy="9" r="2.5"/><path d="M16 20a5 5 0 0 1 5-4"/></svg>"#,
        "org" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M3 21h18"/><path d="M5 21V7l7-4 7 4v14"/><path d="M9 9h1m4 0h1m-6 4h1m4 0h1"/></svg>"#,
        "chart" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 19V9m5 10V5m5 14v-7m5 7V8"/></svg>"#,
        "plug" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 22v-5"/><path d="M9 8V2m6 6V2"/><path d="M6 8h12v4a6 6 0 0 1-12 0Z"/></svg>"#,
        "terminal" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>"#,
        "shield" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3l7 3v6c0 5-3.5 8-7 9-3.5-1-7-4-7-9V6l7-3Z"/></svg>"#,
        "sliders" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16"/><circle cx="9" cy="6" r="2"/><circle cx="15" cy="12" r="2"/><circle cx="11" cy="18" r="2"/></svg>"#,
        "back" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M19 12H5m6-6-6 6 6 6"/></svg>"#,
        "search" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"#,
        "menu" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6h18M3 12h18M3 18h18"/></svg>"#,
        "logout" => r#"<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="M16 17l5-5-5-5M21 12H9"/></svg>"#,
        _ => "",
    }
}
