//! OAuth 2.1 for SaaS organization MCP (`/mcp`).
//! Implements RFC 9728 (Protected Resource Metadata), RFC 8414 (Authorization Server Metadata),
//! RFC 7591 (Dynamic Client Registration), OAuth 2.1 Authorization Code + PKCE S256,
//! refresh token rotation, and RFC 7009 revocation.

use super::{
    router::{Out, full},
    service::Cloud,
    store::OAuthClient,
    util,
};
use base64::Engine;
use hyper::{Method, Request, Response, StatusCode, body::Incoming, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn issuer(cloud: &Cloud) -> String {
    cloud.config.console_url.trim_end_matches('/').to_owned()
}

fn json_res(status: StatusCode, value: Value) -> Response<Out> {
    let mut r = full(status, "application/json; charset=utf-8", value.to_string());
    r.headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    r.headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    r.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        "GET, POST, OPTIONS".parse().unwrap(),
    );
    r.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        "Authorization, Content-Type".parse().unwrap(),
    );
    r
}

fn oauth_err(status: StatusCode, error: &str, desc: &str) -> Response<Out> {
    json_res(status, json!({ "error": error, "error_description": desc }))
}

fn cors_preflight() -> Response<Out> {
    let mut r = full(StatusCode::NO_CONTENT, "text/plain", "");
    r.headers_mut()
        .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    r.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        "GET, POST, OPTIONS".parse().unwrap(),
    );
    r.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        "Authorization, Content-Type".parse().unwrap(),
    );
    r
}

/// Public OAuth discovery, registration, token exchange, and revocation endpoints.
/// (`/oauth/authorize` is handled by `console.rs` because it requires browser session auth.)
pub(super) async fn handle_public(cloud: &Cloud, req: Request<Incoming>) -> Option<Response<Out>> {
    let path = req.uri().path();
    let method = req.method().clone();
    match path {
        "/.well-known/oauth-protected-resource" | "/.well-known/oauth-protected-resource/mcp" => {
            if method == Method::OPTIONS {
                return Some(cors_preflight());
            }
            if method != Method::GET {
                return Some(oauth_err(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Use GET."));
            }
            let base = issuer(cloud);
            Some(json_res(
                StatusCode::OK,
                json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                    "scopes_supported": ["mcp:read", "mcp:admin", "offline_access"],
                    "bearer_methods_supported": ["header"]
                }),
            ))
        }
        "/.well-known/oauth-authorization-server" => {
            if method == Method::OPTIONS {
                return Some(cors_preflight());
            }
            if method != Method::GET {
                return Some(oauth_err(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Use GET."));
            }
            let base = issuer(cloud);
            Some(json_res(
                StatusCode::OK,
                json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/oauth/authorize"),
                    "token_endpoint": format!("{base}/oauth/token"),
                    "registration_endpoint": format!("{base}/oauth/register"),
                    "revocation_endpoint": format!("{base}/oauth/revoke"),
                    "response_types_supported": ["code"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "code_challenge_methods_supported": ["S256"],
                    "token_endpoint_auth_methods_supported": ["none"],
                    "scopes_supported": ["mcp:read", "mcp:admin", "offline_access"]
                }),
            ))
        }
        "/oauth/register" => {
            if method == Method::OPTIONS {
                return Some(cors_preflight());
            }
            if method != Method::POST {
                return Some(oauth_err(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Use POST."));
            }
            Some(register(cloud, req).await)
        }
        "/oauth/token" => {
            if method == Method::OPTIONS {
                return Some(cors_preflight());
            }
            if method != Method::POST {
                return Some(oauth_err(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Use POST."));
            }
            Some(token(cloud, req).await)
        }
        "/oauth/revoke" => {
            if method == Method::OPTIONS {
                return Some(cors_preflight());
            }
            if method != Method::POST {
                return Some(oauth_err(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Use POST."));
            }
            Some(revoke(cloud, req).await)
        }
        _ => None,
    }
}

pub fn valid_redirect_uri(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    if u.fragment().is_some() {
        return false;
    }
    match u.scheme() {
        "https" => u.host_str().is_some(),
        "http" => matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        s if s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            && !matches!(s, "javascript" | "data" | "vbscript" | "file" | "blob") =>
        {
            true
        }
        _ => false,
    }
}

/// RFC 8252 §7.3: loopback redirect URIs match regardless of ephemeral port.
pub fn same_redirect(registered: &str, given: &str) -> bool {
    if registered == given {
        return true;
    }
    let (Ok(mut a), Ok(mut b)) = (url::Url::parse(registered), url::Url::parse(given)) else {
        return false;
    };
    if a.scheme() == "http"
        && b.scheme() == "http"
        && matches!(a.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && a.host_str() == b.host_str()
    {
        let _ = a.set_port(None);
        let _ = b.set_port(None);
        return a == b;
    }
    false
}

pub fn client_allows_redirect(client: &OAuthClient, redirect_uri: &str) -> bool {
    client.redirect_uris.iter().any(|r| same_redirect(r, redirect_uri))
}

async fn register(cloud: &Cloud, req: Request<Incoming>) -> Response<Out> {
    let Ok(bytes) = axum::body::to_bytes(Out::new(req.into_body()), 64 * 1024).await else {
        return oauth_err(StatusCode::PAYLOAD_TOO_LARGE, "invalid_client_metadata", "Request too large.");
    };
    let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_client_metadata", "Invalid JSON.");
    };
    if let Some(m) = body["token_endpoint_auth_method"].as_str()
        && m != "none"
    {
        return oauth_err(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "token_endpoint_auth_method must be 'none' (public PKCE client).",
        );
    }
    let Some(arr) = body["redirect_uris"].as_array() else {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "redirect_uris is required.");
    };
    let uris: Vec<String> = arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    if uris.is_empty() || uris.len() > 16 || !uris.iter().all(|u| valid_redirect_uri(u)) {
        return oauth_err(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "Every redirect_uri must be https, loopback http, or an app scheme without fragments.",
        );
    }
    let raw_name = body["client_name"].as_str().unwrap_or("MCP client").trim();
    let name: String = raw_name.chars().filter(|c| !c.is_control()).take(64).collect();
    let name = if name.is_empty() { "MCP client".to_owned() } else { name };
    let Ok(client) = cloud.store().register_oauth_client(&name, &uris, cloud.now()) else {
        return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Could not register client.");
    };
    json_res(
        StatusCode::CREATED,
        json!({
            "client_id": client.client_id,
            "client_name": client.client_name,
            "redirect_uris": client.redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none"
        }),
    )
}

fn parse_params(content_type: &str, bytes: &[u8]) -> std::collections::HashMap<String, String> {
    if content_type.contains("application/json")
        && let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(bytes)
    {
        return map
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_owned())))
            .collect();
    }
    util::form(&String::from_utf8_lossy(bytes))
}

fn verify_pkce_s256(verifier: &str, challenge: &str) -> bool {
    if verifier.len() < 43 || verifier.len() > 128 {
        return false;
    }
    let digest = Sha256::digest(verifier.as_bytes());
    let computed = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    util::same(computed.as_bytes(), challenge.as_bytes())
}

async fn token(cloud: &Cloud, req: Request<Incoming>) -> Response<Out> {
    let ct = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let Ok(bytes) = axum::body::to_bytes(Out::new(req.into_body()), 64 * 1024).await else {
        return oauth_err(StatusCode::PAYLOAD_TOO_LARGE, "invalid_request", "Request too large.");
    };
    let params = parse_params(&ct, &bytes);
    let get = |k: &str| params.get(k).map(String::as_str).unwrap_or("");
    match get("grant_type") {
        "authorization_code" => {
            let code = get("code");
            let client_id = get("client_id");
            let redirect_uri = get("redirect_uri");
            let verifier = get("code_verifier");
            if code.is_empty() || client_id.is_empty() || redirect_uri.is_empty() || verifier.is_empty() {
                return oauth_err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code, client_id, redirect_uri, and code_verifier are required.",
                );
            }
            let Ok(Some(saved)) = cloud.store().take_oauth_code(&util::sha256_hex(code), cloud.now()) else {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "Authorization code is invalid or expired.");
            };
            if saved.client_id != client_id || saved.redirect_uri != redirect_uri {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "Client or redirect_uri mismatch.");
            }
            if !verify_pkce_s256(verifier, &saved.code_challenge) {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed.");
            }
            let client_name = cloud
                .store()
                .oauth_client(&saved.client_id)
                .ok()
                .flatten()
                .map(|c| c.client_name)
                .unwrap_or_else(|| "MCP client".to_owned());
            let offline = saved.scope.split_whitespace().any(|s| s == "offline_access");
            let Ok(Some((access, refresh))) = cloud.store().issue_oauth_tokens(
                &saved.client_id,
                &client_name,
                saved.account,
                saved.org,
                saved.writable,
                &saved.scope,
                offline,
                cloud.now(),
            ) else {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "Organization access is no longer valid.");
            };
            let mut body = json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": 3600,
                "scope": saved.scope
            });
            if let Some(rt) = refresh {
                body["refresh_token"] = Value::String(rt);
            }
            json_res(StatusCode::OK, body)
        }
        "refresh_token" => {
            let rt = get("refresh_token");
            let client_id = get("client_id");
            if rt.is_empty() || client_id.is_empty() {
                return oauth_err(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token and client_id are required.",
                );
            }
            let Ok(Some((access, refresh, scope))) =
                cloud
                    .store()
                    .rotate_oauth_refresh(&util::sha256_hex(rt), client_id, cloud.now())
            else {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "Refresh token is invalid or expired.");
            };
            json_res(
                StatusCode::OK,
                json!({
                    "access_token": access,
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "refresh_token": refresh,
                    "scope": scope
                }),
            )
        }
        _ => oauth_err(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "Use authorization_code or refresh_token.",
        ),
    }
}

async fn revoke(cloud: &Cloud, req: Request<Incoming>) -> Response<Out> {
    let ct = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if let Ok(bytes) = axum::body::to_bytes(Out::new(req.into_body()), 16 * 1024).await {
        let params = parse_params(&ct, &bytes);
        if let Some(tok) = params.get("token").filter(|s| !s.is_empty()) {
            let _ = cloud.store().revoke_oauth_token_hash(&util::sha256_hex(tok));
        }
    }
    json_res(StatusCode::OK, json!({}))
}

/// Appends query params to a redirect URI cleanly.
pub fn redirect_with_params(base: &str, params: &[(&str, &str)]) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    let qs: Vec<String> = params
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("{}={}", util::encode(k), util::encode(v)))
        .collect();
    if qs.is_empty() {
        base.to_owned()
    } else {
        format!("{base}{sep}{}", qs.join("&"))
    }
}
