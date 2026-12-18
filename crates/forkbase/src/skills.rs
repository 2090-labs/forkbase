//! The skill pack for coding agents, built into the binary so every server hands out the docs of its own version:
//!
//! - `GET /skills/index.json`: the skills and their files;
//! - `GET /skills/{skill}/{path}`: one file (`forkbase/SKILL.md`, `forkbase/references/auth.md`, ...);
//! - `GET /skills/install.sh`: a script that downloads the pack into `.claude/skills` (or the folder it's given);
//! - `GET /skill/SKILL.md`, `GET /skill/setup.md`: the agent and setup skills at their first addresses;
//! - `GET /llms.txt`, `GET /llms-full.txt`: the docs for language models.
//!
//! The files are `skills/` and `llms.txt` and `docs/llms-full.txt` in the repository; `docs/build-llms.sh` copies the
//! docs into `skills/forkbase/references/` and rebuilds `llms-full.txt`.

use crate::App;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;

macro_rules! files {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../../../skills/", $path)))),*]
    };
}

/// Every file of the pack, by its path under `skills/`.
pub const FILES: &[(&str, &str)] = files![
    "forkbase/SKILL.md",
    "forkbase/references/getting-started.md",
    "forkbase/references/cloud.md",
    "forkbase/references/concepts.md",
    "forkbase/references/recipes.md",
    "forkbase/references/agent-setup.md",
    "forkbase/references/auth.md",
    "forkbase/references/rest.md",
    "forkbase/references/realtime.md",
    "forkbase/references/storage.md",
    "forkbase/references/vectors.md",
    "forkbase/references/memory.md",
    "forkbase/references/agents.md",
    "forkbase/references/chat.md",
    "forkbase/references/jobs.md",
    "forkbase/references/mcp.md",
    "forkbase/references/sdks.md",
    "forkbase/references/dashboard.md",
    "forkbase/references/configuration.md",
    "forkbase/references/cli.md",
    "forkbase/references/requirements.md",
    "forkbase/references/install.md",
    "forkbase/references/docker.md",
    "forkbase/references/http-reference.md",
    "forkbase/references/self-hosting.md",
    "forkbase/references/troubleshooting.md",
    "forkbase/references/skills.md",
    "forkbase-agent/SKILL.md",
    "forkbase-setup/SKILL.md",
];

const LLMS: &str = include_str!("../../../llms.txt");
const LLMS_FULL: &str = include_str!("../../../docs/llms-full.txt");

pub fn router(app: App) -> Router {
    Router::new()
        .route("/skills/index.json", get(index))
        .route("/skills/install.sh", get(install))
        .route("/skills/{skill}/{*path}", get(file))
        .route("/skill/SKILL.md", get(|| async { markdown(find("forkbase-agent/SKILL.md")) }))
        .route("/skill/setup.md", get(|| async { markdown(find("forkbase-setup/SKILL.md")) }))
        .route("/llms.txt", get(|| async { text(LLMS) }))
        .route("/llms-full.txt", get(|| async { text(LLMS_FULL) }))
        .with_state(app)
}

fn find(path: &str) -> Option<&'static str> {
    FILES.iter().find(|(p, _)| *p == path).map(|(_, t)| *t)
}

fn markdown(t: Option<&'static str>) -> Response {
    match t {
        Some(t) => ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], t).into_response(),
        None => (StatusCode::NOT_FOUND, "no such file in the skill pack").into_response(),
    }
}

fn text(t: &'static str) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], t).into_response()
}

/// The skills, their files, and where to get them.
async fn index(State(app): State<App>) -> Response {
    let mut skills: Vec<(&str, Vec<&str>)> = vec![];
    for (path, _) in FILES {
        let (skill, rest) = path.split_once('/').unwrap_or((path, ""));
        match skills.iter_mut().find(|(s, _)| *s == skill) {
            Some((_, files)) => files.push(rest),
            None => skills.push((skill, vec![rest])),
        }
    }
    let base = format!("{}/skills", app.external.trim_end_matches('/'));
    let list: Vec<_> = skills.into_iter().map(|(name, files)| json!({ "name": name, "files": files })).collect();
    axum::Json(json!({
        "version": fb_core::VERSION,
        "base": base,
        "install": format!("curl -fsSL {base}/install.sh | sh"),
        "skills": list,
    }))
    .into_response()
}

async fn file(Path((skill, path)): Path<(String, String)>) -> Response {
    markdown(find(&format!("{skill}/{path}")))
}

/// A POSIX shell script that downloads every file of the pack from this server into `$1` (default `.claude/skills`).
async fn install(State(app): State<App>) -> Response {
    let base = format!("{}/skills", app.external.trim_end_matches('/'));
    let mut s = String::from(
        "#!/bin/sh\n# Installs Forkbase's skills for coding agents (Claude Code reads .claude/skills; point others at it).\n\
         #   curl -fsSL <forkbase>/skills/install.sh | sh                  # into ./.claude/skills\n\
         #   curl -fsSL <forkbase>/skills/install.sh | sh -s -- <folder>   # anywhere else\nset -eu\n",
    );
    s.push_str(&format!("base='{base}'\ndir=\"${{1:-.claude/skills}}\"\n"));
    for (path, _) in FILES {
        let folder = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        s.push_str(&format!("mkdir -p \"$dir/{folder}\" && curl -fsSL \"$base/{path}\" -o \"$dir/{path}\"\n"));
    }
    s.push_str(&format!(
        "echo \"forkbase: installed {} skill files ({}) into $dir\"\n",
        FILES.len(),
        "forkbase, forkbase-agent, forkbase-setup"
    ));
    ([(header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], s).into_response()
}
