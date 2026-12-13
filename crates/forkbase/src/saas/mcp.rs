//! Stateless console MCP. A token is bound to one account and organization.
//! Project selection lives on each tool call, never in shared connection state.
use super::{
    config::RuntimeKind,
    router::{Out, full, message},
    service::{Cloud, Entry},
    util,
};
use crate::{
    mcp::{VERSIONS, project_tools, rpc_error, rpc_ok, tool},
    oauth::MemberGrant,
    team::Role,
};
use axum::response::{IntoResponse, Json};
use hyper::{Method, Request, Response, StatusCode, body::Incoming, header};
use serde_json::{Value, json};

pub(super) async fn handle(cloud: &Cloud, req: Request<Incoming>) -> Response<Out> {
    if req.method() != Method::POST {
        return full(StatusCode::METHOD_NOT_ALLOWED, "text/plain", "Use POST");
    }
    if req
        .headers()
        .get(header::ORIGIN)
        .is_some_and(|v| v != cloud.config.console_url.trim_end_matches('/'))
    {
        return full(StatusCode::FORBIDDEN, "text/plain", "Invalid origin");
    }
    let hash = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.starts_with("fbmc_") || v.starts_with("fbmo_"))
        .map(util::sha256_hex);
    let access = hash
        .as_ref()
        .and_then(|h| cloud.store().mcp_access(h, cloud.now()).ok().flatten());
    let (Some(hash), Some((account, org, writable))) = (hash, access) else {
        let meta = format!(
            "{}/.well-known/oauth-protected-resource/mcp",
            super::oauth::issuer(cloud)
        );
        let mut response = message(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authenticate with OAuth 2.1 or an organization MCP token from Account settings.",
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            format!(r#"Bearer resource_metadata="{meta}""#)
                .parse()
                .unwrap(),
        );
        return response;
    };
    let Ok(bytes) = axum::body::to_bytes(Out::new(req.into_body()), 1 << 20).await else {
        return full(
            StatusCode::PAYLOAD_TOO_LARGE,
            "text/plain",
            "Request too large",
        );
    };
    let Ok(m) = serde_json::from_slice::<Value>(&bytes) else {
        return Json(rpc_error(Value::Null, -32700, "Invalid JSON")).into_response();
    };
    let id = m.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = m["method"].as_str().filter(|_| m["jsonrpc"] == "2.0") else {
        return Json(rpc_error(id, -32600, "Invalid request")).into_response();
    };
    if m.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let p = &m["params"];
    let result = match method {
        "initialize" => {
            let version = VERSIONS
                .iter()
                .find(|v| p["protocolVersion"] == **v)
                .copied()
                .unwrap_or(VERSIONS[0]);
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version, "capabilities":{"tools":{"listChanged":false}},
                    "serverInfo":{"name":"forkbase-saas","version":env!("CARGO_PKG_VERSION")},
                    "instructions":"Call list_projects first. Use the exact project_ref on every project tool. This token covers one organization."
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "resources/list" => rpc_ok(id, json!({"resources":[]})),
        "prompts/list" => rpc_ok(id, json!({"prompts":[]})),
        "tools/list" => rpc_ok(id, json!({"tools":tools(writable)})),
        "tools/call" => {
            let name = p["name"].as_str().unwrap_or_default();
            if !tools(writable).iter().any(|t| t["name"] == name) {
                return Json(rpc_error(id, -32602, "Unknown or unavailable tool")).into_response();
            }
            let scope = Scope {
                hash: &hash,
                account,
                org,
                writable,
            };
            let result = fb_observe::via("mcp", scope.call(cloud, name, &p["arguments"])).await;
            match result {
                Ok(v) => rpc_ok(
                    id,
                    json!({"content":[{"type":"text","text":v.to_string()}],"structuredContent":v,"isError":false}),
                ),
                Err(e) => rpc_ok(
                    id,
                    json!({"content":[{"type":"text","text":e}],"isError":true}),
                ),
            }
        }
        _ => rpc_error(id, -32601, "Unknown method"),
    };
    Json(result).into_response()
}

fn tools(writable: bool) -> Vec<Value> {
    let mut list = vec![
        tool(
            "whoami",
            "Current access",
            "Show the organization and permission of this connection.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "list_projects",
            "List projects",
            "Projects in this organization and their MCP URLs.",
            json!({}),
            &[],
            true,
        ),
    ];
    let mut scoped = project_tools("an organization administrator", Role::Admin, !writable);
    // A metadata-only grant cannot call arbitrary GET routes (some return keys).
    scoped.retain(|t| writable || t["name"] == "describe_schema" || t["name"] == "api_reference");
    for (name, title, desc) in [
        (
            "list_branches",
            "Branches",
            "List development branches and their status.",
        ),
        (
            "list_functions",
            "Functions",
            "List deployed functions without source or environment variables.",
        ),
        (
            "list_jobs",
            "Jobs",
            "List the last 50 jobs without payloads, results or logs.",
        ),
    ] {
        scoped.push(tool(name, title, desc, json!({}), &[], true));
    }
    for mut t in scoped {
        t["inputSchema"]["properties"]["project_ref"] =
            json!({"type":"string","description":"Reference from list_projects"});
        t["inputSchema"]["required"]
            .as_array_mut()
            .unwrap()
            .push(json!("project_ref"));
        list.push(t);
    }
    list
}

struct Scope<'a> {
    hash: &'a str,
    account: i64,
    org: i64,
    writable: bool,
}

impl Scope<'_> {
    fn current(&self, cloud: &Cloud) -> bool {
        cloud
            .store()
            .mcp_access(self.hash, cloud.now())
            .ok()
            .flatten()
            == Some((self.account, self.org, self.writable))
    }

    async fn call(&self, cloud: &Cloud, name: &str, args: &Value) -> Result<Value, String> {
        if !self.current(cloud) {
            return Err("Access expired".into());
        }
        if name == "whoami" {
            return Ok(json!({"organization_id":self.org,"read_only":!self.writable}));
        }
        if name == "list_projects" {
            let projects = cloud
                .store()
                .org_projects(self.account, self.org)
                .map_err(|_| "Could not list projects")?;
            let items: Vec<_> = projects
                .into_iter()
                .map(|p| {
                    json!({
                        "project_ref":p.reference,"name":p.name,"state":p.state.as_str(),
                        "mcp_url":format!("{}/mcp",cloud.config.project_url(&p.reference))
                    })
                })
                .collect();
            return Ok(json!({"projects":items}));
        }
        let reference = args["project_ref"].as_str().ok_or("Missing project_ref")?;
        let permitted = || {
            cloud
                .store()
                .accessible_project(self.account, reference, true)
                .ok()
                .flatten()
                .is_some_and(|p| p.org_id == Some(self.org))
        };
        if !permitted() {
            return Err("Project unavailable".into());
        }
        let Entry::Go(port, _guard) = cloud.enter(reference, true).await else {
            return Err("Project unavailable".into());
        };
        // Waking can take seconds. Check both membership and the token again after the wait.
        if !self.current(cloud) || !permitted() {
            return Err("Access expired".into());
        }
        let result = match cloud.config.runtime {
            RuntimeKind::Native => {
                let app = cloud.app(reference).ok_or("Project unavailable")?;
                project_call(&app, self.writable, name, args).await
            }
            RuntimeKind::Docker => {
                let secret = cloud
                    .get(reference)
                    .ok()
                    .flatten()
                    .and_then(|p| p.hook_secret)
                    .ok_or("Project unavailable")?;
                docker_call(port, &tenant_key(&secret), self.writable, name, args).await
            }
        };
        if !self.current(cloud) || !permitted() {
            return Err("Access expired".into());
        }
        result
    }
}

// This path is on the tenant's loopback-published port only. No browser, API key,
// session or organization credential is forwarded across the container boundary.
pub(super) const TENANT_PATH: &str = "/mcp/saas";
const SIGNATURE: &str = "x-forkbase-signature";

fn sign(key: &str, bytes: &[u8]) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("HMAC key");
    mac.update(bytes);
    util::hex(&mac.finalize().into_bytes())
}

pub(super) fn tenant_key(secret: &str) -> String {
    sign(secret, b"forkbase/tenant-mcp/v1")
}

fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(serde::Deserialize, serde::Serialize)]
struct TenantCall {
    at: u64,
    writable: bool,
    name: String,
    args: Value,
}

async fn docker_call(
    port: u16,
    key: &str,
    writable: bool,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    const UNAVAILABLE: &str = "Tenant MCP unavailable. Check the project image and runtime.";
    let body = serde_json::to_vec(&TenantCall {
        at: timestamp(),
        writable,
        name: name.into(),
        args: args.clone(),
    })
    .map_err(|_| "Invalid tool arguments")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|_| UNAVAILABLE)?;
    let mut response = client
        .post(format!("http://127.0.0.1:{port}{TENANT_PATH}"))
        .header(SIGNATURE, sign(key, &body))
        .body(body)
        .send()
        .await
        .map_err(|_| UNAVAILABLE)?;
    if !response.status().is_success() {
        return Err(UNAVAILABLE.into());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
        if data.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err("Tool output too large".into());
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<Result<Value, String>>(&data).map_err(|_| UNAVAILABLE)?
}

pub(crate) fn tenant_routes(routes: axum::Router, app: &crate::App) -> axum::Router {
    let Ok(key) = std::env::var("FORKBASE_SAAS_MCP_KEY") else {
        return routes;
    };
    if key.len() != 64 {
        return routes;
    }
    routes.merge(
        axum::Router::new()
            .route(TENANT_PATH, axum::routing::post(tenant_call))
            .with_state((app.clone(), key)),
    )
}

async fn tenant_call(
    axum::extract::State((app, key)): axum::extract::State<(crate::App, String)>,
    headers: hyper::HeaderMap,
    body: bytes::Bytes,
) -> axum::response::Response {
    let Some(signature) = headers.get(SIGNATURE) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !util::same(signature.as_bytes(), sign(&key, &body).as_bytes()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(call) = serde_json::from_slice::<TenantCall>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if timestamp().abs_diff(call.at) > 30 {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(
        fb_observe::via(
            "mcp",
            project_call(&app, call.writable, &call.name, &call.args),
        )
        .await,
    )
    .into_response()
}

async fn project_call(
    app: &crate::App,
    writable: bool,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    match name {
        "list_branches" => {
            let branches = app.branches.list().map_err(|_| "Could not list branches")?;
            Ok(
                json!({"enabled":app.branches.enabled(),"branches":fields(branches,&["name","status","created_at"])}),
            )
        }
        "list_functions" => {
            let mut data = app
                .jobs
                .list_functions()
                .await
                .map_err(|_| "Could not list functions")?;
            Ok(
                json!({"functions":fields(rows(&mut data,"functions"),&["name","runtime","version","disabled","last_job_at"])}),
            )
        }
        "list_jobs" => {
            let mut data = app
                .jobs
                .list_jobs(None, None, None, 50)
                .await
                .map_err(|_| "Could not list jobs")?;
            Ok(
                json!({"jobs":fields(rows(&mut data,"jobs"),&["id","function","status","created_at","attempt"]),"counts":data["counts"]}),
            )
        }
        "describe_schema" | "api_reference" | "api_request" | "execute_sql" => {
            if !writable && matches!(name, "api_request" | "execute_sql") {
                return Err("Read only".into());
            }
            let grant = MemberGrant {
                member_id: String::new(),
                cap: Role::Admin,
                read_only: !writable,
            };
            crate::mcp::member_call(app, &grant, name, args)
                .await
                .map_err(|v| v["message"].as_str().unwrap_or("Request failed").to_owned())
        }
        _ => Err("Unknown tool".into()),
    }
}

fn rows(data: &mut Value, key: &str) -> Vec<Value> {
    match data[key].take() {
        Value::Array(v) => v,
        _ => vec![],
    }
}

fn fields(mut items: Vec<Value>, names: &[&str]) -> Vec<Value> {
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            obj.retain(|k, _| names.contains(&k.as_str()));
        }
    }
    items
}
