//! Single sign-on, phone sign-in and the data-driven social providers, end to end in both database modes, against
//! stand-ins served here: a SAML identity provider (assertions signed with a test RSA key), an OpenID Connect
//! provider (ES256 ID tokens), Twilio's Messages API, GitLab, and Apple (a client secret made from a `.p8` key).

use crate::common::*;
use axum::extract::{Form, Path as UrlPath, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64, URL_SAFE_NO_PAD as B64U};
use fb_core::DbMode;
use reqwest::Method as M;
use reqwest::header::LOCATION;
use ring::rand::SystemRandom;
use ring::signature::{self, EcdsaKeyPair, KeyPair, RsaKeyPair};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

const SITE: &str = "http://app.test:3000";
const IDP_KEY: &str = include_str!("fixtures/sso_idp_key.pem");
const IDP_CERT: &str = include_str!("fixtures/sso_idp_cert.pem");
const PROTOCOL: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const ASSERTION: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const DSIG: &str = "http://www.w3.org/2000/09/xmldsig#";
const EXC: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const TEST_PHONE: &str = "15550009999";

struct T {
    base: String,
    http: reqwest::Client,
    anon: String,
    service: String,
}

impl T {
    fn url(&self, p: &str) -> String {
        format!("{}/auth/v1{p}", self.base)
    }

    async fn call(&self, method: M, p: &str, key: &str, bearer: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(method, self.url(p)).header("apikey", key);
        if let Some(b) = bearer {
            r = r.bearer_auth(b);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let res = r.send().await.unwrap();
        let s = res.status().as_u16();
        let t = res.text().await.unwrap();
        (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
    }

    async fn post(&self, p: &str, body: Value) -> (u16, Value) {
        self.call(M::POST, p, &self.anon, None, Some(body)).await
    }

    async fn admin(&self, method: M, p: &str, body: Option<Value>) -> (u16, Value) {
        self.call(method, p, &self.service, None, body).await
    }

    /// Trades a one-time code for a session.
    async fn redeem(&self, code: &str, verifier: &str) -> Value {
        let (s, v) = self.post("/token?grant_type=pkce", json!({"auth_code": code, "code_verifier": verifier})).await;
        assert_eq!(s, 200, "{v}");
        v
    }
}

fn param(u: &str, k: &str) -> Option<String> {
    url::Url::parse(u).ok()?.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.to_string())
}

fn pkce() -> (String, String) {
    let verifier = fb_core::token("v");
    let challenge = fb_auth::keys::s256(&verifier);
    (verifier, challenge)
}

fn location(r: &reqwest::Response) -> String {
    r.headers().get(LOCATION).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default()
}

async fn serve(app: Router) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn pem_der(pem: &str) -> Vec<u8> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    B64.decode(body.trim()).unwrap()
}

fn cert_b64() -> String {
    B64.encode(pem_der(IDP_CERT))
}

fn jwt_es256(key: &EcdsaKeyPair, kid: &str, claims: &Value) -> String {
    let head = B64U.encode(json!({"alg": "ES256", "typ": "JWT", "kid": kid}).to_string());
    let body = B64U.encode(claims.to_string());
    let msg = format!("{head}.{body}");
    let sig = key.sign(&SystemRandom::new(), msg.as_bytes()).unwrap();
    format!("{msg}.{}", B64U.encode(sig.as_ref()))
}

fn ec_key() -> (EcdsaKeyPair, Vec<u8>) {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let k = EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    (k, pkcs8.as_ref().to_vec())
}

fn jwk(key: &EcdsaKeyPair, kid: &str) -> Value {
    let p = key.public_key().as_ref();
    json!({"kty": "EC", "crv": "P-256", "kid": kid, "use": "sig", "alg": "ES256", "x": B64U.encode(&p[1..33]), "y": B64U.encode(&p[33..65])})
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

// ---------------------------------------------------------------------------------------------------------------
// A SAML identity provider

/// Raw DEFLATE in stored blocks (what the server sends) back to bytes.
fn inflate_stored(mut d: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    loop {
        let last = d[0] & 1 == 1;
        assert_eq!(d[0] & 6, 0, "stored blocks");
        let n = u16::from_le_bytes([d[1], d[2]]) as usize;
        out.extend_from_slice(&d[5..5 + n]);
        d = &d[5 + n..];
        if last {
            return out;
        }
    }
}

fn idp_metadata(addr: SocketAddr) -> String {
    format!(
        "<?xml version=\"1.0\"?>\n<md:EntityDescriptor xmlns:md=\"urn:oasis:names:tc:SAML:2.0:metadata\" \
         xmlns:ds=\"{DSIG}\" entityID=\"http://{addr}/idp\">\n  <md:IDPSSODescriptor \
         protocolSupportEnumeration=\"{PROTOCOL}\">\n    <md:KeyDescriptor use=\"signing\"><ds:KeyInfo><ds:X509Data>\
         <ds:X509Certificate>\n{}\n</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>\n    \
         <md:SingleSignOnService Binding=\"urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect\" \
         Location=\"http://{addr}/sso\"/>\n  </md:IDPSSODescriptor>\n</md:EntityDescriptor>\n",
        cert_b64()
    )
}

async fn fake_idp() -> SocketAddr {
    let meta: Arc<Mutex<String>> = Arc::default();
    let m = meta.clone();
    let addr = serve(Router::new().route("/metadata", get(move || async move { m.lock().unwrap().clone() }))).await;
    *meta.lock().unwrap() = idp_metadata(addr);
    addr
}

struct Saml<'a> {
    idp: &'a str,
    sp: &'a str,
    acs: &'a str,
    request_id: &'a str,
    assertion_id: &'a str,
    email: &'a str,
    name: &'a str,
}

impl Saml<'_> {
    /// The assertion, written in its canonical form (so the text signed is the text sent), with `sig` after the
    /// issuer.
    fn assertion(&self, sig: &str) -> String {
        let t = now();
        let (at, until) = (fb_auth::iso(t - 5), fb_auth::iso(t + 300));
        format!(
            "<saml:Assertion xmlns:saml=\"{ASSERTION}\" ID=\"{id}\" IssueInstant=\"{at}\" Version=\"2.0\">\
             <saml:Issuer>{idp}</saml:Issuer>{sig}<saml:Subject><saml:NameID \
             Format=\"urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress\">{email}</saml:NameID>\
             <saml:SubjectConfirmation Method=\"urn:oasis:names:tc:SAML:2.0:cm:bearer\"><saml:SubjectConfirmationData \
             InResponseTo=\"{rq}\" NotOnOrAfter=\"{until}\" Recipient=\"{acs}\"></saml:SubjectConfirmationData>\
             </saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore=\"{at}\" NotOnOrAfter=\"{until}\">\
             <saml:AudienceRestriction><saml:Audience>{sp}</saml:Audience></saml:AudienceRestriction></saml:Conditions>\
             <saml:AuthnStatement AuthnInstant=\"{at}\" SessionIndex=\"s1\"><saml:AuthnContext><saml:AuthnContextClassRef>\
             urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef>\
             </saml:AuthnContext></saml:AuthnStatement><saml:AttributeStatement><saml:Attribute Name=\"mail\">\
             <saml:AttributeValue>{email}</saml:AttributeValue></saml:Attribute><saml:Attribute Name=\"displayName\">\
             <saml:AttributeValue>{name}</saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion>",
            id = self.assertion_id,
            idp = self.idp,
            email = self.email,
            rq = self.request_id,
            acs = self.acs,
            sp = self.sp,
            name = self.name,
        )
    }

    /// The signed `SAMLResponse` (base64); `tamper` changes the name after signing.
    fn response(&self, tamper: bool) -> String {
        let digest = B64.encode(ring::digest::digest(&ring::digest::SHA256, self.assertion("").as_bytes()));
        let inner = format!(
            "<ds:CanonicalizationMethod Algorithm=\"{EXC}\"></ds:CanonicalizationMethod><ds:SignatureMethod \
             Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"></ds:SignatureMethod><ds:Reference \
             URI=\"#{id}\"><ds:Transforms><ds:Transform Algorithm=\"{DSIG}enveloped-signature\"></ds:Transform>\
             <ds:Transform Algorithm=\"{EXC}\"></ds:Transform></ds:Transforms><ds:DigestMethod \
             Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"></ds:DigestMethod><ds:DigestValue>{digest}\
             </ds:DigestValue></ds:Reference>",
            id = self.assertion_id
        );
        let signed_info = format!("<ds:SignedInfo xmlns:ds=\"{DSIG}\">{inner}</ds:SignedInfo>");
        let key = RsaKeyPair::from_pkcs8(&pem_der(IDP_KEY)).unwrap();
        let mut sig = vec![0u8; key.public().modulus_len()];
        key.sign(&signature::RSA_PKCS1_SHA256, &SystemRandom::new(), signed_info.as_bytes(), &mut sig).unwrap();
        let sig_xml = format!(
            "<ds:Signature xmlns:ds=\"{DSIG}\"><ds:SignedInfo>{inner}</ds:SignedInfo><ds:SignatureValue>{}\
             </ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data>\
             </ds:KeyInfo></ds:Signature>",
            B64.encode(&sig),
            cert_b64()
        );
        let mut a = self.assertion(&sig_xml);
        if tamper {
            a = a.replace(self.name, "Mallory");
        }
        let xml = format!(
            "<samlp:Response xmlns:samlp=\"{PROTOCOL}\" xmlns:saml=\"{ASSERTION}\" Destination=\"{acs}\" ID=\"_r{n}\" \
             InResponseTo=\"{rq}\" IssueInstant=\"{at}\" Version=\"2.0\"><saml:Issuer>{idp}</saml:Issuer><samlp:Status>\
             <samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/></samlp:Status>{a}</samlp:Response>",
            acs = self.acs,
            n = fb_core::token(""),
            rq = self.request_id,
            at = fb_auth::iso(now()),
            idp = self.idp,
        );
        B64.encode(xml)
    }
}

/// Starts an SSO sign-in for `domain`: the RelayState, the request's id, and the app's PKCE verifier.
async fn saml_start(t: &T, domain: &str) -> (String, String, String) {
    let (verifier, ch) = pkce();
    let (s, v) = t.post("/sso", json!({"domain": domain, "redirect_to": SITE, "code_challenge": ch, "skip_http_redirect": true})).await;
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap();
    let relay = param(url, "RelayState").expect(url);
    let req = String::from_utf8(inflate_stored(&B64.decode(param(url, "SAMLRequest").unwrap()).unwrap())).unwrap();
    assert!(req.contains("<samlp:AuthnRequest"), "{req}");
    let id = req.split("ID=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    (relay, id, verifier)
}

async fn acs(t: &T, response: &str, relay: Option<&str>) -> reqwest::Response {
    let mut form = vec![("SAMLResponse", response)];
    if let Some(r) = relay {
        form.push(("RelayState", r));
    }
    t.http.post(t.url("/sso/saml/acs")).form(&form).send().await.unwrap()
}

async fn saml_flow(t: &T) {
    let idp = fake_idp().await;
    let (s, set) = t.admin(M::GET, "/admin/settings", None).await;
    assert_eq!(s, 200, "{set}");
    let sp = set["saml"]["entity_id"].as_str().unwrap().to_string();
    let acs_url = set["saml"]["acs_url"].as_str().unwrap().to_string();
    assert!(sp.ends_with("/auth/v1/sso/saml/metadata") && acs_url.ends_with("/auth/v1/sso/saml/acs"));

    // this server's metadata, for the identity provider
    let res = t.http.get(t.url("/sso/saml/metadata?download=true")).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert!(res.headers()["content-disposition"].to_str().unwrap().contains("attachment"));
    let xml = res.text().await.unwrap();
    assert!(xml.contains(&format!("entityID=\"{sp}\"")) && xml.contains(&acs_url), "{xml}");

    // ---- admin ----
    let (s, _) = t.post("/sso", json!({"domain": "acme.test"})).await;
    assert_eq!(s, 400, "a PKCE challenge is required");
    let (s, b) = t.call(M::GET, "/admin/sso/providers", &t.anon, None, None).await;
    assert_eq!(s, 403, "the service role only: {b}");
    let (s, b) = t.admin(M::POST, "/admin/sso/providers", Some(json!({"type": "saml", "metadata_xml": "<nope/>"}))).await;
    assert_eq!(s, 400, "{b}");
    let (s, b) = t
        .admin(M::POST, "/admin/sso/providers", Some(json!({"type": "saml", "metadata_url": "http://idp.example.com/metadata"})))
        .await;
    assert_eq!(s, 400, "plain http only to this machine: {b}");
    let (s, p) = t
        .admin(
            M::POST,
            "/admin/sso/providers",
            Some(json!({
                "type": "saml",
                "metadata_url": format!("http://{idp}/metadata"),
                "domains": ["Acme.test", "acme.example"],
                "attribute_mapping": {"keys": {"name": {"name": "displayName"}}},
                "resource_id": "acme",
            })),
        )
        .await;
    assert_eq!(s, 201, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    assert_eq!(pid.len(), 36, "a UUID: {pid}");
    assert_eq!(p["type"], "saml");
    assert_eq!(p["saml"]["entity_id"], format!("http://{idp}/idp"));
    assert_eq!(p["saml"]["metadata_url"], format!("http://{idp}/metadata"));
    let mut ds: Vec<&str> = p["domains"].as_array().unwrap().iter().map(|d| d["domain"].as_str().unwrap()).collect();
    ds.sort();
    assert_eq!(ds, ["acme.example", "acme.test"]);
    let (s, b) = t
        .admin(M::POST, "/admin/sso/providers", Some(json!({"type": "saml", "metadata_xml": idp_metadata(idp)})))
        .await;
    assert_eq!(s, 409, "one provider per identity provider: {b}");
    let (s, list) = t.admin(M::GET, "/admin/sso/providers", None).await;
    assert_eq!(s, 200);
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (s, one) = t.admin(M::GET, "/admin/sso/providers/acme", None).await;
    assert_eq!((s, one["id"].as_str()), (200, Some(pid.as_str())), "found by resource_id too");
    let (s, up) = t.admin(M::PUT, &format!("/admin/sso/providers/{pid}"), Some(json!({"domains": ["acme.test"]}))).await;
    assert_eq!(s, 200, "{up}");
    assert_eq!(up["domains"].as_array().unwrap().len(), 1);
    let (_, set) = t.call(M::GET, "/settings", &t.anon, None, None).await;
    assert_eq!(set["external"]["saml"], true, "{set}");

    // ---- signing in ----
    let (s, b) = t.post("/sso", json!({"domain": "nobody.test", "code_challenge": pkce().1, "skip_http_redirect": true})).await;
    assert_eq!(s, 404, "{b}");
    let (relay, rq, verifier) = saml_start(t, "acme.test").await;
    let saml = Saml {
        idp: &format!("http://{idp}/idp"),
        sp: &sp,
        acs: &acs_url,
        request_id: &rq,
        assertion_id: "_a-first",
        email: "ada@acme.test",
        name: "Ada Lovelace",
    };
    let signed = saml.response(false);
    let res = acs(t, &signed, Some(&relay)).await;
    assert_eq!(res.status().as_u16(), 303);
    let to = location(&res);
    assert!(to.starts_with(SITE), "{to}");
    let code = param(&to, "code").unwrap_or_else(|| panic!("{to}"));
    let session = t.redeem(&code, &verifier).await;
    assert_eq!(session["user"]["email"], "ada@acme.test");
    assert_eq!(session["user"]["email_verified"], true, "the address is in the provider's domain");
    assert_eq!(session["user"]["user_metadata"]["full_name"], "Ada Lovelace", "by the attribute mapping");
    assert_eq!(session["user"]["app_metadata"]["provider"], format!("sso:{pid}"));
    let ada = session["user"]["id"].as_str().unwrap().to_string();

    // the same answer again: its sign-in is spent
    let res = acs(t, &signed, Some(&relay)).await;
    assert_eq!(res.status().as_u16(), 200, "a page, nothing signed in");
    // the same assertion, re-signed for a new sign-in: taken once only
    let (relay2, rq2, _) = saml_start(t, "acme.test").await;
    let again = Saml { request_id: &rq2, ..saml };
    let res = acs(t, &again.response(false), Some(&relay2)).await;
    assert_eq!(param(&location(&res), "error").as_deref(), Some("saml_assertion_replayed"), "{}", location(&res));
    // a changed assertion fails its signature
    let (relay3, rq3, _) = saml_start(t, "acme.test").await;
    let forged = Saml { request_id: &rq3, assertion_id: "_a-forged", ..saml };
    let res = acs(t, &forged.response(true), Some(&relay3)).await;
    assert_eq!(param(&location(&res), "error").as_deref(), Some("saml_assertion_invalid"), "{}", location(&res));
    // an answer to another sign-in
    let (relay4, _, _) = saml_start(t, "acme.test").await;
    let other = Saml { assertion_id: "_a-other", ..saml };
    let res = acs(t, &other.response(false), Some(&relay4)).await;
    assert_eq!(param(&location(&res), "error").as_deref(), Some("saml_assertion_invalid"));
    // sign-ins started at the identity provider are refused
    let res = acs(t, &signed, None).await;
    assert_eq!(res.status().as_u16(), 200);
    assert!(res.text().await.unwrap().contains("Sign in from the app"));

    // a second sign-in finds the same person
    let (relay5, rq5, verifier5) = saml_start(t, "acme.test").await;
    let next = Saml { request_id: &rq5, assertion_id: "_a-second", ..saml };
    let res = acs(t, &next.response(false), Some(&relay5)).await;
    let s2 = t.redeem(&param(&location(&res), "code").unwrap(), &verifier5).await;
    assert_eq!(s2["user"]["id"], ada.as_str());

    // turned off: no new sign-ins, and a code it handed out is not redeemed
    let (relay6, rq6, verifier6) = saml_start(t, "acme.test").await;
    let last = Saml { request_id: &rq6, assertion_id: "_a-third", ..saml };
    let res = acs(t, &last.response(false), Some(&relay6)).await;
    let pending = param(&location(&res), "code").unwrap();
    let (s, _) = t.admin(M::PUT, &format!("/admin/sso/providers/{pid}"), Some(json!({"disabled": true}))).await;
    assert_eq!(s, 200);
    let (s, _) = t.post("/sso", json!({"provider_id": pid, "code_challenge": pkce().1, "skip_http_redirect": true})).await;
    assert_eq!(s, 404);
    let (s, b) = t.post("/token?grant_type=pkce", json!({"auth_code": pending, "code_verifier": verifier6})).await;
    assert_ne!(s, 200, "{b}");
    let (s, gone) = t.admin(M::DELETE, &format!("/admin/sso/providers/{pid}"), None).await;
    assert_eq!((s, gone["id"].as_str()), (200, Some(pid.as_str())));
    let (s, _) = t.admin(M::GET, &format!("/admin/sso/providers/{pid}"), None).await;
    assert_eq!(s, 404);
}

// ---------------------------------------------------------------------------------------------------------------
// An OpenID Connect provider

#[derive(Default)]
struct Oidc {
    issuer: String,
    nonce: String,
    challenge: String,
}

async fn fake_oidc() -> (SocketAddr, Arc<Mutex<Oidc>>) {
    let state: Arc<Mutex<Oidc>> = Arc::default();
    let (key, _) = ec_key();
    let key = Arc::new(key);
    let jwks = json!({"keys": [jwk(&key, "k1")]});
    let st = state.clone();
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|State(s): State<Arc<Mutex<Oidc>>>| async move {
                let i = s.lock().unwrap().issuer.clone();
                Json(json!({
                    "issuer": i,
                    "authorization_endpoint": format!("{i}/authorize"),
                    "token_endpoint": format!("{i}/token"),
                    "jwks_uri": format!("{i}/jwks"),
                    "token_endpoint_auth_methods_supported": ["client_secret_basic"],
                }))
            }),
        )
        .route(
            "/jwks",
            get(move || {
                let j = jwks.clone();
                async move { Json(j) }
            }),
        )
        .route(
            "/token",
            post(move |State(s): State<Arc<Mutex<Oidc>>>, h: HeaderMap, Form(f): Form<HashMap<String, String>>| {
                let key = key.clone();
                async move {
                    let s = s.lock().unwrap();
                    let basic = format!("Basic {}", B64.encode("fb-client:oidc-secret"));
                    let ok = h.get("authorization").and_then(|v| v.to_str().ok()) == Some(basic.as_str())
                        && f.get("code").map(String::as_str) == Some("oidc-code")
                        && f.get("code_verifier").map(|v| fb_auth::keys::s256(v)) == Some(s.challenge.clone());
                    if !ok {
                        return (axum::http::StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"})));
                    }
                    let t = now();
                    let claims = json!({
                        "iss": s.issuer, "aud": "fb-client", "sub": "oidc-77", "email": "Olga@Oidc.test",
                        "email_verified": true, "name": "Olga", "nonce": s.nonce, "iat": t, "exp": t + 300,
                    });
                    (axum::http::StatusCode::OK, Json(json!({"access_token": "at", "id_token": jwt_es256(&key, "k1", &claims)})))
                }
            }),
        )
        .with_state(st);
    let addr = serve(app).await;
    state.lock().unwrap().issuer = format!("http://{addr}");
    (addr, state)
}

async fn oidc_flow(t: &T) {
    let (addr, st) = fake_oidc().await;
    let (s, b) = t
        .admin(M::POST, "/admin/sso/providers", Some(json!({"type": "oidc", "issuer": "http://127.0.0.1:1/", "client_id": "x"})))
        .await;
    assert_eq!(s, 400, "the issuer's discovery is checked: {b}");
    let (s, p) = t
        .admin(
            M::POST,
            "/admin/sso/providers",
            Some(json!({
                "type": "oidc",
                "issuer": format!("http://{addr}"),
                "client_id": "fb-client",
                "client_secret": "oidc-secret",
                "domains": ["oidc.test"],
            })),
        )
        .await;
    assert_eq!(s, 201, "{p}");
    assert_eq!(p["oidc"]["has_client_secret"], true);
    assert!(!p.to_string().contains("oidc-secret"), "the secret is never sent back");
    let pid = p["id"].as_str().unwrap().to_string();

    let (verifier, ch) = pkce();
    let (s, v) = t.post("/sso", json!({"provider_id": pid, "redirect_to": SITE, "code_challenge": ch, "skip_http_redirect": true})).await;
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("http://{addr}/authorize?")), "{url}");
    assert_eq!(param(url, "code_challenge_method").as_deref(), Some("S256"));
    let state = param(url, "state").unwrap();
    {
        let mut s = st.lock().unwrap();
        s.nonce = param(url, "nonce").unwrap();
        s.challenge = param(url, "code_challenge").unwrap();
    }
    let res = t.http.get(t.url(&format!("/sso/oidc/callback?code=oidc-code&state={state}"))).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 303);
    let to = location(&res);
    let code = param(&to, "code").unwrap_or_else(|| panic!("{to}"));
    let session = t.redeem(&code, &verifier).await;
    assert_eq!(session["user"]["email"], "olga@oidc.test");
    assert_eq!(session["user"]["email_verified"], true);

    // a wrong nonce (another sign-in's token) is refused
    let (_, ch2) = pkce();
    let (_, v) = t.post("/sso", json!({"domain": "oidc.test", "redirect_to": SITE, "code_challenge": ch2, "skip_http_redirect": true})).await;
    let url = v["url"].as_str().unwrap();
    st.lock().unwrap().challenge = param(url, "code_challenge").unwrap();
    st.lock().unwrap().nonce = "stale".into();
    let res = t.http.get(t.url(&format!("/sso/oidc/callback?code=oidc-code&state={}", param(url, "state").unwrap()))).send().await.unwrap();
    assert!(param(&location(&res), "error").is_some(), "{}", location(&res));
    let (s, _) = t.admin(M::DELETE, &format!("/admin/sso/providers/{pid}"), None).await;
    assert_eq!(s, 200);
}

// ---------------------------------------------------------------------------------------------------------------
// Phone sign-in, through a stand-in for Twilio

type Texts = Arc<Mutex<Vec<(String, String)>>>;

async fn fake_twilio() -> (SocketAddr, Texts) {
    let texts: Texts = Arc::default();
    let app = Router::new()
        .route(
            "/2010-04-01/Accounts/{sid}/Messages.json",
            post(|State(t): State<Texts>, UrlPath(sid): UrlPath<String>, h: HeaderMap, Form(f): Form<HashMap<String, String>>| async move {
                let basic = format!("Basic {}", B64.encode("AC123:twilio-token"));
                if sid != "AC123" || h.get("authorization").and_then(|v| v.to_str().ok()) != Some(basic.as_str()) {
                    return (axum::http::StatusCode::UNAUTHORIZED, Json(json!({"message": "Authenticate"})));
                }
                assert_eq!(f.get("MessagingServiceSid").map(String::as_str), Some("MG123"));
                t.lock().unwrap().push((f["To"].clone(), f["Body"].clone()));
                (axum::http::StatusCode::CREATED, Json(json!({"sid": "SM1"})))
            }),
        )
        .with_state(texts.clone());
    (serve(app).await, texts)
}

fn last_code(texts: &Texts, to: &str) -> String {
    let t = texts.lock().unwrap();
    let body = &t.iter().rev().find(|(n, _)| n == to).unwrap_or_else(|| panic!("no text to {to}")).1;
    body.chars().filter(char::is_ascii_digit).collect()
}

async fn phone_flow(t: &T, texts: &Texts) {
    let (_, set) = t.call(M::GET, "/settings", &t.anon, None, None).await;
    assert_eq!(set["external"]["phone"], true);

    // a code by text, then a session
    let (s, b) = t.post("/otp", json!({"phone": "+1 (555) 010-0001"})).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["message_id"], "SM1");
    let code = last_code(texts, "+15550100001");
    assert_eq!(code.len(), 6);
    let (s, b) = t.post("/otp", json!({"phone": "+15550100001"})).await;
    assert_eq!(s, 429, "one code a minute: {b}");
    let (s, _) = t.post("/verify", json!({"type": "sms", "phone": "+15550100001", "token": "000000"})).await;
    assert_eq!(s, 403);
    let (s, v) = t.post("/verify", json!({"type": "sms", "phone": "+15550100001", "token": code})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["user"]["phone"], "15550100001");
    assert!(v["user"]["phone_confirmed_at"].is_string(), "{v}");
    let (s, _) = t.post("/verify", json!({"type": "sms", "phone": "+15550100001", "token": code})).await;
    assert_eq!(s, 403, "a code is used once");
    let access = v["access_token"].as_str().unwrap().to_string();

    // a test number: a fixed code, nothing texted
    let before = texts.lock().unwrap().len();
    let (s, _) = t.post("/otp", json!({"phone": format!("+{TEST_PHONE}")})).await;
    assert_eq!(s, 200);
    assert_eq!(texts.lock().unwrap().len(), before);
    let (s, v) = t.post("/verify", json!({"type": "sms", "phone": TEST_PHONE, "token": "123456"})).await;
    assert_eq!(s, 200, "{v}");

    // create_user false: an unknown number gets nothing
    let (s, _) = t.post("/otp", json!({"phone": "+15550100009", "create_user": false})).await;
    assert_eq!(s, 422);

    // phone and password
    let (s, up) = t.post("/signup", json!({"phone": "+15550100002", "password": "phone pass 1"})).await;
    assert_eq!(s, 200, "{up}");
    let code = last_code(texts, "+15550100002");
    let (s, v) = t.post("/verify", json!({"type": "sms", "phone": "+15550100002", "token": code})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = t.post("/token?grant_type=password", json!({"phone": "+15550100002", "password": "phone pass 1"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["user"]["phone"], "15550100002");
    let (s, _) = t.post("/token?grant_type=password", json!({"phone": "+15550100002", "password": "wrong pass 1"})).await;
    assert_eq!(s, 400);
    let (s, _) = t.post("/signup", json!({"phone": "+15550100002", "password": "phone pass 1"})).await;
    assert_eq!(s, 422, "the number has an account");

    // a new number for the first account
    let (s, u) = t.call(M::PUT, "/user", &t.anon, Some(&access), Some(json!({"phone": "+15550100003"}))).await;
    assert_eq!(s, 200, "{u}");
    assert_eq!(u["new_phone"], "15550100003");
    assert_eq!(u["phone"], "15550100001", "unchanged until the code comes back");
    let (s, b) = t.post("/resend", json!({"type": "phone_change", "phone": "+15550100003"})).await;
    assert_eq!(s, 429, "a minute between codes: {b}");
    let code = last_code(texts, "+15550100003");
    let (s, v) = t.post("/verify", json!({"type": "phone_change", "phone": "+15550100003", "token": code})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["user"]["phone"], "15550100003");
    let (s, v) = t.call(M::GET, "/user", &t.anon, Some(v["access_token"].as_str().unwrap()), None).await;
    assert_eq!((s, v["phone"].as_str()), (200, Some("15550100003")));

    // the admin sees and finds them by number
    let (s, l) = t.admin(M::GET, "/admin/users?q=15550100003", None).await;
    assert_eq!(s, 200, "{l}");
    assert!(l.to_string().contains("15550100003"), "{l}");
}

// ---------------------------------------------------------------------------------------------------------------
// Social providers made from data: GitLab, and Apple with a key in place of a secret

async fn fake_gitlab() -> SocketAddr {
    serve(
        Router::new()
            .route(
                "/oauth/token",
                post(|Form(f): Form<HashMap<String, String>>| async move {
                    assert_eq!(f.get("client_secret").map(String::as_str), Some("gl-secret"));
                    assert!(f.contains_key("code_verifier"), "GitLab takes PKCE");
                    Json(json!({"access_token": "gl-token", "token_type": "bearer"}))
                }),
            )
            .route(
                "/api/v4/user",
                get(|| async {
                    Json(json!({"id": 4242, "email": "gwen@gitlab.test", "confirmed_at": "2024-01-01T00:00:00Z", "name": "Gwen", "avatar_url": "https://gitlab.test/a.png"}))
                }),
            ),
    )
    .await
}

async fn fake_apple(p8_public: Value) -> SocketAddr {
    let (key, _) = ec_key();
    let key = Arc::new(key);
    let jwks = json!({"keys": [jwk(&key, "apple-k")]});
    serve(
        Router::new()
            .route(
                "/keys",
                get(move || {
                    let j = jwks.clone();
                    async move { Json(j) }
                }),
            )
            .route(
                "/token",
                post(move |Form(f): Form<HashMap<String, String>>| {
                    let key = key.clone();
                    let p8_public = p8_public.clone();
                    async move {
                        // the client secret: a JWT the app's .p8 key signed
                        let secret = f.get("client_secret").cloned().unwrap_or_default();
                        let parts: Vec<&str> = secret.split('.').collect();
                        assert_eq!(parts.len(), 3, "a JWT");
                        let head: Value = serde_json::from_slice(&B64U.decode(parts[0]).unwrap()).unwrap();
                        let claims: Value = serde_json::from_slice(&B64U.decode(parts[1]).unwrap()).unwrap();
                        assert_eq!((head["alg"].as_str(), head["kid"].as_str()), (Some("ES256"), Some("KEY123")));
                        assert_eq!((claims["iss"].as_str(), claims["sub"].as_str()), (Some("TEAM123"), Some("com.example.app")));
                        let pk = signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, {
                            let mut p = vec![4u8];
                            p.extend(B64U.decode(p8_public["x"].as_str().unwrap()).unwrap());
                            p.extend(B64U.decode(p8_public["y"].as_str().unwrap()).unwrap());
                            p
                        });
                        pk.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &B64U.decode(parts[2]).unwrap()).expect("signed with the .p8 key");
                        let t = now();
                        let idt = jwt_es256(&key, "apple-k", &json!({
                            "iss": "https://appleid.apple.com", "aud": "com.example.app", "sub": "apple-001",
                            "email": "ana@privaterelay.test", "email_verified": "true", "iat": t, "exp": t + 300,
                        }));
                        Json(json!({"access_token": "ap", "id_token": idt}))
                    }
                }),
            ),
    )
    .await
}

async fn social_flow(t: &T) {
    let (_, set) = t.call(M::GET, "/settings", &t.anon, None, None).await;
    let ps: Vec<&str> = set["providers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(ps.contains(&"gitlab") && ps.contains(&"apple") && !ps.contains(&"discord"), "{set}");
    assert_eq!(set["external"]["gitlab"], true);
    assert_eq!(set["external"]["discord"], false);

    // GitLab
    let (verifier, ch) = pkce();
    let res = t.http.get(t.url(&format!("/authorize?provider=gitlab&code_challenge={ch}"))).send().await.unwrap();
    assert_eq!(res.status().as_u16(), 303);
    let to = location(&res);
    assert!(to.contains("/oauth/authorize?") && to.contains("client_id=gl-id") && to.contains("scope=read_user"), "{to}");
    let state = param(&to, "state").unwrap();
    let back = t.http.get(t.url(&format!("/callback/gitlab?state={state}&code=c"))).send().await.unwrap();
    let to = location(&back);
    let s = t.redeem(&param(&to, "code").unwrap_or_else(|| panic!("{to}")), &verifier).await;
    assert_eq!(s["user"]["email"], "gwen@gitlab.test");
    assert_eq!(s["user"]["email_verified"], true, "confirmed_at");
    assert_eq!(s["user"]["user_metadata"]["avatar_url"], "https://gitlab.test/a.png");

    // Apple: a form post back, the name only in the first answer's `user`
    let (verifier, ch) = pkce();
    let res = t.http.get(t.url(&format!("/authorize?provider=apple&code_challenge={ch}"))).send().await.unwrap();
    let to = location(&res);
    assert_eq!(param(&to, "response_mode").as_deref(), Some("form_post"), "{to}");
    let state = param(&to, "state").unwrap();
    let back = t
        .http
        .post(t.url("/callback/apple"))
        .form(&[("state", state.as_str()), ("code", "ac"), ("user", r#"{"name":{"firstName":"Ana","lastName":"Lima"}}"#)])
        .send()
        .await
        .unwrap();
    let to = location(&back);
    let s = t.redeem(&param(&to, "code").unwrap_or_else(|| panic!("{to}")), &verifier).await;
    assert_eq!(s["user"]["email"], "ana@privaterelay.test");
    assert_eq!(s["user"]["user_metadata"]["full_name"], "Ana Lima");

    // the dashboard's settings: a provider set up from there, its secret never sent back
    let (s, v) = t.admin(M::PATCH, "/admin/settings", Some(json!({"discord.client_id": "dc", "discord.client_secret": "dc-secret"}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["settings"]["discord.client_secret"]["has"], true);
    assert!(!v.to_string().contains("dc-secret"));
    assert_eq!(v["providers_on"]["discord"], true);
    let (s, _) = t.admin(M::PATCH, "/admin/settings", Some(json!({"apple.private_key": "not a key"}))).await;
    assert_eq!(s, 400);
    let (s, _) = t.admin(M::PATCH, "/admin/settings", Some(json!({"discord.client_id": null, "discord.client_secret": null}))).await;
    assert_eq!(s, 200);
}

// ---------------------------------------------------------------------------------------------------------------

async fn start(mode: DbMode, url: Option<String>, data: &Path) -> (forkbase::Running, T, Texts) {
    let (twilio, texts) = fake_twilio().await;
    let gitlab = fake_gitlab().await;
    let (p8, p8_der) = ec_key();
    let apple = fake_apple(jwk(&p8, "KEY123")).await;
    let pem = format!("-----BEGIN PRIVATE KEY-----\\n{}\\n-----END PRIVATE KEY-----", B64.encode(&p8_der));
    let toml = format!(
        "[auth]\nsite_url = \"{SITE}\"\n\n\
         [auth.phone]\nenabled = true\nprovider = \"twilio\"\ntwilio_account_sid = \"AC123\"\n\
         twilio_auth_token = \"twilio-token\"\ntwilio_message_service_sid = \"MG123\"\napi_url = \"http://{twilio}\"\n\
         test_otp = \"{TEST_PHONE}=123456\"\n\n\
         [auth.gitlab]\nclient_id = \"gl-id\"\nclient_secret = \"gl-secret\"\nurl = \"http://{gitlab}\"\n\n\
         [auth.apple]\nclient_id = \"com.example.app\"\nteam_id = \"TEAM123\"\nkey_id = \"KEY123\"\n\
         private_key = \"{pem}\"\nauth_url = \"http://{apple}/auth\"\ntoken_url = \"http://{apple}/token\"\n\
         jwks_url = \"http://{apple}/keys\"\n"
    );
    let cfg = config_with(mode, data.to_path_buf(), url, Some(&toml), &[]);
    let r = forkbase::start(cfg).await.expect("started");
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let t = T { base: format!("http://{}", r.addr), http, anon: r.keys.anon.clone(), service: r.keys.service_role.clone() };
    (r, t, texts)
}

async fn all(t: &T, texts: &Texts) {
    saml_flow(t).await;
    oidc_flow(t).await;
    phone_flow(t, texts).await;
    social_flow(t).await;
}

#[tokio::test]
async fn auth_sso_on_postgres() {
    let Some(pg) = PgDb::make().await else { return };
    let data = temp_dir("auth-sso-pg");
    let (r, t, texts) = start(DbMode::Postgres, Some(pg.url.clone()), &data).await;
    all(&t, &texts).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}

#[tokio::test]
async fn auth_sso_on_chronos() {
    if !engine_here() {
        return;
    }
    let data = temp_dir("auth-sso-chronos");
    let (r, t, texts) = start(DbMode::Chronos, None, &data).await;
    all(&t, &texts).await;
    r.stop().await;
    let _ = std::fs::remove_dir_all(data);
}
