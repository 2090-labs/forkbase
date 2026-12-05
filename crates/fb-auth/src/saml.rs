//! SAML 2.0 for single sign-on, as a service provider: the identity provider's metadata, the `AuthnRequest` sent to
//! it (HTTP-Redirect or HTTP-POST binding), this server's own metadata, and the check of the `Response` it posts back
//! to the assertion consumer service.
//!
//! An answer is accepted only when it is signed (the response, the assertion, or both) with the provider's
//! certificate, comes from the provider's entity id, answers the request this server sent (`InResponseTo`), is meant
//! for this server (audience, recipient, destination) and is within its time limits. Encrypted assertions are not
//! read: turn assertion encryption off at the identity provider.

use crate::xmldsig::{self, Doc, Key};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use std::collections::BTreeMap;

pub const PROTOCOL: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
pub const ASSERTION: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
pub const METADATA: &str = "urn:oasis:names:tc:SAML:2.0:metadata";
const REDIRECT: &str = "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect";
const POST: &str = "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST";
const SUCCESS: &str = "urn:oasis:names:tc:SAML:2.0:status:Success";
const BEARER: &str = "urn:oasis:names:tc:SAML:2.0:cm:bearer";
pub const EMAIL_FORMAT: &str = "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress";
pub const NAME_ID_FORMATS: &[&str] = &[
    "urn:oasis:names:tc:SAML:1.1:nameid-format:unspecified",
    EMAIL_FORMAT,
    "urn:oasis:names:tc:SAML:2.0:nameid-format:persistent",
    "urn:oasis:names:tc:SAML:2.0:nameid-format:transient",
];
/// Clocks may differ by this much, in seconds.
pub const SKEW_S: i64 = 120;

/// What this server needs from an identity provider's metadata.
#[derive(Debug, Clone)]
pub struct IdpMeta {
    pub entity_id: String,
    pub sso_redirect: Option<String>,
    pub sso_post: Option<String>,
    /// Signing certificates (base64 DER).
    pub certs: Vec<String>,
}

impl IdpMeta {
    pub fn keys(&self) -> Vec<Key> {
        self.certs.iter().filter_map(|c| xmldsig::cert_key_b64(c).ok()).collect()
    }
}

/// Reads an identity provider's metadata (`EntityDescriptor`, alone or as the one entity in `EntitiesDescriptor`).
pub fn parse_metadata(xml: &str) -> Result<IdpMeta, String> {
    let doc = Doc::parse(xml.trim_start_matches('\u{feff}'))?;
    let ed = if doc.is(doc.root, METADATA, "EntityDescriptor") {
        doc.root
    } else if doc.is(doc.root, METADATA, "EntitiesDescriptor") {
        let all = doc.all(doc.root, METADATA, "EntityDescriptor");
        match all.as_slice() {
            [one] => *one,
            _ => return Err("the metadata describes more than one entity: give the identity provider's own".into()),
        }
    } else {
        return Err("this is not SAML metadata (no EntityDescriptor)".into());
    };
    let entity_id = doc.attr(ed, "entityID").map(str::trim).filter(|s| !s.is_empty()).ok_or("the metadata has no entityID")?;
    let idp = doc.child(ed, METADATA, "IDPSSODescriptor").ok_or("the metadata has no IDPSSODescriptor: is it an identity provider's?")?;
    let mut m = IdpMeta { entity_id: entity_id.to_string(), sso_redirect: None, sso_post: None, certs: vec![] };
    for s in doc.all(idp, METADATA, "SingleSignOnService") {
        let loc = doc.attr(s, "Location").map(|l| l.trim().to_string());
        match doc.attr(s, "Binding") {
            Some(REDIRECT) if m.sso_redirect.is_none() => m.sso_redirect = loc,
            Some(POST) if m.sso_post.is_none() => m.sso_post = loc,
            _ => {}
        }
    }
    for kd in doc.all(idp, METADATA, "KeyDescriptor") {
        if !matches!(doc.attr(kd, "use"), None | Some("signing")) {
            continue;
        }
        let Some(ki) = doc.child(kd, xmldsig::DSIG, "KeyInfo") else { continue };
        for xd in doc.all(ki, xmldsig::DSIG, "X509Data") {
            for c in doc.all(xd, xmldsig::DSIG, "X509Certificate") {
                let text: String = doc.text_of(c).chars().filter(|c| !c.is_whitespace()).collect();
                xmldsig::cert_key_b64(&text).map_err(|e| format!("a signing certificate in the metadata: {e}"))?;
                if !m.certs.contains(&text) {
                    m.certs.push(text);
                }
            }
        }
    }
    if m.sso_redirect.is_none() && m.sso_post.is_none() {
        return Err("the metadata has no SingleSignOnService with the HTTP-Redirect or HTTP-POST binding".into());
    }
    for u in m.sso_redirect.iter().chain(m.sso_post.iter()) {
        if !(u.starts_with("https://") || u.starts_with("http://")) {
            return Err(format!("the sign-in address {u} is not an http(s) URL"));
        }
    }
    if m.certs.is_empty() {
        return Err("the metadata has no signing certificate".into());
    }
    Ok(m)
}

/// This server as a service provider.
#[derive(Debug, Clone)]
pub struct Sp {
    pub entity_id: String,
    pub acs: String,
}

fn esc(s: &str) -> String {
    crate::routes::esc(s)
}

/// This server's metadata, for the identity provider.
pub fn sp_metadata(sp: &Sp) -> String {
    let formats: String = NAME_ID_FORMATS.iter().map(|f| format!("<md:NameIDFormat>{f}</md:NameIDFormat>")).collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<md:EntityDescriptor xmlns:md=\"{METADATA}\" entityID=\"{e}\">\
         <md:SPSSODescriptor AuthnRequestsSigned=\"false\" WantAssertionsSigned=\"true\" \
         protocolSupportEnumeration=\"{PROTOCOL}\">{formats}\
         <md:AssertionConsumerService Binding=\"{POST}\" Location=\"{a}\" index=\"0\" isDefault=\"true\"/>\
         </md:SPSSODescriptor></md:EntityDescriptor>\n",
        e = esc(&sp.entity_id),
        a = esc(&sp.acs)
    )
}

/// The `AuthnRequest` for the provider's sign-in address `dest`.
pub fn authn_request(sp: &Sp, id: &str, dest: &str, at: i64, name_id_format: Option<&str>) -> String {
    let format = name_id_format.unwrap_or(NAME_ID_FORMATS[0]);
    format!(
        "<samlp:AuthnRequest xmlns:samlp=\"{PROTOCOL}\" xmlns:saml=\"{ASSERTION}\" ID=\"{id}\" Version=\"2.0\" \
         IssueInstant=\"{t}\" Destination=\"{d}\" AssertionConsumerServiceURL=\"{a}\" ProtocolBinding=\"{POST}\">\
         <saml:Issuer>{e}</saml:Issuer><samlp:NameIDPolicy Format=\"{f}\" AllowCreate=\"true\"/></samlp:AuthnRequest>",
        id = esc(id),
        t = crate::iso(at),
        d = esc(dest),
        a = esc(&sp.acs),
        e = esc(&sp.entity_id),
        f = esc(format)
    )
}

/// Raw DEFLATE (RFC 1951) in stored blocks: every inflater reads it, and an `AuthnRequest` is small.
fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 5 * (data.len() / 65_535 + 1));
    let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(65_535).collect() };
    let last = chunks.len() - 1;
    for (i, c) in chunks.into_iter().enumerate() {
        out.push(if i == last { 1 } else { 0 });
        let n = c.len() as u16;
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(!n).to_le_bytes());
        out.extend_from_slice(c);
    }
    out
}

/// Where the browser goes with the HTTP-Redirect binding.
pub fn redirect_url(dest: &str, request: &str, relay: &str) -> String {
    let b = B64.encode(deflate_stored(request.as_bytes()));
    crate::routes::with_params(dest, &[("SAMLRequest", &b), ("RelayState", relay)])
}

/// A page that posts the request to the provider (the HTTP-POST binding).
pub fn post_page(dest: &str, request: &str, relay: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>Signing in</title><body onload=\"document.forms[0].submit()\">\
         <form method=post action=\"{d}\"><input type=hidden name=SAMLRequest value=\"{r}\">\
         <input type=hidden name=RelayState value=\"{s}\"><noscript><button type=submit>Continue</button></noscript>\
         </form></body>",
        d = esc(dest),
        r = esc(&B64.encode(request.as_bytes())),
        s = esc(relay)
    )
}

/// `xs:dateTime` (`2026-12-05T10:00:00Z`, with fractions or an offset) as Unix seconds.
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, dd): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&dd) {
        return None;
    }
    let (clock, offset) = if let Some(c) = rest.strip_suffix('Z') {
        (c, 0)
    } else if let Some(i) = rest.rfind(['+', '-']) {
        let (c, o) = rest.split_at(i);
        let sign = if o.starts_with('-') { -1 } else { 1 };
        let (oh, om) = o[1..].split_once(':')?;
        (c, sign * (oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60))
    } else {
        (rest, 0)
    };
    let clock = clock.split('.').next()?;
    let mut c = clock.split(':');
    let (h, mi, se): (i64, i64, i64) = (c.next()?.parse().ok()?, c.next()?.parse().ok()?, c.next()?.parse().ok()?);
    if c.next().is_some() || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + dd - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + se - offset)
}

/// What a checked answer says about the person.
#[derive(Debug, Clone)]
pub struct Asserted {
    pub assertion_id: String,
    pub name_id: String,
    pub name_id_format: Option<String>,
    pub attributes: BTreeMap<String, Vec<String>>,
    /// Until when the assertion could be played again (kept that long to refuse it).
    pub until: i64,
}

/// What an answer must be.
pub struct Expect<'a> {
    pub idp_entity: &'a str,
    pub sp: &'a Sp,
    /// The `AuthnRequest` this answers.
    pub request_id: &'a str,
    pub keys: &'a [Key],
    pub now: i64,
    /// RSA keys under 2048 bits pass (old test material only).
    pub legacy_keys: bool,
}

/// Checks a posted `SAMLResponse` (base64) and reads it.
pub fn validate(response_b64: &str, ex: &Expect) -> Result<Asserted, String> {
    let raw = xmldsig::b64(response_b64).ok_or("SAMLResponse is not base64")?;
    let text = String::from_utf8(raw).map_err(|_| "the SAML response is not UTF-8")?;
    let doc = Doc::parse(&text)?;
    read(&doc, ex)
}

fn time_attr(doc: &Doc, i: usize, name: &str) -> Result<Option<i64>, String> {
    match doc.attr(i, name) {
        None => Ok(None),
        Some(t) => parse_time(t).map(Some).ok_or_else(|| format!("{name} {t:?} is not a time")),
    }
}

pub fn read(doc: &Doc, ex: &Expect) -> Result<Asserted, String> {
    let r = doc.root;
    if !doc.is(r, PROTOCOL, "Response") {
        return Err("this is not a SAML Response".into());
    }
    if doc.attr(r, "Version") != Some("2.0") {
        return Err("the response is not SAML 2.0".into());
    }
    if !doc.ids_unique() {
        return Err("the response repeats an ID".into());
    }
    let status = doc
        .child(r, PROTOCOL, "Status")
        .and_then(|s| doc.child(s, PROTOCOL, "StatusCode"))
        .and_then(|c| doc.attr(c, "Value"))
        .ok_or("the response has no status")?;
    if status != SUCCESS {
        let msg = doc
            .child(r, PROTOCOL, "Status")
            .and_then(|s| doc.child(s, PROTOCOL, "StatusMessage"))
            .map(|m| doc.text_of(m))
            .unwrap_or_default();
        let code = status.rsplit(':').next().unwrap_or(status);
        return Err(format!("the identity provider said {code}{}", if msg.trim().is_empty() { String::new() } else { format!(": {}", msg.trim()) }));
    }
    if let Some(d) = doc.attr(r, "Destination")
        && d != ex.sp.acs
    {
        return Err("the response is for another address (Destination)".into());
    }
    if let Some(irt) = doc.attr(r, "InResponseTo")
        && irt != ex.request_id
    {
        return Err("the response answers another sign-in (InResponseTo)".into());
    }
    if !doc.all(r, ASSERTION, "EncryptedAssertion").is_empty() {
        return Err("the assertion is encrypted: turn off assertion encryption at the identity provider".into());
    }
    let assertions = doc.all(r, ASSERTION, "Assertion");
    let [a] = assertions.as_slice() else {
        return Err("the response must hold exactly one assertion".into());
    };
    let a = *a;
    // signed: the whole response, or the assertion (or both); any signature present must check out
    let mut signed = false;
    if let Some(s) = doc.child(r, xmldsig::DSIG, "Signature") {
        let el = xmldsig::verify(doc, s, ex.keys, ex.legacy_keys).map_err(|e| format!("the response's signature: {e}"))?;
        if el != r {
            return Err("the response's signature signs something else".into());
        }
        signed = true;
    }
    if let Some(s) = doc.child(a, xmldsig::DSIG, "Signature") {
        let el = xmldsig::verify(doc, s, ex.keys, ex.legacy_keys).map_err(|e| format!("the assertion's signature: {e}"))?;
        if el != a {
            return Err("the assertion's signature signs something else".into());
        }
        signed = true;
    }
    if !signed {
        return Err("neither the response nor the assertion is signed: have the identity provider sign them".into());
    }
    let issuer = doc.child(a, ASSERTION, "Issuer").map(|i| doc.text_of(i)).unwrap_or_default();
    if issuer.trim() != ex.idp_entity {
        return Err(format!("the assertion comes from {:?}, not this provider's entity id", issuer.trim()));
    }
    if let Some(ri) = doc.child(r, ASSERTION, "Issuer").map(|i| doc.text_of(i))
        && ri.trim() != ex.idp_entity
    {
        return Err("the response comes from another identity provider".into());
    }
    let assertion_id = doc.attr(a, "ID").ok_or("the assertion has no ID")?.to_string();
    let now = ex.now;
    let mut until = now + 600;

    // the subject, and a bearer confirmation meant for this server and this sign-in
    let subject = doc.child(a, ASSERTION, "Subject").ok_or("the assertion has no Subject")?;
    if doc.child(subject, ASSERTION, "EncryptedID").is_some() {
        return Err("the NameID is encrypted: turn off NameID encryption at the identity provider".into());
    }
    let nid = doc.child(subject, ASSERTION, "NameID").ok_or("the assertion has no NameID")?;
    let name_id = doc.text_of(nid).trim().to_string();
    if name_id.is_empty() {
        return Err("the NameID is empty".into());
    }
    let mut confirmed = false;
    let mut why = "the assertion has no bearer SubjectConfirmation";
    for sc in doc.all(subject, ASSERTION, "SubjectConfirmation") {
        if doc.attr(sc, "Method") != Some(BEARER) {
            continue;
        }
        let Some(d) = doc.child(sc, ASSERTION, "SubjectConfirmationData") else {
            why = "the SubjectConfirmation has no SubjectConfirmationData";
            continue;
        };
        if doc.attr(d, "Recipient") != Some(ex.sp.acs.as_str()) {
            why = "the assertion is for another address (Recipient)";
            continue;
        }
        if doc.attr(d, "InResponseTo").is_some_and(|i| i != ex.request_id) {
            why = "the assertion answers another sign-in (InResponseTo)";
            continue;
        }
        match time_attr(doc, d, "NotOnOrAfter")? {
            Some(t) if t + SKEW_S <= now => {
                why = "the assertion has expired";
                continue;
            }
            Some(t) => until = until.max(t + SKEW_S),
            None => {
                why = "the SubjectConfirmationData has no NotOnOrAfter";
                continue;
            }
        }
        if time_attr(doc, d, "NotBefore")?.is_some_and(|t| t - SKEW_S > now) {
            why = "the assertion is not valid yet";
            continue;
        }
        confirmed = true;
        break;
    }
    if !confirmed {
        return Err(why.into());
    }
    // the sign-in this answers: named by the response or by the confirmation
    let answers = doc.attr(r, "InResponseTo").is_some()
        || doc
            .all(subject, ASSERTION, "SubjectConfirmation")
            .into_iter()
            .filter_map(|sc| doc.child(sc, ASSERTION, "SubjectConfirmationData"))
            .any(|d| doc.attr(d, "InResponseTo") == Some(ex.request_id));
    if !answers {
        return Err("the response doesn't say which sign-in it answers: sign-ins started at the identity provider are not accepted".into());
    }
    if let Some(c) = doc.child(a, ASSERTION, "Conditions") {
        if time_attr(doc, c, "NotBefore")?.is_some_and(|t| t - SKEW_S > now) {
            return Err("the assertion is not valid yet (check the clocks)".into());
        }
        if let Some(t) = time_attr(doc, c, "NotOnOrAfter")? {
            if t + SKEW_S <= now {
                return Err("the assertion has expired".into());
            }
            until = until.max(t + SKEW_S);
        }
        for ar in doc.all(c, ASSERTION, "AudienceRestriction") {
            let ok = doc.all(ar, ASSERTION, "Audience").into_iter().any(|au| doc.text_of(au).trim() == ex.sp.entity_id);
            if !ok {
                return Err("the assertion is for another service provider (Audience)".into());
            }
        }
    }
    let mut attributes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for st in doc.all(a, ASSERTION, "AttributeStatement") {
        for at in doc.all(st, ASSERTION, "Attribute") {
            let values: Vec<String> = doc.all(at, ASSERTION, "AttributeValue").into_iter().map(|v| doc.text_of(v).trim().to_string()).collect();
            for key in [doc.attr(at, "Name"), doc.attr(at, "FriendlyName")].into_iter().flatten() {
                attributes.entry(key.to_string()).or_default().extend(values.iter().cloned());
            }
        }
    }
    Ok(Asserted {
        assertion_id,
        name_id,
        name_id_format: doc.attr(nid, "Format").map(String::from),
        attributes,
        until,
    })
}

/// The attribute names an email address or a name is looked for under, when the provider's attribute mapping names
/// none.
pub const EMAIL_ATTRS: &[&str] = &[
    "email",
    "mail",
    "emailaddress",
    "Email",
    "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/emailaddress",
    "urn:oid:0.9.2342.19200300.100.1.3",
];
pub const NAME_ATTRS: &[&str] = &[
    "name",
    "displayName",
    "http://schemas.xmlsoap.org/ws/2005/05/identity/claims/name",
    "http://schemas.microsoft.com/identity/claims/displayname",
    "urn:oid:2.16.840.1.113730.3.1.241",
];

/// A value from the attributes: by the mapping's `keys.<key>` (`name`, or `names` tried in order, or a `default`),
/// else by the usual names.
pub fn mapped(attrs: &BTreeMap<String, Vec<String>>, mapping: &serde_json::Value, key: &str, usual: &[&str]) -> Option<String> {
    let m = &mapping["keys"][key];
    let mut names: Vec<String> = vec![];
    if let Some(n) = m["name"].as_str() {
        names.push(n.to_string());
    }
    if let Some(ns) = m["names"].as_array() {
        names.extend(ns.iter().filter_map(|n| n.as_str()).map(String::from));
    }
    if names.is_empty() {
        names.extend(usual.iter().map(|s| s.to_string()));
    }
    for n in &names {
        if let Some(v) = attrs.get(n).and_then(|v| v.iter().find(|x| !x.is_empty())) {
            return Some(v.clone());
        }
    }
    m["default"].as_str().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2000-02-29T00:00:00Z"), Some(951_782_400));
        assert_eq!(parse_time("2026-11-30T23:59:59.999Z"), Some(1_796_083_199));
        assert_eq!(parse_time("2026-12-01T01:59:59+02:00"), Some(1_796_083_199));
        assert_eq!(parse_time("2011-06-22T12:49:30.348Z"), parse_time("2011-06-22T12:49:30Z"));
        assert_eq!(parse_time("yesterday"), None);
        assert_eq!(parse_time("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn stored_deflate() {
        // a stored block: final bit, length, its complement, the bytes
        assert_eq!(deflate_stored(b"ab"), vec![1, 2, 0, 0xfd, 0xff, b'a', b'b']);
        let big = vec![7u8; 70_000];
        let d = deflate_stored(&big);
        assert_eq!(d[0], 0, "the first of two blocks is not the last");
        assert_eq!(d.len(), 70_000 + 10);
    }

    #[test]
    fn our_metadata_and_request_parse() {
        let sp = Sp { entity_id: "https://api.test/auth/v1/sso/saml/metadata".into(), acs: "https://api.test/auth/v1/sso/saml/acs".into() };
        let m = Doc::parse(&sp_metadata(&sp)).unwrap();
        assert!(m.is(m.root, METADATA, "EntityDescriptor"));
        let r = Doc::parse(&authn_request(&sp, "_abc", "https://idp.test/sso", 0, None)).unwrap();
        assert!(r.is(r.root, PROTOCOL, "AuthnRequest"));
        assert_eq!(r.attr(r.root, "ID"), Some("_abc"));
        assert_eq!(r.attr(r.root, "IssueInstant"), Some("1970-01-01T00:00:00Z"));
        let u = redirect_url("https://idp.test/sso?x=1", "<a/>", "st_1");
        assert!(u.starts_with("https://idp.test/sso?x=1&SAMLRequest=") && u.ends_with("&RelayState=st_1"), "{u}");
    }

    const META: &str = r#"<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="https://idp.test">
  <md:IDPSSODescriptor protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
    <md:KeyDescriptor use="encryption"><ds:KeyInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:X509Data><ds:X509Certificate>bm90IGEgY2VydA==</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>
    <md:KeyDescriptor use="signing"><ds:KeyInfo xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:X509Data><ds:X509Certificate>CERT</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>
    <md:SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST" Location="https://idp.test/post"/>
    <md:SingleSignOnService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect" Location="https://idp.test/redirect"/>
  </md:IDPSSODescriptor>
</md:EntityDescriptor>"#;

    #[test]
    fn idp_metadata() {
        let m = parse_metadata(&META.replace("CERT", super::tests_data::ADFS_CERT)).unwrap();
        assert_eq!(m.entity_id, "https://idp.test");
        assert_eq!(m.sso_redirect.as_deref(), Some("https://idp.test/redirect"));
        assert_eq!(m.sso_post.as_deref(), Some("https://idp.test/post"));
        assert_eq!(m.certs.len(), 1, "the encryption key is not a signing key");
        assert_eq!(m.keys().len(), 1);
        assert!(parse_metadata(&META.replace("CERT", "bm90IGEgY2VydA==")).is_err(), "a signing certificate that isn't one");
        assert!(parse_metadata("<a/>").is_err());
    }

    fn sp(acs: &str) -> Sp {
        Sp { entity_id: "https://sp.test".into(), acs: acs.into() }
    }

    /// An ADFS answer (RSA-SHA256, exclusive c14n), from ruby-saml's tests (MIT, `adfs_response_sha256.xml`, signed
    /// there with a 1024-bit test key, so checked with the legacy allowance only): its signature checks out, and any
    /// change to the signed assertion breaks it.
    #[test]
    fn real_adfs_signature() {
        let xml = super::tests_data::ADFS_RESPONSE_SHA256;
        let doc = Doc::parse(xml).unwrap();
        let a = doc.child(doc.root, ASSERTION, "Assertion").unwrap();
        let s = doc.child(a, xmldsig::DSIG, "Signature").unwrap();
        let key = xmldsig::cert_key_b64(super::tests_data::ADFS_SHA256_CERT).unwrap();
        assert_eq!(xmldsig::verify(&doc, s, std::slice::from_ref(&key), true).unwrap(), a);
        assert!(xmldsig::verify(&doc, s, std::slice::from_ref(&key), false).is_err(), "a 1024-bit key is refused for real");
        // the whole flow, at the time it was made
        let sp = sp("https://someone.example.com/endpoint");
        let ex = Expect {
            idp_entity: "http://login.example.com/issuer",
            sp: &sp,
            request_id: "_fc4a34b0-7efb-012e-caae-782bcb13bb38",
            keys: std::slice::from_ref(&key),
            now: parse_time("2011-06-22T12:49:31Z").unwrap(),
            legacy_keys: true,
        };
        // (its audience is not ours, so it stops there: everything before it passed)
        let e = read(&doc, &ex).unwrap_err();
        assert!(e.contains("Audience"), "{e}");
        // changed content
        let changed = xml.replacen("<NameID", "<NameID SPNameQualifier=\"x\"", 1);
        let d2 = Doc::parse(&changed).unwrap();
        let a2 = d2.child(d2.root, ASSERTION, "Assertion").unwrap();
        let s2 = d2.child(a2, xmldsig::DSIG, "Signature").unwrap();
        assert!(xmldsig::verify(&d2, s2, std::slice::from_ref(&key), true).unwrap_err().contains("digest"));
        // another key
        let other = xmldsig::cert_key_b64(super::tests_data::ONELOGIN_CERT).unwrap();
        assert!(xmldsig::verify(&doc, s, &[other], true).is_err());
    }

    /// python3-saml's `adfs_response.xml` (MIT; used there only to read issuers, never to check a signature) is a real
    /// ADFS answer (2048-bit key) that was edited and pretty-printed after it was signed: its SignedInfo signature is
    /// genuine over the unindented SignedInfo, but its DigestValue matches no form of the assertion it carries. It must
    /// be refused.
    #[test]
    fn edited_adfs_answer_is_refused() {
        let doc = Doc::parse(super::tests_data::ADFS_RESPONSE).unwrap();
        let a = doc.child(doc.root, ASSERTION, "Assertion").unwrap();
        let s = doc.child(a, xmldsig::DSIG, "Signature").unwrap();
        let key = xmldsig::cert_key_b64(super::tests_data::ADFS_CERT).unwrap();
        let e = xmldsig::verify(&doc, s, std::slice::from_ref(&key), false).unwrap_err();
        assert!(e.contains("digest"), "{e}");
    }

    /// Real OneLogin answers (1024-bit test keys, RSA-SHA1; checked with the legacy allowance only): escaped
    /// characters, a signed response, a signed assertion.
    #[test]
    fn real_onelogin_signatures() {
        for (name, xml) in [
            ("ampersands", super::tests_data::AMPERSANDS),
            ("signed message", super::tests_data::SIGNED_MESSAGE),
            ("signed assertion", super::tests_data::SIGNED_ASSERTION),
        ] {
            let doc = Doc::parse(xml).unwrap();
            // (each was signed with the certificate it carries)
            let keys: Vec<Key> = (0..doc.nodes.len())
                .filter(|&i| doc.is(i, xmldsig::DSIG, "X509Certificate"))
                .filter_map(|i| xmldsig::cert_key_b64(&doc.text_of(i)).ok())
                .collect();
            assert!(!keys.is_empty(), "{name}");
            let sigs: Vec<usize> = (0..doc.nodes.len()).filter(|&i| doc.is(i, xmldsig::DSIG, "Signature")).collect();
            assert!(!sigs.is_empty(), "{name}");
            for s in sigs {
                xmldsig::verify(&doc, s, &keys, true).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert!(xmldsig::verify(&doc, s, &keys, false).is_err(), "{name}: a 1024-bit key is refused for real");
            }
        }
    }

    #[test]
    fn mapping() {
        let mut attrs = BTreeMap::new();
        attrs.insert("mail".to_string(), vec!["a@x.test".to_string()]);
        attrs.insert("custom".to_string(), vec![String::new(), "c@x.test".to_string()]);
        let none = serde_json::json!({});
        assert_eq!(mapped(&attrs, &none, "email", EMAIL_ATTRS).as_deref(), Some("a@x.test"));
        let m = serde_json::json!({"keys": {"email": {"name": "custom"}, "name": {"names": ["nope"], "default": "Who"}}});
        assert_eq!(mapped(&attrs, &m, "email", EMAIL_ATTRS).as_deref(), Some("c@x.test"));
        assert_eq!(mapped(&attrs, &m, "name", NAME_ATTRS).as_deref(), Some("Who"));
    }
}

#[cfg(test)]
mod tests_data {
    pub const ADFS_RESPONSE: &str = include_str!("testdata/adfs_response.xml");
    pub const ADFS_RESPONSE_SHA256: &str = include_str!("testdata/adfs_response_sha256.xml");
    pub const ADFS_SHA256_CERT: &str = include_str!("testdata/adfs_sha256_cert.txt");
    pub const AMPERSANDS: &str = include_str!("testdata/response_with_ampersands.xml");
    pub const SIGNED_MESSAGE: &str = include_str!("testdata/signed_message_response.xml");
    pub const SIGNED_ASSERTION: &str = include_str!("testdata/signed_assertion_response.xml");
    pub const ADFS_CERT: &str = include_str!("testdata/adfs_cert.txt");
    pub const ONELOGIN_CERT: &str = include_str!("testdata/onelogin_cert.txt");
}
