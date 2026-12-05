//! Single sign-on: a company's identity provider signs its people in, by SAML 2.0 or OpenID Connect.
//!
//! `POST /auth/v1/sso {domain | provider_id, redirect_to?, code_challenge}` (supabase-js `signInWithSSO`) answers
//! `{url}`: the identity provider's sign-in page. It comes back to this server, to
//! `POST /auth/v1/sso/saml/acs` (SAML: a signed `SAMLResponse`) or `GET /auth/v1/sso/oidc/callback` (OIDC: a code,
//! traded for an ID token checked against the issuer's keys), which finds or makes the person and goes on to the
//! app's page with a one-time `?code=`, redeemed with `grant_type=pkce` like every other sign-in.
//!
//! Only sign-ins this server started are taken (the SAML answer must be `InResponseTo` a request it sent, and carry
//! its `RelayState`): an identity provider can't push a sign-in in unasked. An assertion is taken once.
//!
//! Providers are kept by the service role at `/auth/v1/admin/sso/providers` (Supabase's shape), each with the email
//! domains it signs in. An OIDC provider's client secret is sealed with the instance's key.

use crate::error::{Body, Fail, Res};
use crate::keys::{now, s256};
use crate::routes::{allowed_redirect, challenge, event, page, redirect_for, service, with_params};
use crate::saml::{self, IdpMeta, Sp};
use crate::social::{Profile, once_code, person};
use crate::{Auth, PREFIX};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

/// How long a sign-in may take at the identity provider.
const STATE_TTL_S: i64 = 600;
/// The largest metadata document taken.
const MAX_METADATA: usize = 1 << 20;
const MAX_DOMAINS: usize = 100;

pub fn router(auth: Auth) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/sso"), post(start))
        .route(&format!("{PREFIX}/sso/saml/metadata"), get(metadata))
        .route(&format!("{PREFIX}/sso/saml/acs"), post(acs))
        .route(&format!("{PREFIX}/sso/saml/post"), get(post_binding))
        .route(&format!("{PREFIX}/sso/oidc/callback"), get(oidc_callback))
        .route(&format!("{PREFIX}/admin/sso/providers"), get(list).post(create))
        .route(&format!("{PREFIX}/admin/sso/providers/{{id}}"), get(one).put(update).delete(remove))
        .with_state(auth)
}

/// This server as a SAML service provider.
pub(crate) fn sp(auth: &Auth) -> Sp {
    Sp { entity_id: format!("{}/sso/saml/metadata", auth.issuer()), acs: format!("{}/sso/saml/acs", auth.issuer()) }
}

fn oidc_redirect_uri(auth: &Auth) -> String {
    format!("{}/sso/oidc/callback", auth.issuer())
}

/// Whether provider `id` exists and is on (a sign-in it began may still be redeemed).
pub(crate) async fn enabled(auth: &Auth, id: &str) -> Res<bool> {
    let c = auth.db().conn().await?;
    let r = c.query_opt("select disabled from auth.sso_providers where id = $1", &[&id]).await?;
    Ok(r.is_some_and(|r| !r.get::<_, bool>(0)))
}

/// Whether any provider is on.
pub(crate) async fn any(auth: &Auth) -> Res<bool> {
    let c = auth.db().conn().await?;
    let r = c.query_opt("select id from auth.sso_providers where disabled = false limit 1", &[]).await?;
    Ok(r.is_some())
}

/// A UUID (v4), as Supabase names SSO providers and domains.
fn uuid() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

// ---------------------------------------------------------------------------------------------------------------
// Providers as stored

#[derive(Clone)]
struct Provider {
    id: String,
    kind: String,
    resource_id: Option<String>,
    config: Value,
    disabled: bool,
    created: i64,
    updated: i64,
    domains: Vec<(String, String, i64, i64)>,
}

const PROVIDER_COLS: &str = "id, kind, resource_id, config, disabled, created, updated";

fn provider_of(r: &fb_db::tokio_postgres::Row) -> Provider {
    let config: String = r.get(3);
    Provider {
        id: r.get(0),
        kind: r.get(1),
        resource_id: r.get(2),
        config: serde_json::from_str(&config).unwrap_or(Value::Null),
        disabled: r.get(4),
        created: r.get(5),
        updated: r.get(6),
        domains: vec![],
    }
}

async fn with_domains(auth: &Auth, mut ps: Vec<Provider>) -> Res<Vec<Provider>> {
    let c = auth.db().conn().await?;
    for p in &mut ps {
        let rows = c
            .query("select id, domain, created, updated from auth.sso_domains where provider_id = $1 order by domain", &[&p.id])
            .await?;
        p.domains = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3))).collect();
    }
    Ok(ps)
}

async fn provider(auth: &Auth, id: &str) -> Res<Option<Provider>> {
    let c = auth.db().conn().await?;
    let r = c
        .query_opt(&format!("select {PROVIDER_COLS} from auth.sso_providers where id = $1 or resource_id = $1"), &[&id])
        .await?;
    drop(c);
    match r {
        Some(r) => Ok(with_domains(auth, vec![provider_of(&r)]).await?.pop()),
        None => Ok(None),
    }
}

impl Provider {
    /// Supabase's shape (`GET /admin/sso/providers/{id}`); OIDC providers in an `oidc` object beside `saml`.
    fn json(&self) -> Value {
        let c = &self.config;
        let mut v = json!({
            "id": self.id,
            "type": self.kind,
            "resource_id": self.resource_id,
            "disabled": self.disabled,
            "domains": self.domains.iter().map(|(id, d, cr, up)| json!({
                "id": id, "domain": d, "created_at": crate::iso(*cr), "updated_at": crate::iso(*up)
            })).collect::<Vec<_>>(),
            "created_at": crate::iso(self.created),
            "updated_at": crate::iso(self.updated),
        });
        if self.kind == "saml" {
            let mapping = if c["attribute_mapping"].is_object() { c["attribute_mapping"].clone() } else { json!({"keys": {}}) };
            v["saml"] = json!({
                "id": self.id,
                "entity_id": c["entity_id"],
                "metadata_url": c["metadata_url"],
                "metadata_xml": c["metadata_xml"],
                "attribute_mapping": mapping,
                "name_id_format": c["name_id_format"],
                "created_at": crate::iso(self.created),
                "updated_at": crate::iso(self.updated),
            });
        } else {
            v["oidc"] = json!({
                "issuer": c["issuer"],
                "client_id": c["client_id"],
                "scopes": c["scopes"],
                "has_client_secret": c["client_secret"].as_str().is_some_and(|s| !s.is_empty()),
                "email_domain_verified": c["trust_email"].as_bool().unwrap_or(false),
            });
        }
        v
    }

    fn meta(&self) -> Res<IdpMeta> {
        let xml = self.config["metadata_xml"].as_str().unwrap_or("");
        saml::parse_metadata(xml).map_err(|e| Fail::bad(format!("this provider's SAML metadata: {e}")))
    }

    fn owns_domain_of(&self, email: &str) -> bool {
        let d = email.rsplit_once('@').map(|(_, d)| d.to_ascii_lowercase()).unwrap_or_default();
        self.domains.iter().any(|(_, x, _, _)| *x == d)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Signing in

#[derive(Deserialize)]
struct Start {
    domain: Option<String>,
    provider_id: Option<String>,
    redirect_to: Option<String>,
    /// supabase-js sends true: answer `{url}` instead of a redirect.
    skip_http_redirect: Option<bool>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
}

/// `POST /sso`: where to send the browser to sign in with a company's identity provider.
async fn start(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<Start>) -> Res<Response> {
    auth.caller(&h).await?;
    if b.code_challenge_method.as_deref().is_some_and(|m| !m.eq_ignore_ascii_case("s256")) {
        return Err(Fail::bad("code_challenge_method is s256"));
    }
    let app_challenge = challenge(b.code_challenge.as_deref())?;
    let back = redirect_for(&auth, b.redirect_to.as_deref())?
        .ok_or_else(|| Fail::bad("there is no page to come back to: set auth.site_url, or send redirect_to"))?;
    let p = match (b.provider_id.as_deref().map(str::trim), b.domain.as_deref().map(|d| d.trim().to_ascii_lowercase())) {
        (Some(id), _) if !id.is_empty() => provider(&auth, id).await?,
        (_, Some(d)) if !d.is_empty() => {
            let c = auth.db().conn().await?;
            let r = c.query_opt("select provider_id from auth.sso_domains where domain = $1", &[&d]).await?;
            drop(c);
            match r {
                Some(r) => provider(&auth, &r.get::<_, String>(0)).await?,
                None => None,
            }
        }
        _ => return Err(Fail::bad("send domain or provider_id")),
    };
    let p = p.filter(|p| !p.disabled).ok_or_else(|| {
        Fail::new(StatusCode::NOT_FOUND, "sso_provider_not_found", "no single sign-on provider for this domain")
    })?;
    let state = fb_core::token("ss_");
    let verifier = fb_core::token("pk_");
    let nonce = fb_core::token("nc_");
    let request_id = format!("_{}", fb_core::token("rq_"));
    let url = if p.kind == "saml" {
        let m = p.meta()?;
        match &m.sso_redirect {
            Some(dest) => {
                let req = saml::authn_request(&sp(&auth), &request_id, dest, now(), p.config["name_id_format"].as_str());
                saml::redirect_url(dest, &req, &state)
            }
            None => with_params(&format!("{}/sso/saml/post", auth.issuer()), &[("state", state.as_str())]),
        }
    } else {
        let issuer = p.config["issuer"].as_str().unwrap_or("");
        let d = crate::jwt::discover(auth.http(), issuer).await?;
        let mut scope = "openid email profile".to_string();
        for s in p.config["scopes"].as_str().unwrap_or("").split([' ', ',']).filter(|s| !s.is_empty()) {
            if !scope.split(' ').any(|x| x == s) {
                scope = format!("{scope} {s}");
            }
        }
        let ch = s256(&verifier);
        let redirect_uri = oidc_redirect_uri(&auth);
        with_params(
            d["authorization_endpoint"].as_str().unwrap_or(""),
            &[
                ("client_id", p.config["client_id"].as_str().unwrap_or("")),
                ("redirect_uri", redirect_uri.as_str()),
                ("response_type", "code"),
                ("scope", scope.as_str()),
                ("state", state.as_str()),
                ("nonce", nonce.as_str()),
                ("code_challenge", ch.as_str()),
                ("code_challenge_method", "S256"),
            ],
        )
    };
    let c = auth.db().conn().await?;
    c.execute(
        "insert into auth.sso_states (state, provider_id, request_id, redirect_to, app_challenge, verifier, nonce, expires) \
         values ($1, $2, $3, $4, $5, $6, $7, $8)",
        &[&state, &p.id, &request_id, &back, &app_challenge, &verifier, &nonce, &(now() + STATE_TTL_S)],
    )
    .await?;
    if b.skip_http_redirect.unwrap_or(false) {
        Ok(axum::Json(json!({"url": url})).into_response())
    } else {
        Ok(Redirect::to(&url).into_response())
    }
}

#[derive(Deserialize)]
struct StateQuery {
    state: String,
}

/// `GET /sso/saml/post?state=`: for an identity provider that takes requests by HTTP-POST only, a page that posts
/// this sign-in's request to it.
async fn post_binding(State(auth): State<Auth>, Query(q): Query<StateQuery>) -> Response {
    let run = async {
        let c = auth.db().conn().await?;
        let r = c
            .query_opt("select provider_id, request_id from auth.sso_states where state = $1 and expires > $2", &[&q.state, &now()])
            .await?;
        drop(c);
        let Some(r) = r else { return Ok(None) };
        let (pid, rid): (String, String) = (r.get(0), r.get(1));
        let Some(p) = provider(&auth, &pid).await? else { return Ok(None) };
        let m = p.meta()?;
        let dest = m.sso_post.clone().ok_or_else(|| Fail::bad("the provider takes no HTTP-POST requests"))?;
        let req = saml::authn_request(&sp(&auth), &rid, &dest, now(), p.config["name_id_format"].as_str());
        Ok::<_, Fail>(Some(saml::post_page(&dest, &req, &q.state)))
    }
    .await;
    match run {
        Ok(Some(html)) => Html(html).into_response(),
        _ => page("This sign-in has expired", "Go back to the app and start signing in again."),
    }
}

/// A started sign-in, taken (once).
struct Started {
    provider_id: String,
    request_id: String,
    back: String,
    app_challenge: String,
    verifier: String,
    nonce: String,
}

async fn take_state(auth: &Auth, state: &str) -> Res<Option<Started>> {
    let c = auth.db().conn().await?;
    let r = c
        .query_opt(
            "delete from auth.sso_states where state = $1 and expires > $2 \
             returning provider_id, request_id, redirect_to, app_challenge, verifier, nonce",
            &[&state, &now()],
        )
        .await?;
    Ok(r.map(|r| Started {
        provider_id: r.get(0),
        request_id: r.get(1),
        back: r.get(2),
        app_challenge: r.get(3),
        verifier: r.get(4),
        nonce: r.get(5),
    }))
}

/// Goes on to the app's page: with the one-time code, or with the error.
async fn finish(auth: &Auth, st: Started, h: &HeaderMap, got: Res<(Provider, Profile)>) -> Response {
    if allowed_redirect(auth, &st.back).is_err() {
        return page("This sign-in can't finish", "The page it would return to is no longer one this app allows.");
    }
    let fail = |code: &str, why: &str| Redirect::to(&with_params(&st.back, &[("error", code), ("error_description", why)])).into_response();
    let run = async {
        let (p, prof) = got?;
        let user = person(auth, &format!("sso:{}", p.id), "your identity provider", &prof, h).await?;
        // the session's method names the protocol too, for its `amr` (`sso/saml` or `sso/oidc`)
        once_code(auth, &user, &format!("sso/{}:{}", p.kind, p.id), &st.app_challenge).await
    }
    .await;
    match run {
        Ok(code) => Redirect::to(&with_params(&st.back, &[("code", code.as_str()), ("type", "sso")])).into_response(),
        Err(e) => {
            event(auth, "signin_failed", None, None, Some(h), json!({"why": e.message, "method": "sso", "provider": st.provider_id}))
                .await;
            fail(e.code, &e.message)
        }
    }
}

async fn signing_provider(auth: &Auth, st: &Started, kind: &str) -> Res<Provider> {
    let p = provider(auth, &st.provider_id)
        .await?
        .filter(|p| !p.disabled && p.kind == kind)
        .ok_or_else(|| Fail::forbidden("this single sign-on provider was removed or turned off"))?;
    Ok(p)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Posted {
    #[serde(rename = "SAMLResponse")]
    saml_response: Option<String>,
    relay_state: Option<String>,
}

/// `POST /sso/saml/acs`: the identity provider's signed answer.
async fn acs(State(auth): State<Auth>, h: HeaderMap, Form(f): Form<Posted>) -> Response {
    let relay = f.relay_state.as_deref().unwrap_or("").trim();
    if relay.is_empty() {
        return page(
            "Sign in from the app",
            "This app takes single sign-on only when it starts from the app's own sign-in page. Go to the app and sign in there.",
        );
    }
    let st = match take_state(&auth, relay).await {
        Ok(Some(st)) => st,
        _ => return page("This sign-in has expired", "Go back to the app and start signing in again."),
    };
    let got = async {
        let p = signing_provider(&auth, &st, "saml").await?;
        let m = p.meta()?;
        let keys = m.keys();
        let sp = sp(&auth);
        let t = now();
        let a = saml::validate(
            f.saml_response.as_deref().unwrap_or(""),
            &saml::Expect { idp_entity: &m.entity_id, sp: &sp, request_id: &st.request_id, keys: &keys, now: t, legacy_keys: false },
        )
        .map_err(|e| {
            tracing::warn!(provider = %p.id, "SAML answer refused: {e}");
            Fail::new(StatusCode::FORBIDDEN, "saml_assertion_invalid", format!("the identity provider's answer was refused: {e}"))
        })?;
        // taken once: a copy played again finds its id here
        let c = auth.db().conn().await?;
        let r = c
            .execute(
                "insert into auth.saml_assertions (id, provider_id, expires) values ($1, $2, $3)",
                &[&format!("{}:{}", p.id, a.assertion_id), &p.id, &a.until.max(t + saml::SKEW_S)],
            )
            .await;
        drop(c);
        match r {
            Ok(_) => {}
            Err(e) if crate::error::is_unique(&e) => {
                return Err(Fail::new(StatusCode::FORBIDDEN, "saml_assertion_replayed", "this sign-in was used already"));
            }
            Err(e) => return Err(e.into()),
        }
        let mapping = &p.config["attribute_mapping"];
        let email = saml::mapped(&a.attributes, mapping, "email", saml::EMAIL_ATTRS)
            .or_else(|| {
                let email_format = a.name_id_format.as_deref() == Some(saml::EMAIL_FORMAT);
                (email_format || a.name_id.contains('@')).then(|| a.name_id.clone())
            })
            .map(|e| e.trim().to_ascii_lowercase());
        let name = saml::mapped(&a.attributes, mapping, "name", saml::NAME_ATTRS);
        let verified = email.as_deref().is_some_and(|e| p.owns_domain_of(e));
        let prof = Profile { subject: a.name_id.clone(), email, verified, name, avatar: None };
        Ok::<_, Fail>((p, prof))
    }
    .await;
    finish(&auth, st, &h, got).await
}

#[derive(Deserialize)]
struct OidcBack {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// `GET /sso/oidc/callback`: back from an OpenID Connect provider.
async fn oidc_callback(State(auth): State<Auth>, h: HeaderMap, Query(q): Query<OidcBack>) -> Response {
    let st = match take_state(&auth, q.state.as_deref().unwrap_or("")).await {
        Ok(Some(st)) => st,
        _ => return page("This sign-in has expired", "Go back to the app and start signing in again."),
    };
    if q.error.is_some() {
        let got = Err(Fail::new(StatusCode::FORBIDDEN, "access_denied", "the sign-in was cancelled at the identity provider"));
        return finish(&auth, st, &h, got).await;
    }
    let got = async {
        let p = signing_provider(&auth, &st, "oidc").await?;
        let code = q.code.as_deref().filter(|c| !c.is_empty()).ok_or_else(|| Fail::bad("the identity provider sent no code"))?;
        let prof = oidc_profile(&auth, &p, code, &st).await?;
        Ok::<_, Fail>((p, prof))
    }
    .await;
    finish(&auth, st, &h, got).await
}

async fn oidc_profile(auth: &Auth, p: &Provider, code: &str, st: &Started) -> Res<Profile> {
    let c = &p.config;
    let issuer = c["issuer"].as_str().unwrap_or("");
    let client_id = c["client_id"].as_str().unwrap_or("");
    let secret = match c["client_secret"].as_str().filter(|s| !s.is_empty()) {
        Some(sealed) => {
            let raw = auth.sealer().open(sealed).ok_or_else(|| Fail::internal("the provider's client secret can't be opened"))?;
            String::from_utf8(raw).map_err(Fail::internal)?
        }
        None => String::new(),
    };
    let d = crate::jwt::discover(auth.http(), issuer).await?;
    let token_url = d["token_endpoint"].as_str().unwrap_or("");
    let redirect_uri = oidc_redirect_uri(auth);
    let mut form: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri.as_str()),
        ("code_verifier", st.verifier.as_str()),
        ("client_id", client_id),
    ];
    // the issuer's own preference; client_secret_basic is the standard's default
    let methods: Vec<&str> =
        d["token_endpoint_auth_methods_supported"].as_array().map(|a| a.iter().filter_map(|m| m.as_str()).collect()).unwrap_or_default();
    let basic = !secret.is_empty() && (methods.is_empty() || methods.contains(&"client_secret_basic"));
    if !secret.is_empty() && !basic {
        form.push(("client_secret", secret.as_str()));
    }
    let mut req = auth.http().post(token_url).header("accept", "application/json").form(&form);
    if basic {
        req = req.basic_auth(url_encode(client_id), Some(url_encode(&secret)));
    }
    let res = req.send().await.map_err(|_| Fail::upstream("the identity provider didn't answer: try again"))?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let why = v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("");
        tracing::warn!(provider = %p.id, status = status.as_u16(), "OIDC token exchange refused: {why}");
        return Err(Fail::upstream(format!("the identity provider refused the sign-in ({})", status.as_u16())));
    }
    let id_token = v["id_token"].as_str().ok_or_else(|| Fail::upstream("the identity provider sent no ID token"))?;
    let jwks = d["jwks_uri"].as_str().unwrap_or("");
    let claims = crate::jwt::verify(auth.http(), jwks, id_token).await?;
    crate::jwt::check_claims(&claims, Some(issuer), client_id, Some(&st.nonce)).map_err(Fail::unauthorized)?;
    let subject = claims["sub"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| Fail::upstream("the ID token has no subject"))?;
    let email = claims["email"].as_str().map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty());
    let said_verified = match &claims["email_verified"] {
        Value::Bool(b) => *b,
        Value::String(s) => s == "true",
        _ => false,
    };
    // the provider says so, or the address is in a domain this provider was given and told to vouch for
    let verified = said_verified || (c["trust_email"].as_bool().unwrap_or(false) && email.as_deref().is_some_and(|e| p.owns_domain_of(e)));
    let name = claims["name"]
        .as_str()
        .map(String::from)
        .or_else(|| {
            let n = format!("{} {}", claims["given_name"].as_str().unwrap_or(""), claims["family_name"].as_str().unwrap_or(""));
            Some(n.trim().to_string()).filter(|n| !n.is_empty())
        });
    let avatar = claims["picture"].as_str().map(String::from);
    Ok(Profile { subject: subject.to_string(), email, verified, name, avatar })
}

/// RFC 6749 2.3.1: client credentials are form-encoded before HTTP Basic.
fn url_encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[derive(Deserialize)]
struct MetaQuery {
    download: Option<bool>,
}

/// `GET /sso/saml/metadata`: this server's SAML metadata, for the identity provider's set-up.
async fn metadata(State(auth): State<Auth>, Query(q): Query<MetaQuery>) -> Response {
    let xml = saml::sp_metadata(&sp(&auth));
    let mut r = (StatusCode::OK, xml).into_response();
    let hs = r.headers_mut();
    hs.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/xml"));
    hs.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=600"));
    if q.download.unwrap_or(false) {
        hs.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"metadata.xml\""));
    }
    r
}

// ---------------------------------------------------------------------------------------------------------------
// Admin

async fn list(State(auth): State<Auth>, h: HeaderMap) -> Res<axum::Json<Value>> {
    service(&auth, &h).await?;
    let c = auth.db().conn().await?;
    let rows = c.query(&format!("select {PROVIDER_COLS} from auth.sso_providers order by created, id"), &[]).await?;
    drop(c);
    let ps = with_domains(&auth, rows.iter().map(provider_of).collect()).await?;
    Ok(axum::Json(json!({"items": ps.iter().map(Provider::json).collect::<Vec<_>>()})))
}

async fn found(auth: &Auth, id: &str) -> Res<Provider> {
    provider(auth, id).await?.ok_or_else(|| Fail::new(StatusCode::NOT_FOUND, "sso_provider_not_found", "no such SSO provider"))
}

async fn one(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<axum::Json<Value>> {
    service(&auth, &h).await?;
    Ok(axum::Json(found(&auth, &id).await?.json()))
}

#[derive(Deserialize, Default)]
struct ProviderBody {
    #[serde(rename = "type")]
    kind: Option<String>,
    resource_id: Option<String>,
    disabled: Option<bool>,
    domains: Option<Vec<String>>,
    // SAML
    metadata_url: Option<String>,
    metadata_xml: Option<String>,
    attribute_mapping: Option<Value>,
    name_id_format: Option<String>,
    // OIDC
    issuer: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    scopes: Option<String>,
    /// OIDC: addresses in the provider's domains count as verified even when the ID token doesn't say so.
    trust_email: Option<bool>,
}

/// A domain as stored: lower case, a host name with a dot.
fn domain(d: &str) -> Res<String> {
    let d = d.trim().trim_end_matches('.').to_ascii_lowercase();
    let ok = d.len() <= 253
        && d.contains('.')
        && d.split('.').all(|l| {
            !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if ok { Ok(d) } else { Err(Fail::bad(format!("{d:?} is not a domain name"))) }
}

fn http_url(u: &str, what: &str) -> Res<url::Url> {
    let parsed = url::Url::parse(u.trim()).map_err(|_| Fail::bad(format!("{what} is not a URL")))?;
    let loopback = matches!(parsed.host(), Some(url::Host::Domain("localhost")))
        || matches!(parsed.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        || matches!(parsed.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback());
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if loopback => Ok(parsed),
        _ => Err(Fail::bad(format!("{what} must be https"))),
    }
}

async fn fetch_metadata(auth: &Auth, u: &str) -> Res<String> {
    let url = http_url(u, "metadata_url")?;
    let bad = |why: &str| Fail::bad(format!("couldn't read the metadata at metadata_url ({why})"));
    let res = auth.http().get(url).header("accept", "application/xml, text/xml").send().await.map_err(|_| bad("no answer"))?;
    if !res.status().is_success() {
        return Err(bad(&format!("it answered {}", res.status().as_u16())));
    }
    let bytes = res.bytes().await.map_err(|_| bad("the answer broke off"))?;
    if bytes.len() > MAX_METADATA {
        return Err(bad("larger than 1 MB"));
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| bad("not UTF-8"))
}

/// The provider's config from a request body, over `old` (an update).
async fn configure(auth: &Auth, kind: &str, b: &ProviderBody, old: &Value) -> Res<Value> {
    let mut c = if old.is_object() { old.clone() } else { json!({}) };
    if kind == "saml" {
        if b.issuer.is_some() || b.client_id.is_some() || b.client_secret.is_some() {
            return Err(Fail::bad("issuer, client_id and client_secret are for OIDC providers"));
        }
        let xml = match (&b.metadata_xml, &b.metadata_url) {
            (Some(_), Some(_)) => return Err(Fail::bad("send metadata_xml or metadata_url, not both")),
            (Some(x), None) => Some((x.clone(), Value::Null)),
            (None, Some(u)) => Some((fetch_metadata(auth, u).await?, json!(u.trim()))),
            (None, None) if c["metadata_xml"].is_string() => None,
            (None, None) => return Err(Fail::bad("send the identity provider's metadata_xml or metadata_url")),
        };
        if let Some((xml, url)) = xml {
            if xml.len() > MAX_METADATA {
                return Err(Fail::bad("metadata_xml is larger than 1 MB"));
            }
            let m = saml::parse_metadata(&xml).map_err(|e| Fail::bad(format!("metadata: {e}")))?;
            if let Some(old_entity) = c["entity_id"].as_str()
                && old_entity != m.entity_id
            {
                return Err(Fail::bad(format!(
                    "the metadata is for another identity provider ({}, not {old_entity}): add it as a new provider",
                    m.entity_id
                )));
            }
            c["entity_id"] = json!(m.entity_id);
            c["metadata_xml"] = json!(xml);
            c["metadata_url"] = url;
        }
        if let Some(m) = &b.attribute_mapping {
            if !(m.is_object() && (m["keys"].is_object() || m["keys"].is_null())) {
                return Err(Fail::bad("attribute_mapping is {\"keys\": {\"email\": {\"name\": \"...\"}}}"));
            }
            c["attribute_mapping"] = m.clone();
        }
        if let Some(f) = &b.name_id_format {
            let f = f.trim();
            if !f.is_empty() && !saml::NAME_ID_FORMATS.contains(&f) {
                return Err(Fail::bad(format!("name_id_format is one of: {}", saml::NAME_ID_FORMATS.join(", "))));
            }
            c["name_id_format"] = if f.is_empty() { Value::Null } else { json!(f) };
        }
    } else {
        if b.metadata_xml.is_some() || b.metadata_url.is_some() || b.attribute_mapping.is_some() {
            return Err(Fail::bad("metadata and attribute_mapping are for SAML providers"));
        }
        if let Some(i) = &b.issuer {
            let u = http_url(i, "issuer")?;
            let i = u.as_str().trim_end_matches('/').to_string();
            crate::jwt::discover(auth.http(), &i).await.map_err(|e| Fail::bad(format!("issuer: {}", e.message)))?;
            c["issuer"] = json!(i);
        }
        if let Some(id) = &b.client_id {
            c["client_id"] = json!(id.trim());
        }
        if let Some(s) = &b.client_secret {
            c["client_secret"] = if s.is_empty() { Value::Null } else { json!(auth.sealer().seal(s.as_bytes())) };
        }
        if let Some(s) = &b.scopes {
            c["scopes"] = json!(s.trim());
        }
        if let Some(t) = b.trust_email {
            c["trust_email"] = json!(t);
        }
        if !c["issuer"].as_str().is_some_and(|s| !s.is_empty()) || !c["client_id"].as_str().is_some_and(|s| !s.is_empty()) {
            return Err(Fail::bad("an OIDC provider needs issuer and client_id"));
        }
    }
    Ok(c)
}

/// Puts `domains` on provider `id` (replacing its others), refusing one another provider has.
async fn set_domains(auth: &Auth, id: &str, domains: &[String]) -> Res<()> {
    if domains.len() > MAX_DOMAINS {
        return Err(Fail::bad(format!("at most {MAX_DOMAINS} domains")));
    }
    let mut ds: Vec<String> = domains.iter().map(|d| domain(d)).collect::<Res<_>>()?;
    ds.sort();
    ds.dedup();
    let t = now();
    let mut c = auth.db().conn().await?;
    let tx = c.transaction().await?;
    for d in &ds {
        let r = tx.query_opt("select provider_id from auth.sso_domains where domain = $1", &[d]).await?;
        if r.is_some_and(|r| r.get::<_, String>(0) != id) {
            return Err(Fail::conflict(format!("the domain {d} is another SSO provider's")));
        }
    }
    let have = tx.query("select domain from auth.sso_domains where provider_id = $1", &[&id]).await?;
    for r in &have {
        let d: String = r.get(0);
        if !ds.contains(&d) {
            tx.execute("delete from auth.sso_domains where provider_id = $1 and domain = $2", &[&id, &d]).await?;
        }
    }
    for d in &ds {
        if !have.iter().any(|r| r.get::<_, String>(0) == *d) {
            let r = tx
                .execute(
                    "insert into auth.sso_domains (id, domain, provider_id, created, updated) values ($1, $2, $3, $4, $4)",
                    &[&uuid(), d, &id, &t],
                )
                .await;
            match r {
                Ok(_) => {}
                Err(e) if crate::error::is_unique(&e) => {
                    return Err(Fail::conflict(format!("the domain {d} is another SSO provider's")));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

fn resource_id(r: &Option<String>) -> Res<Option<String>> {
    match r.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(r) if r.len() <= 200 && !is_uuid(r) => Ok(Some(r.to_string())),
        Some(_) => Err(Fail::bad("resource_id is up to 200 characters, and not a UUID")),
    }
}

async fn entity_taken(auth: &Auth, config: &Value, except: Option<&str>) -> Res<()> {
    let Some(e) = config["entity_id"].as_str() else { return Ok(()) };
    let c = auth.db().conn().await?;
    let rows = c.query("select id, config from auth.sso_providers where kind = 'saml'", &[]).await?;
    for r in rows {
        let (id, cfg): (String, String) = (r.get(0), r.get(1));
        if Some(id.as_str()) == except {
            continue;
        }
        let v: Value = serde_json::from_str(&cfg).unwrap_or(Value::Null);
        if v["entity_id"].as_str() == Some(e) {
            return Err(Fail::conflict(format!("the identity provider {e} is set up already (provider {id})")));
        }
    }
    Ok(())
}

/// `POST /admin/sso/providers`: a new provider.
async fn create(State(auth): State<Auth>, h: HeaderMap, Body(b): Body<ProviderBody>) -> Res<(StatusCode, axum::Json<Value>)> {
    service(&auth, &h).await?;
    let kind = match b.kind.as_deref() {
        Some("saml") => "saml",
        Some("oidc") => "oidc",
        _ => return Err(Fail::bad("type is saml or oidc")),
    };
    let config = configure(&auth, kind, &b, &Value::Null).await?;
    entity_taken(&auth, &config, None).await?;
    let rid = resource_id(&b.resource_id)?;
    let id = uuid();
    let t = now();
    let c = auth.db().conn().await?;
    let r = c
        .execute(
            "insert into auth.sso_providers (id, kind, resource_id, config, disabled, created, updated) \
             values ($1, $2, $3, $4, $5, $6, $6)",
            &[&id, &kind, &rid, &config.to_string(), &b.disabled.unwrap_or(false), &t],
        )
        .await;
    drop(c);
    match r {
        Ok(_) => {}
        Err(e) if crate::error::is_unique(&e) => return Err(Fail::conflict("another SSO provider has that resource_id")),
        Err(e) => return Err(e.into()),
    }
    if let Err(e) = set_domains(&auth, &id, b.domains.as_deref().unwrap_or(&[])).await {
        // no half-made provider: it goes with its domains
        let c = auth.db().conn().await?;
        c.execute("delete from auth.sso_providers where id = $1", &[&id]).await?;
        return Err(e);
    }
    event(&auth, "sso_provider_added", None, None, Some(&h), json!({"provider": id, "type": kind})).await;
    Ok((StatusCode::CREATED, axum::Json(found(&auth, &id).await?.json())))
}

/// `PUT /admin/sso/providers/{id}`: changes what is sent; `domains` replaces the provider's domains.
async fn update(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>, Body(b): Body<ProviderBody>) -> Res<axum::Json<Value>> {
    service(&auth, &h).await?;
    let p = found(&auth, &id).await?;
    if b.kind.as_deref().is_some_and(|k| k != p.kind) {
        return Err(Fail::bad("a provider's type can't change: add a new provider"));
    }
    let config = configure(&auth, &p.kind, &b, &p.config).await?;
    entity_taken(&auth, &config, Some(&p.id)).await?;
    let rid = if b.resource_id.is_some() { resource_id(&b.resource_id)? } else { p.resource_id.clone() };
    if let Some(ds) = &b.domains {
        set_domains(&auth, &p.id, ds).await?;
    }
    let c = auth.db().conn().await?;
    let r = c
        .execute(
            "update auth.sso_providers set config = $2, resource_id = $3, disabled = $4, updated = $5 where id = $1",
            &[&p.id, &config.to_string(), &rid, &b.disabled.unwrap_or(p.disabled), &now()],
        )
        .await;
    drop(c);
    match r {
        Ok(_) => {}
        Err(e) if crate::error::is_unique(&e) => return Err(Fail::conflict("another SSO provider has that resource_id")),
        Err(e) => return Err(e.into()),
    }
    event(&auth, "sso_provider_changed", None, None, Some(&h), json!({"provider": p.id})).await;
    Ok(axum::Json(found(&auth, &p.id).await?.json()))
}

/// `DELETE /admin/sso/providers/{id}`: the provider goes, with its domains and sign-ins under way; its people stay
/// (they sign in another way, or with a provider added again for their domain).
async fn remove(State(auth): State<Auth>, h: HeaderMap, Path(id): Path<String>) -> Res<axum::Json<Value>> {
    service(&auth, &h).await?;
    let p = found(&auth, &id).await?;
    let mut c = auth.db().conn().await?;
    let tx = c.transaction().await?;
    tx.execute("delete from auth.sso_domains where provider_id = $1", &[&p.id]).await?;
    tx.execute("delete from auth.sso_states where provider_id = $1", &[&p.id]).await?;
    tx.execute("delete from auth.sso_providers where id = $1", &[&p.id]).await?;
    tx.commit().await?;
    event(&auth, "sso_provider_removed", None, None, Some(&h), json!({"provider": p.id})).await;
    Ok(axum::Json(p.json()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids() {
        for _ in 0..20 {
            let u = uuid();
            assert!(is_uuid(&u), "{u}");
            assert_eq!(&u[14..15], "4");
            assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
        }
        assert!(!is_uuid("not-a-uuid"));
    }

    #[test]
    fn domains() {
        assert_eq!(domain(" Example.COM. ").unwrap(), "example.com");
        assert!(domain("localhost").is_err());
        assert!(domain("a..b").is_err());
        assert!(domain("-a.com").is_err());
        assert!(domain("a b.com").is_err());
    }

    #[test]
    fn urls() {
        assert!(http_url("https://idp.example.com/metadata", "x").is_ok());
        assert!(http_url("http://127.0.0.1:9000/m", "x").is_ok());
        assert!(http_url("http://localhost/m", "x").is_ok());
        assert!(http_url("http://idp.example.com/m", "x").is_err());
        assert!(http_url("file:///etc/passwd", "x").is_err());
    }

    #[test]
    fn resource_ids() {
        assert_eq!(resource_id(&Some(" acme ".into())).unwrap().as_deref(), Some("acme"));
        assert_eq!(resource_id(&None).unwrap(), None);
        assert!(resource_id(&Some(uuid())).is_err());
    }
}
