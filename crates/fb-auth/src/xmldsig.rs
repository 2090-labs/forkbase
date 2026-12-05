//! XML signatures (XML-DSig), as SAML identity providers sign their answers: a small XML tree, exclusive XML
//! canonicalization (`xml-exc-c14n#`, with or without comments, with `InclusiveNamespaces`), and the check of an
//! enveloped signature with the identity provider's certificate.
//!
//! What is checked, and nothing else:
//! - the signature has one `Reference`, to its own parent element by that element's `ID`; IDs in the document are
//!   unique (so the element read afterwards is the element that was signed);
//! - its transforms are the enveloped-signature transform and exclusive canonicalization;
//! - the digest of the canonical parent (without the signature) matches, and the signature over the canonical
//!   `SignedInfo` checks out with one of the provider's keys (RSA PKCS#1 v1.5 with SHA-1, SHA-256, SHA-384 or
//!   SHA-512; ECDSA P-256 or P-384). Keys sent in the message itself (`KeyInfo`) are never trusted.
//!
//! A document type declaration is refused, so no entity is ever expanded.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use std::collections::{BTreeMap, BTreeSet};

pub const DSIG: &str = "http://www.w3.org/2000/09/xmldsig#";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const EXC_C14N: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const EXC_C14N_COMMENTS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";
const ENVELOPED: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";

/// The largest document read: a SAML answer is a few kilobytes.
pub const MAX_XML: usize = 1 << 20;

#[derive(Debug, Clone)]
pub struct Attr {
    pub qname: String,
    pub prefix: Option<String>,
    pub local: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub struct Elem {
    pub qname: String,
    pub prefix: Option<String>,
    pub local: String,
    pub attrs: Vec<Attr>,
    /// Namespace declarations on this element: prefix ("" for the default namespace) and URI ("" undeclares).
    pub ns: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Elem(Elem),
    Text(String),
    Comment(String),
    Pi(String, String),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
}

/// A parsed document: nodes in document order, the document element first among elements.
#[derive(Debug, Clone)]
pub struct Doc {
    pub nodes: Vec<Node>,
    pub root: usize,
}

fn split(q: &str) -> (Option<String>, String) {
    match q.split_once(':') {
        Some((p, l)) => (Some(p.to_string()), l.to_string()),
        None => (None, q.to_string()),
    }
}

/// `\r\n` and lone `\r` become `\n`, as an XML parser reads them.
fn lines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn entity(name: &str) -> Result<char, String> {
    Ok(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "apos" => '\'',
        "quot" => '"',
        _ => {
            let n = if let Some(h) = name.strip_prefix("#x") {
                u32::from_str_radix(h, 16).ok()
            } else if let Some(d) = name.strip_prefix('#') {
                d.parse::<u32>().ok()
            } else {
                return Err(format!("the entity &{name}; is not allowed"));
            };
            n.and_then(char::from_u32).ok_or_else(|| format!("&{name}; is not a character"))?
        }
    })
}

/// Replaces `&...;` references (the five XML entities and character references).
fn unescape(s: &str) -> Result<String, String> {
    if !s.contains('&') {
        return Ok(s.to_string());
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let j = after.find(';').ok_or("an & without its ;")?;
        out.push(entity(&after[..j])?);
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// An attribute's value as the parser hands it on: line ends normalized, literal whitespace as spaces, references
/// replaced (a `&#xA;` stays a line feed).
fn attr_value(raw: &str) -> Result<String, String> {
    let s: String = lines(raw).chars().map(|c| if matches!(c, '\t' | '\n') { ' ' } else { c }).collect();
    unescape(&s)
}

fn utf8(b: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(b).map_err(|_| "the XML is not UTF-8".to_string())
}

impl Doc {
    pub fn parse(text: &str) -> Result<Doc, String> {
        if text.len() > MAX_XML {
            return Err("the XML is too large".into());
        }
        let mut r = Reader::from_str(text);
        r.config_mut().trim_text(false);
        let mut nodes: Vec<Node> = vec![];
        let mut stack: Vec<usize> = vec![];
        let mut root = None;
        loop {
            let ev = r.read_event().map_err(|e| format!("the XML is not well-formed: {e}"))?;
            match ev {
                Event::Start(e) => {
                    let i = Doc::elem(&mut nodes, &stack, &e)?;
                    if stack.is_empty() {
                        if root.is_some() {
                            return Err("the XML has two document elements".into());
                        }
                        root = Some(i);
                    }
                    stack.push(i);
                }
                Event::Empty(e) => {
                    let i = Doc::elem(&mut nodes, &stack, &e)?;
                    if stack.is_empty() {
                        if root.is_some() {
                            return Err("the XML has two document elements".into());
                        }
                        root = Some(i);
                    }
                }
                Event::End(_) => {
                    stack.pop();
                }
                Event::Text(t) => {
                    let s = unescape(&lines(utf8(&t)?))?;
                    Doc::text(&mut nodes, &stack, &s)?;
                }
                Event::CData(c) => {
                    let s = lines(utf8(&c)?);
                    Doc::text(&mut nodes, &stack, &s)?;
                }
                Event::GeneralRef(g) => {
                    let c = entity(utf8(&g)?)?;
                    Doc::text(&mut nodes, &stack, &c.to_string())?;
                }
                Event::Comment(c) => {
                    if let Some(&p) = stack.last() {
                        let s = lines(utf8(&c)?);
                        Doc::push(&mut nodes, Some(p), Kind::Comment(s));
                    }
                }
                Event::PI(p) => {
                    if let Some(&at) = stack.last() {
                        let target = utf8(p.target())?.to_string();
                        let data = lines(utf8(p.content())?).trim_start().to_string();
                        Doc::push(&mut nodes, Some(at), Kind::Pi(target, data));
                    }
                }
                Event::Decl(_) => {}
                Event::DocType(_) => return Err("a DOCTYPE is not allowed".into()),
                Event::Eof => break,
            }
        }
        if !stack.is_empty() {
            return Err("the XML ends inside an element".into());
        }
        let root = root.ok_or("the XML has no document element")?;
        let doc = Doc { nodes, root };
        // every prefix in use is declared
        for (i, n) in doc.nodes.iter().enumerate() {
            if let Kind::Elem(e) = &n.kind {
                let prefixes = e.prefix.iter().chain(e.attrs.iter().filter_map(|a| a.prefix.as_ref()));
                for p in prefixes {
                    if doc.lookup(i, p).is_none() {
                        return Err(format!("the prefix {p}: is not declared"));
                    }
                }
            }
        }
        Ok(doc)
    }

    fn push(nodes: &mut Vec<Node>, parent: Option<usize>, kind: Kind) -> usize {
        let i = nodes.len();
        nodes.push(Node { kind, parent, children: vec![] });
        if let Some(p) = parent {
            nodes[p].children.push(i);
        }
        i
    }

    fn text(nodes: &mut Vec<Node>, stack: &[usize], s: &str) -> Result<(), String> {
        let Some(&p) = stack.last() else {
            return if s.chars().all(char::is_whitespace) { Ok(()) } else { Err("text outside the document element".into()) };
        };
        if s.is_empty() {
            return Ok(());
        }
        // adjacent text (split by references or CDATA) is one text node
        if let Some(&last) = nodes[p].children.last()
            && let Kind::Text(t) = &mut nodes[last].kind
        {
            t.push_str(s);
            return Ok(());
        }
        Doc::push(nodes, Some(p), Kind::Text(s.to_string()));
        Ok(())
    }

    fn elem(nodes: &mut Vec<Node>, stack: &[usize], e: &quick_xml::events::BytesStart) -> Result<usize, String> {
        let qname = utf8(e.name().as_ref())?.to_string();
        let (prefix, local) = split(&qname);
        let mut attrs = vec![];
        let mut ns = vec![];
        for a in e.attributes() {
            let a = a.map_err(|x| format!("the XML is not well-formed: {x}"))?;
            let key = utf8(a.key.as_ref())?.to_string();
            let value = attr_value(utf8(&a.value)?)?;
            if key == "xmlns" {
                ns.push((String::new(), value));
            } else if let Some(p) = key.strip_prefix("xmlns:") {
                if value.is_empty() {
                    return Err(format!("xmlns:{p} can't be empty"));
                }
                ns.push((p.to_string(), value));
            } else {
                let (prefix, local) = split(&key);
                attrs.push(Attr { qname: key, prefix, local, value });
            }
        }
        Ok(Doc::push(nodes, stack.last().copied(), Kind::Elem(Elem { qname, prefix, local, attrs, ns })))
    }

    pub fn elem_of(&self, i: usize) -> Option<&Elem> {
        match &self.nodes[i].kind {
            Kind::Elem(e) => Some(e),
            _ => None,
        }
    }

    /// The namespace URI `prefix` ("" for the default) has at node `i`; None when undeclared.
    pub fn lookup(&self, i: usize, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some(XML_NS);
        }
        let mut at = Some(i);
        while let Some(n) = at {
            if let Kind::Elem(e) = &self.nodes[n].kind
                && let Some((_, u)) = e.ns.iter().find(|(p, _)| p == prefix)
            {
                return if u.is_empty() { None } else { Some(u) };
            }
            at = self.nodes[n].parent;
        }
        None
    }

    /// The namespace URI of element `i`.
    pub fn ns_of(&self, i: usize) -> Option<&str> {
        let e = self.elem_of(i)?;
        self.lookup(i, e.prefix.as_deref().unwrap_or(""))
    }

    /// Whether node `i` is the element `{ns}local`.
    pub fn is(&self, i: usize, ns: &str, local: &str) -> bool {
        self.elem_of(i).is_some_and(|e| e.local == local) && self.ns_of(i) == Some(ns)
    }

    /// The child elements of `i`.
    pub fn kids(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        self.nodes[i].children.iter().copied().filter(|&c| matches!(self.nodes[c].kind, Kind::Elem(_)))
    }

    /// The child elements `{ns}local` of `i`.
    pub fn all(&self, i: usize, ns: &'static str, local: &'static str) -> Vec<usize> {
        self.kids(i).filter(|&c| self.is(c, ns, local)).collect()
    }

    /// The first child element `{ns}local` of `i`.
    pub fn child(&self, i: usize, ns: &'static str, local: &'static str) -> Option<usize> {
        self.kids(i).find(|&c| self.is(c, ns, local))
    }

    /// An attribute of element `i` without a prefix.
    pub fn attr(&self, i: usize, local: &str) -> Option<&str> {
        self.elem_of(i)?.attrs.iter().find(|a| a.prefix.is_none() && a.local == local).map(|a| a.value.as_str())
    }

    /// The text of `i` and everything under it.
    pub fn text_of(&self, i: usize) -> String {
        let mut out = String::new();
        self.collect(i, &mut out);
        out
    }

    fn collect(&self, i: usize, out: &mut String) {
        match &self.nodes[i].kind {
            Kind::Text(t) => out.push_str(t),
            Kind::Elem(_) => {
                for &c in &self.nodes[i].children {
                    self.collect(c, out);
                }
            }
            _ => {}
        }
    }

    /// How many elements carry `ID="id"`.
    pub fn id_count(&self, id: &str) -> usize {
        (0..self.nodes.len()).filter(|&i| self.attr(i, "ID") == Some(id)).count()
    }

    /// Whether every `ID` in the document is used once.
    pub fn ids_unique(&self) -> bool {
        let mut seen = BTreeSet::new();
        (0..self.nodes.len()).filter_map(|i| self.attr(i, "ID")).all(|id| seen.insert(id))
    }
}

// ---- exclusive canonicalization ----

fn esc_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

fn esc_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

/// How a subtree is canonicalized.
#[derive(Debug, Clone, Default)]
pub struct C14n {
    pub comments: bool,
    /// `InclusiveNamespaces PrefixList` (`#default` is the default namespace, here "").
    pub inclusive: Vec<String>,
}

/// The exclusive canonical form (`xml-exc-c14n#`) of the subtree at `apex`, leaving out the subtree at `skip` (the
/// enveloped signature).
pub fn exc_c14n(doc: &Doc, apex: usize, skip: Option<usize>, how: &C14n) -> String {
    let mut out = String::new();
    write(doc, apex, skip, how, &BTreeMap::new(), &mut out);
    out
}

fn write(doc: &Doc, i: usize, skip: Option<usize>, how: &C14n, ctx: &BTreeMap<String, String>, out: &mut String) {
    let Some(e) = doc.elem_of(i) else { return };
    // the namespaces this element uses visibly, and those named inclusive
    let mut want: BTreeSet<String> = BTreeSet::new();
    want.insert(e.prefix.clone().unwrap_or_default());
    for a in &e.attrs {
        if let Some(p) = &a.prefix {
            want.insert(p.clone());
        }
    }
    for p in &how.inclusive {
        want.insert(p.clone());
    }
    let mut render: BTreeMap<String, String> = BTreeMap::new();
    for p in want {
        if p == "xml" {
            continue;
        }
        let uri = doc.lookup(i, &p).unwrap_or("").to_string();
        let have = ctx.get(&p).map(String::as_str).unwrap_or("");
        if p.is_empty() {
            // the default namespace: declared when it differs from what an output ancestor rendered (xmlns="" to
            // undo a rendered default)
            if uri != have {
                render.insert(p, uri);
            }
        } else if !uri.is_empty() && uri != have {
            render.insert(p, uri);
        }
    }
    out.push('<');
    out.push_str(&e.qname);
    for (p, u) in &render {
        if p.is_empty() {
            out.push_str(" xmlns=\"");
        } else {
            out.push_str(" xmlns:");
            out.push_str(p);
            out.push_str("=\"");
        }
        esc_attr(u, out);
        out.push('"');
    }
    let mut attrs: Vec<(&str, &str, &Attr)> = e
        .attrs
        .iter()
        .map(|a| {
            let uri = match &a.prefix {
                Some(p) => doc.lookup(i, p).unwrap_or(""),
                None => "",
            };
            (uri, a.local.as_str(), a)
        })
        .collect();
    attrs.sort_by(|x, y| (x.0, x.1).cmp(&(y.0, y.1)));
    for (_, _, a) in attrs {
        out.push(' ');
        out.push_str(&a.qname);
        out.push_str("=\"");
        esc_attr(&a.value, out);
        out.push('"');
    }
    out.push('>');
    let mut inner = ctx.clone();
    inner.extend(render);
    for &c in &doc.nodes[i].children {
        if Some(c) == skip {
            continue;
        }
        match &doc.nodes[c].kind {
            Kind::Elem(_) => write(doc, c, skip, how, &inner, out),
            Kind::Text(t) => esc_text(t, out),
            Kind::Comment(t) => {
                if how.comments {
                    out.push_str("<!--");
                    out.push_str(t);
                    out.push_str("-->");
                }
            }
            Kind::Pi(t, d) => {
                out.push_str("<?");
                out.push_str(t);
                if !d.is_empty() {
                    out.push(' ');
                    out.push_str(d);
                }
                out.push_str("?>");
            }
        }
    }
    out.push_str("</");
    out.push_str(&e.qname);
    out.push('>');
}

// ---- keys and signatures ----

/// A key an identity provider signs with, from its certificate.
#[derive(Debug, Clone)]
pub enum Key {
    /// The `RSAPublicKey` DER, and the modulus's size in bits.
    Rsa(Vec<u8>, usize),
    /// An uncompressed P-256 or P-384 point.
    Ec(Vec<u8>),
}

/// One DER element at the start of `b`: its tag, its content, and its whole encoding.
fn tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let first = *b.get(1)?;
    let (len, head) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let k = (first & 0x7f) as usize;
        if k == 0 || k > 4 {
            return None;
        }
        let mut n = 0usize;
        for j in 0..k {
            n = (n << 8) | *b.get(2 + j)? as usize;
        }
        (n, 2 + k)
    };
    let end = head.checked_add(len)?;
    Some((tag, b.get(head..end)?, &b[..end]))
}

/// The `SubjectPublicKeyInfo` encoding inside a certificate. The certificate's own signature is never checked (the
/// key is trusted because it was configured, not because of who issued it), so only the path to the key is read:
/// identity providers' self-signed certificates carry odd signature algorithms (python3-saml's OneLogin test
/// certificate signs with OID `0.0`, which a full X.509 parser refuses).
fn cert_spki(der: &[u8]) -> Option<&[u8]> {
    let (0x30, cert, whole) = tlv(der)? else { return None };
    if whole.len() != der.len() {
        return None;
    }
    let (0x30, mut tbs, _) = tlv(cert)? else { return None };
    // [0] version (optional)
    if tbs.first() == Some(&0xa0) {
        tbs = &tbs[tlv(tbs)?.2.len()..];
    }
    // serialNumber, signature, issuer, validity, subject
    for want in [0x02, 0x30, 0x30, 0x30, 0x30] {
        let (tag, _, all) = tlv(tbs)?;
        if tag != want {
            return None;
        }
        tbs = &tbs[all.len()..];
    }
    let (0x30, _, spki) = tlv(tbs)? else { return None };
    Some(spki)
}

/// The public key in an X.509 certificate (DER).
pub fn cert_key(der: &[u8]) -> Result<Key, String> {
    use x509_cert::der::Decode;
    let spki = cert_spki(der).ok_or("the certificate can't be read (it is not an X.509 certificate)")?;
    let spki = x509_cert::spki::SubjectPublicKeyInfoOwned::from_der(spki).map_err(|e| format!("the certificate's key can't be read: {e}"))?;
    let bits = spki.subject_public_key.raw_bytes().to_vec();
    match spki.algorithm.oid.to_string().as_str() {
        "1.2.840.113549.1.1.1" => {
            let n = rsa_bits(&bits).ok_or("the certificate's RSA key can't be read")?;
            Ok(Key::Rsa(bits, n))
        }
        "1.2.840.10045.2.1" if bits.len() == 65 || bits.len() == 97 => Ok(Key::Ec(bits)),
        o => Err(format!("the certificate's key ({o}) is not RSA, P-256 or P-384")),
    }
}

/// The certificate's key from its base64 text (as metadata and `X509Certificate` hold it).
pub fn cert_key_b64(text: &str) -> Result<Key, String> {
    cert_key(&b64(text).ok_or("the certificate is not base64")?)
}

/// The modulus size of an `RSAPublicKey` (SEQUENCE { INTEGER n, INTEGER e }).
fn rsa_bits(der: &[u8]) -> Option<usize> {
    fn len(b: &[u8], at: &mut usize) -> Option<usize> {
        let first = *b.get(*at)?;
        *at += 1;
        if first < 0x80 {
            return Some(first as usize);
        }
        let k = (first & 0x7f) as usize;
        if k == 0 || k > 4 {
            return None;
        }
        let mut n = 0usize;
        for _ in 0..k {
            n = (n << 8) | *b.get(*at)? as usize;
            *at += 1;
        }
        Some(n)
    }
    let mut at = 0;
    if *der.first()? != 0x30 {
        return None;
    }
    at += 1;
    len(der, &mut at)?;
    if *der.get(at)? != 0x02 {
        return None;
    }
    at += 1;
    let n = len(der, &mut at)?;
    let int = der.get(at..at + n)?;
    let mag: Vec<u8> = int.iter().copied().skip_while(|&b| b == 0).collect();
    let lead = *mag.first()?;
    Some((mag.len() - 1) * 8 + (8 - lead.leading_zeros() as usize))
}

/// base64 with any whitespace in it (as XML wraps it).
pub fn b64(text: &str) -> Option<Vec<u8>> {
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    B64.decode(clean).ok()
}

fn digest(alg: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    use ring::digest;
    let a = match alg {
        "http://www.w3.org/2000/09/xmldsig#sha1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        "http://www.w3.org/2001/04/xmlenc#sha256" => &digest::SHA256,
        "http://www.w3.org/2001/04/xmldsig-more#sha384" => &digest::SHA384,
        "http://www.w3.org/2001/04/xmlenc#sha512" => &digest::SHA512,
        _ => return Err(format!("the digest method {alg} is not supported")),
    };
    Ok(digest::digest(a, data).as_ref().to_vec())
}

/// Whether `sig` is a valid signature of `msg` by `key` with the signature method `alg`. `legacy`: RSA keys from
/// 1024 bits are accepted (only for old test material; real keys must have 2048 or more).
fn check(alg: &str, key: &Key, msg: &[u8], sig: &[u8], legacy: bool) -> Result<bool, String> {
    use ring::signature as s;
    let v: &'static dyn s::VerificationAlgorithm = match (alg, key) {
        ("http://www.w3.org/2000/09/xmldsig#rsa-sha1", Key::Rsa(..)) if legacy => &s::RSA_PKCS1_1024_8192_SHA1_FOR_LEGACY_USE_ONLY,
        ("http://www.w3.org/2000/09/xmldsig#rsa-sha1", Key::Rsa(..)) => &s::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY,
        ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha256", Key::Rsa(..)) if legacy => &s::RSA_PKCS1_1024_8192_SHA256_FOR_LEGACY_USE_ONLY,
        ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha256", Key::Rsa(..)) => &s::RSA_PKCS1_2048_8192_SHA256,
        ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha384", Key::Rsa(..)) => &s::RSA_PKCS1_2048_8192_SHA384,
        ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha512", Key::Rsa(..)) if legacy => &s::RSA_PKCS1_1024_8192_SHA512_FOR_LEGACY_USE_ONLY,
        ("http://www.w3.org/2001/04/xmldsig-more#rsa-sha512", Key::Rsa(..)) => &s::RSA_PKCS1_2048_8192_SHA512,
        ("http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256", Key::Ec(p)) if p.len() == 65 => &s::ECDSA_P256_SHA256_FIXED,
        ("http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384", Key::Ec(p)) if p.len() == 97 => &s::ECDSA_P384_SHA384_FIXED,
        (a, _) if a.contains("rsa") || a.contains("ecdsa") => return Ok(false),
        (a, _) => return Err(format!("the signature method {a} is not supported")),
    };
    let bytes = match key {
        Key::Rsa(b, bits) => {
            if *bits < 2048 && !legacy {
                return Ok(false);
            }
            b
        }
        Key::Ec(b) => b,
    };
    Ok(s::UnparsedPublicKey::new(v, bytes).verify(msg, sig).is_ok())
}

/// How a `Transform` or `CanonicalizationMethod` element canonicalizes: exclusive, with its prefix list.
fn c14n_of(doc: &Doc, method: usize) -> Result<Option<C14n>, String> {
    let alg = doc.attr(method, "Algorithm").unwrap_or("");
    let comments = match alg {
        EXC_C14N => false,
        EXC_C14N_COMMENTS => true,
        _ => return Ok(None),
    };
    let inclusive = doc
        .kids(method)
        .filter(|&k| doc.is(k, EXC_C14N, "InclusiveNamespaces"))
        .flat_map(|k| doc.attr(k, "PrefixList").unwrap_or("").split_whitespace().map(String::from).collect::<Vec<_>>())
        .map(|p| if p == "#default" { String::new() } else { p })
        .collect();
    Ok(Some(C14n { comments, inclusive }))
}

/// Checks the enveloped signature `sig` (a `ds:Signature` element) with `keys`, and returns the element it signs (its
/// parent). Any failure says what was wrong.
pub fn verify(doc: &Doc, sig: usize, keys: &[Key], legacy: bool) -> Result<usize, String> {
    if !doc.is(sig, DSIG, "Signature") {
        return Err("not a signature".into());
    }
    let signed = doc.nodes[sig].parent.ok_or("the signature signs nothing")?;
    let id = doc.attr(signed, "ID").ok_or("the signed element has no ID")?;
    if doc.id_count(id) != 1 {
        return Err("the signed ID appears more than once".into());
    }
    let si = doc.child(sig, DSIG, "SignedInfo").ok_or("the signature has no SignedInfo")?;
    let cm = doc.child(si, DSIG, "CanonicalizationMethod").ok_or("the signature has no CanonicalizationMethod")?;
    let si_c14n = c14n_of(doc, cm)?.ok_or_else(|| {
        format!("the canonicalization {} is not supported (use exclusive c14n)", doc.attr(cm, "Algorithm").unwrap_or("?"))
    })?;
    let sm = doc.child(si, DSIG, "SignatureMethod").and_then(|m| doc.attr(m, "Algorithm")).ok_or("the signature has no SignatureMethod")?;
    let refs = doc.all(si, DSIG, "Reference");
    let [r] = refs.as_slice() else { return Err("the signature must have exactly one Reference".into()) };
    if doc.attr(*r, "URI") != Some(&format!("#{id}")) {
        return Err("the signature's Reference is not to the element it is in".into());
    }
    let mut enveloped = false;
    let mut how: Option<C14n> = None;
    if let Some(ts) = doc.child(*r, DSIG, "Transforms") {
        for t in doc.all(ts, DSIG, "Transform") {
            match doc.attr(t, "Algorithm").unwrap_or("") {
                ENVELOPED => enveloped = true,
                a => match c14n_of(doc, t)? {
                    Some(c) => how = Some(c),
                    None => return Err(format!("the transform {a} is not supported")),
                },
            }
        }
    }
    if !enveloped {
        return Err("the signature is not an enveloped signature".into());
    }
    let how = how.unwrap_or_default();
    let dm = doc.child(*r, DSIG, "DigestMethod").and_then(|m| doc.attr(m, "Algorithm")).ok_or("the Reference has no DigestMethod")?;
    let want = doc.child(*r, DSIG, "DigestValue").map(|d| doc.text_of(d)).and_then(|t| b64(&t)).ok_or("the Reference has no DigestValue")?;
    let got = digest(dm, exc_c14n(doc, signed, Some(sig), &how).as_bytes())?;
    if !crate::keys::same(&got, &want) {
        return Err("the signed content was changed (its digest doesn't match)".into());
    }
    let value = doc.child(sig, DSIG, "SignatureValue").map(|v| doc.text_of(v)).and_then(|t| b64(&t)).ok_or("the signature has no SignatureValue")?;
    let msg = exc_c14n(doc, si, None, &si_c14n);
    for k in keys {
        if check(sm, k, msg.as_bytes(), &value, legacy)? {
            return Ok(signed);
        }
    }
    Err("the signature doesn't check out with the identity provider's certificate".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(xml: &str, apex_local: &str) -> String {
        let d = Doc::parse(xml).unwrap();
        let apex = (0..d.nodes.len()).find(|&i| d.elem_of(i).is_some_and(|e| e.local == apex_local)).unwrap();
        exc_c14n(&d, apex, None, &C14n::default())
    }

    #[test]
    fn canonical_form() {
        // attributes sorted, empty elements opened and closed, text and attributes escaped, the declaration and
        // whitespace outside the document element dropped
        let x = "<?xml version=\"1.0\"?>\n<a b=\"2\" a=\"1\"><c/><d x=\"&lt;&amp;&quot;&#9;\">1 &lt; 2 &amp;&gt; 3\r\n<![CDATA[<x>]]></d></a>\n";
        assert_eq!(c(x, "a"), "<a a=\"1\" b=\"2\"><c></c><d x=\"&lt;&amp;&quot;&#x9;\">1 &lt; 2 &amp;&gt; 3\n&lt;x&gt;</d></a>");
        // literal whitespace in attributes becomes spaces
        assert_eq!(c("<a x=\"1\n2\t3\"/>", "a"), "<a x=\"1 2 3\"></a>");
    }

    #[test]
    fn exclusive_namespaces() {
        // a subtree renders only the namespaces it uses, where first used; an unused one stays out
        let x = "<r xmlns=\"urn:d\" xmlns:a=\"urn:a\" xmlns:u=\"urn:unused\"><a:s x=\"1\"><a:t a:y=\"2\" z=\"3\"/><v/></a:s></r>";
        assert_eq!(c(x, "s"), "<a:s xmlns:a=\"urn:a\" x=\"1\"><a:t z=\"3\" a:y=\"2\"></a:t><v xmlns=\"urn:d\"></v></a:s>");
        // prefixed attributes sort by namespace URI after unprefixed ones
        let x = "<e xmlns:b=\"urn:b\" xmlns:a=\"urn:z\" b:k=\"1\" a:k=\"2\" k=\"3\"/>";
        assert_eq!(c(x, "e"), "<e xmlns:a=\"urn:z\" xmlns:b=\"urn:b\" k=\"3\" b:k=\"1\" a:k=\"2\"></e>");
        // InclusiveNamespaces adds a declared but unused prefix
        let d = Doc::parse(x).unwrap();
        let how = C14n { comments: false, inclusive: vec![] };
        assert!(exc_c14n(&d, d.root, None, &how).starts_with("<e xmlns:a"));
        let d = Doc::parse("<r xmlns:xs=\"urn:xs\"><s/></r>").unwrap();
        let s = d.kids(d.root).next().unwrap();
        let how = C14n { comments: false, inclusive: vec!["xs".into()] };
        assert_eq!(exc_c14n(&d, s, None, &how), "<s xmlns:xs=\"urn:xs\"></s>");
        // a default undone under a rendered one
        assert_eq!(c("<a xmlns=\"urn:x\"><b xmlns=\"\"/></a>", "a"), "<a xmlns=\"urn:x\"><b xmlns=\"\"></b></a>");
    }

    #[test]
    fn comments_and_refusals() {
        let d = Doc::parse("<a><!--c--><?pi  data?></a>").unwrap();
        assert_eq!(exc_c14n(&d, d.root, None, &C14n::default()), "<a><?pi data?></a>");
        assert_eq!(exc_c14n(&d, d.root, None, &C14n { comments: true, inclusive: vec![] }), "<a><!--c--><?pi data?></a>");
        assert!(Doc::parse("<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>").is_err(), "no DTDs");
        assert!(Doc::parse("<a>&x;</a>").is_err(), "no unknown entities");
        assert!(Doc::parse("<p:a/>").is_err(), "undeclared prefix");
        assert!(Doc::parse("<a></b>").is_err());
        assert!(Doc::parse("<a/><b/>").is_err());
    }

    #[test]
    fn rsa_sizes() {
        // SEQUENCE { INTEGER 0x00ff.., INTEGER 65537 } with a 2048-bit modulus
        let mut der = vec![0x30, 0x82, 0x01, 0x0a, 0x02, 0x82, 0x01, 0x01, 0x00];
        der.extend(std::iter::repeat_n(0xffu8, 256));
        der.extend([0x02, 0x03, 0x01, 0x00, 0x01]);
        assert_eq!(rsa_bits(&der), Some(2048));
    }
}
