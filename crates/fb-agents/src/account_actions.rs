//! Typed actions with people's own accounts: Google (calendar, Gmail), Microsoft (mail, calendar), GitHub (issues,
//! comments, pull requests) and Slack (posting as the person). Each is checked like any action's payload, becomes one
//! request to its provider's API, and keeps a small part of the answer: a write its ids and links, a read a short shape
//! for a model, never the whole body.
//!
//! A typed write is an effect on its own channel (`NOTIFY ON MERGE "google.gmail.send", '{...}'`), sent after the run
//! merges; a typed read is made at once (`POST /gateway/v1/accounts/request {action, args}`). `provider` names the OAuth
//! connection (default: the action's family, `google`, `microsoft`, `github` or `slack`); `account` one of the
//! person's accounts there when they have several. The policy's `[forkbase.accounts]` lists them by name.

use crate::actions::{email_address, no_breaks, text_field, valid_name};
use base64::Engine;
use serde_json::{Map, Value, json};

/// Every typed action: (name, family, write).
pub const TYPED: [(&str, &str, bool); 16] = [
    ("google.gmail.send", "google", true),
    ("google.gmail.draft", "google", true),
    ("google.calendar.create_event", "google", true),
    ("google.calendar.update_event", "google", true),
    ("google.calendar.delete_event", "google", true),
    ("microsoft.mail.send", "microsoft", true),
    ("microsoft.calendar.create_event", "microsoft", true),
    ("github.create_issue", "github", true),
    ("github.comment", "github", true),
    ("github.create_pr", "github", true),
    ("slack.post_as_user", "slack", true),
    ("google.calendar.list_events", "google", false),
    ("google.gmail.search", "google", false),
    ("microsoft.mail.search", "microsoft", false),
    ("microsoft.calendar.list_events", "microsoft", false),
    ("github.list_issues", "github", false),
];

/// The typed action `name`: (its name, family, whether it writes).
pub fn typed(name: &str) -> Option<(&'static str, &'static str, bool)> {
    TYPED.iter().find(|(n, _, _)| *n == name).copied()
}

/// Whether `channel` is a typed write (an effect Forkbase sends after the merge).
pub fn is_typed_write(channel: &str) -> bool {
    typed(channel).is_some_and(|(_, _, w)| w)
}

/// One typed action, checked: the request it makes.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub name: &'static str,
    pub family: &'static str,
    pub write: bool,
    /// The OAuth connection's name.
    pub provider: String,
    pub account: Option<String>,
    pub method: &'static str,
    /// Under the provider's API base, with its query.
    pub path: String,
    pub body: Option<Value>,
    /// Who an email or an invitation goes to (for `external_recipients`).
    pub recipients: Vec<String>,
    /// The fields of a write's answer kept.
    pub keep: &'static [&'static str],
    /// One line a person reads before approving.
    pub summary: String,
}

/// A path segment or query value, percent-encoded. A segment of dots alone (`.`, `..`) is encoded too, so a URL
/// parser can't read it as "this folder" or "the folder above".
pub fn enc(s: &str) -> String {
    let dots = !s.is_empty() && s.bytes().all(|b| b == b'.');
    let mut out = String::new();
    for b in s.bytes() {
        if !dots && (b.is_ascii_alphanumeric() || b"-_.~".contains(&b)) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn query(pairs: &[(&str, Option<String>)]) -> String {
    let q: Vec<String> = pairs.iter().filter_map(|(k, v)| v.as_ref().map(|v| format!("{}={}", enc(k), enc(v)))).collect();
    if q.is_empty() { String::new() } else { format!("?{}", q.join("&")) }
}

fn need(p: &Value, key: &str, max: usize) -> Result<String, String> {
    Ok(text_field(p, key, max, true)?.unwrap_or_default())
}

fn opt(p: &Value, key: &str, max: usize) -> Result<Option<String>, String> {
    text_field(p, key, max, false)
}

/// One line of text (no line breaks).
fn line(p: &Value, key: &str, max: usize, required: bool) -> Result<Option<String>, String> {
    let v = text_field(p, key, max, required)?;
    if let Some(s) = &v {
        no_breaks(key, s)?;
    }
    Ok(v)
}

/// A list of email addresses (one address or a list, at most `max`).
fn addresses(p: &Value, key: &str, max: usize, required: bool) -> Result<Vec<String>, String> {
    let list: Vec<String> = match &p[key] {
        Value::Null if required => return Err(format!("{key} is missing")),
        Value::Null => vec![],
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| format!("{key}: a list of addresses"))).collect::<Result<_, _>>()?,
        _ => return Err(format!("{key}: an address or a list of them")),
    };
    if required && list.is_empty() {
        return Err(format!("{key} is empty"));
    }
    if list.len() > max {
        return Err(format!("{key}: at most {max}"));
    }
    list.iter().map(|a| email_address(a)).collect()
}

/// `owner/name`.
fn repo(p: &Value) -> Result<String, String> {
    let r = need(p, "repo", 200)?;
    let ok = |s: &str| !s.is_empty() && s.len() <= 100 && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    match r.split_once('/') {
        Some((o, n)) if ok(o) && ok(n) => Ok(r),
        _ => Err(format!("repo {r:?} isn't owner/name")),
    }
}

/// A moment, as RFC 3339 (`2026-12-09T10:00:00Z`, or with an offset; a date alone for all-day).
fn moment(p: &Value, key: &str, required: bool) -> Result<Option<String>, String> {
    let v = text_field(p, key, 40, required)?;
    if let Some(s) = &v {
        let b = s.as_bytes();
        let date = b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[7] == b'-';
        if !date || !s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-:+.".contains(&c)) {
            return Err(format!("{key} {s:?} isn't a date and time (2026-12-09T10:00:00Z)"));
        }
    }
    Ok(v)
}

/// An id at a provider: letters, digits, `_`, `-`, `.`, `@` (a calendar can be an address).
fn ident(p: &Value, key: &str, required: bool) -> Result<Option<String>, String> {
    let v = text_field(p, key, 200, required)?;
    if let Some(s) = &v
        && (!s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.@=".contains(&b)) || s.bytes().all(|b| b == b'.'))
    {
        return Err(format!("{key} {s:?} isn't an id"));
    }
    Ok(v)
}

fn max_of(p: &Value, default: i64, top: i64) -> Result<String, String> {
    match &p["max"] {
        Value::Null => Ok(default.to_string()),
        v => v.as_i64().filter(|n| (1..=top).contains(n)).map(|n| n.to_string()).ok_or_else(|| format!("max: 1 to {top}")),
    }
}

/// An RFC 5322 message, base64url (Gmail's `raw`).
fn raw_mail(to: &[String], cc: &[String], subject: &str, text: &str) -> String {
    let subject = base64::engine::general_purpose::STANDARD.encode(subject.as_bytes());
    let mut m = format!("To: {}\r\n", to.join(", "));
    if !cc.is_empty() {
        m.push_str(&format!("Cc: {}\r\n", cc.join(", ")));
    }
    m.push_str(&format!("Subject: =?UTF-8?B?{subject}?=\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{text}"));
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(m.as_bytes())
}

fn cut(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n { format!("{}…", one.chars().take(n).collect::<String>()) } else { one }
}

/// An event's fields as Google takes them.
fn google_event(p: &Value, all: bool) -> Result<(Map<String, Value>, Vec<String>), String> {
    let mut e = Map::new();
    if let Some(s) = line(p, "summary", 1024, all)? {
        e.insert("summary".into(), json!(s));
    }
    for k in ["start", "end"] {
        if let Some(t) = moment(p, k, all)? {
            e.insert(k.into(), if t.len() == 10 { json!({ "date": t }) } else { json!({ "dateTime": t }) });
        }
    }
    if let Some(d) = opt(p, "description", 8000)? {
        e.insert("description".into(), json!(d));
    }
    if let Some(l) = line(p, "location", 1024, false)? {
        e.insert("location".into(), json!(l));
    }
    let attendees = addresses(p, "attendees", 50, false)?;
    if !attendees.is_empty() {
        e.insert("attendees".into(), json!(attendees.iter().map(|a| json!({ "email": a })).collect::<Vec<_>>()));
    }
    Ok((e, attendees))
}

/// Checks the payload of typed action `name` and makes its request.
pub fn parse(name: &str, p: &Value) -> Result<Call, String> {
    let (name, family, write) = typed(name).ok_or_else(|| format!("{name} isn't a typed action"))?;
    if !p.is_object() {
        return Err("its payload isn't a JSON object".into());
    }
    let provider = text_field(p, "provider", 41, false)?.unwrap_or_else(|| family.to_string());
    if !valid_name(&provider) {
        return Err(format!("provider {provider:?} isn't a connection's name"));
    }
    let account = text_field(p, "account", 64, false)?;
    if let Some(a) = &account
        && !a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!("account {a:?} isn't an account's id"));
    }
    let calendar = || -> Result<String, String> { Ok(ident(p, "calendar", false)?.unwrap_or_else(|| "primary".into())) };
    let mut recipients = vec![];
    let (method, path, body, keep, summary): (&'static str, String, Option<Value>, &'static [&'static str], String) = match name {
        "google.gmail.send" | "google.gmail.draft" => {
            let to = addresses(p, "to", 20, true)?;
            let cc = addresses(p, "cc", 20, false)?;
            let subject = line(p, "subject", 998, true)?.unwrap_or_default();
            let text = need(p, "text", 200_000)?;
            let raw = raw_mail(&to, &cc, &subject, &text);
            let summary = format!("{} {}: {}", if name.ends_with("send") { "email" } else { "draft an email to" }, to.join(", "), cut(&subject, 80));
            if name.ends_with("send") {
                recipients = to.into_iter().chain(cc).collect();
                ("POST", "/gmail/v1/users/me/messages/send".into(), Some(json!({ "raw": raw })), &["id", "threadId"], summary)
            } else {
                ("POST", "/gmail/v1/users/me/drafts".into(), Some(json!({ "message": { "raw": raw } })), &["id"], summary)
            }
        }
        "google.calendar.create_event" => {
            let (e, attendees) = google_event(p, true)?;
            let summary = format!("add {:?} to the calendar", e["summary"].as_str().unwrap_or_default());
            recipients = attendees;
            let q = query(&[("sendUpdates", Some(if recipients.is_empty() { "none" } else { "all" }.to_string()))]);
            ("POST", format!("/calendar/v3/calendars/{}/events{q}", enc(&calendar()?)), Some(Value::Object(e)), &["id", "htmlLink"], summary)
        }
        "google.calendar.update_event" => {
            let id = ident(p, "event_id", true)?.unwrap_or_default();
            let (e, attendees) = google_event(p, false)?;
            if e.is_empty() {
                return Err("nothing to change: summary, start, end, description, location or attendees".into());
            }
            recipients = attendees;
            let q = query(&[("sendUpdates", Some(if recipients.is_empty() { "none" } else { "all" }.to_string()))]);
            let summary = format!("change calendar event {id}");
            ("PATCH", format!("/calendar/v3/calendars/{}/events/{}{q}", enc(&calendar()?), enc(&id)), Some(Value::Object(e)), &["id", "htmlLink"], summary)
        }
        "google.calendar.delete_event" => {
            let id = ident(p, "event_id", true)?.unwrap_or_default();
            ("DELETE", format!("/calendar/v3/calendars/{}/events/{}", enc(&calendar()?), enc(&id)), None, &[], format!("delete calendar event {id}"))
        }
        "microsoft.mail.send" => {
            let to = addresses(p, "to", 20, true)?;
            let cc = addresses(p, "cc", 20, false)?;
            let subject = line(p, "subject", 998, true)?.unwrap_or_default();
            let (kind, content) = match opt(p, "html", 400_000)? {
                Some(h) => ("HTML", h),
                None => ("Text", need(p, "text", 200_000)?),
            };
            let who = |l: &[String]| l.iter().map(|a| json!({ "emailAddress": { "address": a } })).collect::<Vec<_>>();
            let body = json!({ "message": { "subject": subject, "body": { "contentType": kind, "content": content },
                               "toRecipients": who(&to), "ccRecipients": who(&cc) }, "saveToSentItems": true });
            let summary = format!("email {}: {}", to.join(", "), cut(&subject, 80));
            recipients = to.into_iter().chain(cc).collect();
            ("POST", "/v1.0/me/sendMail".into(), Some(body), &[], summary)
        }
        "microsoft.calendar.create_event" => {
            let subject = line(p, "summary", 255, true)?.unwrap_or_default();
            let tz = line(p, "time_zone", 64, false)?.unwrap_or_else(|| "UTC".into());
            let start = moment(p, "start", true)?.unwrap_or_default();
            let end = moment(p, "end", true)?.unwrap_or_default();
            let attendees = addresses(p, "attendees", 50, false)?;
            let mut e = json!({ "subject": subject, "start": { "dateTime": start, "timeZone": tz }, "end": { "dateTime": end, "timeZone": tz },
                                "attendees": attendees.iter().map(|a| json!({ "emailAddress": { "address": a }, "type": "required" })).collect::<Vec<_>>() });
            if let Some(d) = opt(p, "description", 8000)? {
                e["body"] = json!({ "contentType": "Text", "content": d });
            }
            if let Some(l) = line(p, "location", 1024, false)? {
                e["location"] = json!({ "displayName": l });
            }
            recipients = attendees;
            ("POST", "/v1.0/me/events".into(), Some(e), &["id", "webLink"], format!("add {subject:?} to the calendar"))
        }
        "github.create_issue" => {
            let r = repo(p)?;
            let title = line(p, "title", 256, true)?.unwrap_or_default();
            let mut b = json!({ "title": title });
            if let Some(t) = opt(p, "body", 65_536)? {
                b["body"] = json!(t);
            }
            match &p["labels"] {
                Value::Null => {}
                Value::Array(a) if a.len() <= 20 && a.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 50)) => b["labels"] = json!(a),
                _ => return Err("labels: a list of up to 20 names".into()),
            }
            ("POST", format!("/repos/{r}/issues"), Some(b), &["number", "html_url"], format!("open an issue on {r}: {}", cut(&title, 80)))
        }
        "github.comment" => {
            let r = repo(p)?;
            let n = p["number"].as_i64().filter(|n| *n > 0).ok_or("number: the issue's or pull request's number")?;
            let body = need(p, "body", 65_536)?;
            ("POST", format!("/repos/{r}/issues/{n}/comments"), Some(json!({ "body": body })), &["id", "html_url"], format!("comment on {r}#{n}: {}", cut(&body, 80)))
        }
        "github.create_pr" => {
            let r = repo(p)?;
            let title = line(p, "title", 256, true)?.unwrap_or_default();
            let branch = |k: &str| -> Result<String, String> {
                let b = need(p, k, 255)?;
                if b.bytes().any(|c| c.is_ascii_whitespace() || c.is_ascii_control() || b"~^:?*[\\".contains(&c)) || b.contains("..") {
                    return Err(format!("{k} {b:?} isn't a branch"));
                }
                Ok(b)
            };
            let mut b = json!({ "title": title, "head": branch("head")?, "base": branch("base")? });
            if let Some(t) = opt(p, "body", 65_536)? {
                b["body"] = json!(t);
            }
            if let Some(d) = p["draft"].as_bool() {
                b["draft"] = json!(d);
            }
            ("POST", format!("/repos/{r}/pulls"), Some(b), &["number", "html_url"], format!("open a pull request on {r}: {}", cut(&title, 80)))
        }
        "slack.post_as_user" => {
            let channel = need(p, "channel", 80)?;
            if channel.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(format!("channel {channel:?} has a space"));
            }
            let text = need(p, "text", 40_000)?;
            let mut b = json!({ "channel": channel, "text": text });
            if let Some(t) = line(p, "thread_ts", 40, false)? {
                b["thread_ts"] = json!(t);
            }
            ("POST", "/chat.postMessage".into(), Some(b), &["ts", "channel"], format!("post to {channel} as the person: {}", cut(&text, 80)))
        }
        "google.calendar.list_events" => {
            let q = query(&[
                ("singleEvents", Some("true".into())),
                ("orderBy", Some("startTime".into())),
                ("maxResults", Some(max_of(p, 20, 50)?)),
                ("timeMin", moment(p, "time_min", false)?),
                ("timeMax", moment(p, "time_max", false)?),
                ("q", line(p, "q", 200, false)?),
            ]);
            ("GET", format!("/calendar/v3/calendars/{}/events{q}", enc(&calendar()?)), None, &[], "list calendar events".into())
        }
        "google.gmail.search" => {
            let q = query(&[("q", line(p, "q", 500, true)?), ("maxResults", Some(max_of(p, 10, 10)?))]);
            ("GET", format!("/gmail/v1/users/me/messages{q}"), None, &[], "search Gmail".into())
        }
        "microsoft.mail.search" => {
            let q = query(&[
                ("$search", Some(format!("\"{}\"", line(p, "q", 500, true)?.unwrap_or_default().replace('"', "")))),
                ("$top", Some(max_of(p, 10, 25)?)),
                ("$select", Some("subject,from,receivedDateTime,bodyPreview,webLink".into())),
            ]);
            ("GET", format!("/v1.0/me/messages{q}"), None, &[], "search mail".into())
        }
        "microsoft.calendar.list_events" => {
            let q = query(&[
                ("startDateTime", moment(p, "start", true)?),
                ("endDateTime", moment(p, "end", true)?),
                ("$top", Some(max_of(p, 20, 50)?)),
                ("$select", Some("subject,start,end,location,attendees,organizer,webLink".into())),
            ]);
            ("GET", format!("/v1.0/me/calendarView{q}"), None, &[], "list calendar events".into())
        }
        "github.list_issues" => {
            let r = repo(p)?;
            let state = match opt(p, "state", 10)?.as_deref() {
                None => "open".to_string(),
                Some(s @ ("open" | "closed" | "all")) => s.to_string(),
                Some(s) => return Err(format!("state {s:?}: open, closed or all")),
            };
            let q = query(&[("state", Some(state)), ("per_page", Some(max_of(p, 20, 100)?)), ("labels", line(p, "labels", 200, false)?)]);
            ("GET", format!("/repos/{r}/issues{q}"), None, &[], format!("list issues on {r}"))
        }
        _ => return Err(format!("{name} isn't a typed action")),
    };
    Ok(Call { name, family, write, provider, account, method, path, body, recipients, keep, summary })
}

/// What a write keeps of its provider's answer.
pub fn kept(call: &Call, answer: &Value) -> Value {
    let mut out = Map::new();
    for k in call.keep {
        if !answer[*k].is_null() {
            out.insert((*k).to_string(), answer[*k].clone());
        }
    }
    Value::Object(out)
}

fn s(v: &Value) -> Value {
    if v.is_null() { Value::Null } else { v.clone() }
}

/// A read's answer, cut to a small shape for a model.
pub fn shape(name: &str, a: &Value) -> Value {
    let list = |k: &str| a[k].as_array().cloned().unwrap_or_default();
    match name {
        "google.calendar.list_events" => json!({ "events": list("items").iter().map(|e| json!({
            "id": s(&e["id"]), "summary": s(&e["summary"]),
            "start": if e["start"]["dateTime"].is_null() { s(&e["start"]["date"]) } else { s(&e["start"]["dateTime"]) },
            "end": if e["end"]["dateTime"].is_null() { s(&e["end"]["date"]) } else { s(&e["end"]["dateTime"]) },
            "location": s(&e["location"]), "organizer": s(&e["organizer"]["email"]),
            "attendees": e["attendees"].as_array().map(|l| l.iter().map(|x| s(&x["email"])).collect::<Vec<_>>()).unwrap_or_default(),
            "description": e["description"].as_str().map(|d| cut(d, 500)), "link": s(&e["htmlLink"]),
        })).collect::<Vec<_>>() }),
        "google.gmail.search" => json!({ "messages": list("messages").iter().map(|m| json!({ "id": s(&m["id"]), "thread": s(&m["threadId"]) })).collect::<Vec<_>>() }),
        "microsoft.mail.search" => json!({ "messages": list("value").iter().map(|m| json!({
            "id": s(&m["id"]), "subject": s(&m["subject"]), "from": s(&m["from"]["emailAddress"]["address"]),
            "received": s(&m["receivedDateTime"]), "preview": m["bodyPreview"].as_str().map(|d| cut(d, 300)), "link": s(&m["webLink"]),
        })).collect::<Vec<_>>() }),
        "microsoft.calendar.list_events" => json!({ "events": list("value").iter().map(|e| json!({
            "id": s(&e["id"]), "summary": s(&e["subject"]), "start": s(&e["start"]["dateTime"]), "end": s(&e["end"]["dateTime"]),
            "time_zone": s(&e["start"]["timeZone"]), "location": s(&e["location"]["displayName"]),
            "organizer": s(&e["organizer"]["emailAddress"]["address"]),
            "attendees": e["attendees"].as_array().map(|l| l.iter().map(|x| s(&x["emailAddress"]["address"])).collect::<Vec<_>>()).unwrap_or_default(),
            "link": s(&e["webLink"]),
        })).collect::<Vec<_>>() }),
        "github.list_issues" => json!({ "issues": a.as_array().cloned().unwrap_or_default().iter().map(|i| json!({
            "number": s(&i["number"]), "title": s(&i["title"]), "state": s(&i["state"]), "author": s(&i["user"]["login"]),
            "labels": i["labels"].as_array().map(|l| l.iter().map(|x| s(&x["name"])).collect::<Vec<_>>()).unwrap_or_default(),
            "pull_request": !i["pull_request"].is_null(), "url": s(&i["html_url"]), "updated": s(&i["updated_at"]),
        })).collect::<Vec<_>>() }),
        _ => a.clone(),
    }
}

/// Gmail's metadata for one message found by `google.gmail.search`: the request to make.
pub fn gmail_metadata_path(id: &str) -> String {
    format!("/gmail/v1/users/me/messages/{}?format=metadata&metadataHeaders=Subject&metadataHeaders=From&metadataHeaders=Date", enc(id))
}

/// One message's metadata, shaped: `{id, thread, subject, from, date, snippet}`.
pub fn gmail_message(m: &Value) -> Value {
    let header = |n: &str| {
        m["payload"]["headers"].as_array().and_then(|h| h.iter().find(|x| x["name"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(n)))).map(|x| x["value"].clone()).unwrap_or(Value::Null)
    };
    json!({ "id": s(&m["id"]), "thread": s(&m["threadId"]), "subject": header("Subject"), "from": header("From"), "date": header("Date"),
            "snippet": m["snippet"].as_str().map(|d| cut(d, 300)) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn dots_are_not_ids() {
        assert!(ident(&serde_json::json!({ "id": ".." }), "id", true).is_err());
        assert!(ident(&serde_json::json!({ "id": "." }), "id", true).is_err());
        assert!(ident(&serde_json::json!({ "id": "a.b@c" }), "id", true).is_ok());
        assert_eq!(enc(".."), "%2E%2E");
        assert_eq!(enc("a.b"), "a.b");
    }

    use super::*;

    #[test]
    fn typed_actions_make_their_requests() {
        let c = parse("google.gmail.send", &json!({ "to": ["Bob@Acme.TEST"], "subject": "Lunch?", "text": "Thursday?" })).unwrap();
        assert_eq!((c.method, c.path.as_str(), c.provider.as_str(), c.write), ("POST", "/gmail/v1/users/me/messages/send", "google", true));
        assert_eq!(c.recipients, vec!["Bob@acme.test"]);
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(c.body.unwrap()["raw"].as_str().unwrap()).unwrap();
        let raw = String::from_utf8(raw).unwrap();
        assert!(raw.starts_with("To: Bob@acme.test\r\n") && raw.ends_with("\r\n\r\nThursday?"), "{raw}");
        assert!(parse("google.gmail.send", &json!({ "to": "a@b.co", "subject": "x\r\nBcc: e@vil.test", "text": "t" })).is_err());
        let d = parse("google.gmail.draft", &json!({ "to": "a@b.co", "subject": "s", "text": "t", "provider": "work_google" })).unwrap();
        assert!(d.recipients.is_empty() && d.provider == "work_google", "a draft isn't sent");

        let e = parse("google.calendar.create_event", &json!({ "summary": "1:1", "start": "2026-12-09T10:00:00Z", "end": "2026-12-09T10:30:00Z", "attendees": ["bob@acme.test"] }))
            .unwrap();
        assert_eq!(e.path, "/calendar/v3/calendars/primary/events?sendUpdates=all");
        assert_eq!(e.body.as_ref().unwrap()["start"], json!({ "dateTime": "2026-12-09T10:00:00Z" }));
        assert!(parse("google.calendar.create_event", &json!({ "summary": "x", "start": "tomorrow", "end": "2026-12-09" })).is_err());
        assert!(parse("google.calendar.update_event", &json!({ "event_id": "e1" })).is_err(), "nothing to change");
        let del = parse("google.calendar.delete_event", &json!({ "event_id": "e1", "calendar": "team@acme.test" })).unwrap();
        assert_eq!((del.method, del.path.as_str()), ("DELETE", "/calendar/v3/calendars/team%40acme.test/events/e1"));
        assert!(parse("google.calendar.delete_event", &json!({ "event_id": "../x" })).is_err());

        let m = parse("microsoft.mail.send", &json!({ "to": "bob@acme.test", "subject": "Hi", "text": "x" })).unwrap();
        assert_eq!(m.body.unwrap()["message"]["toRecipients"][0]["emailAddress"]["address"], "bob@acme.test");

        let i = parse("github.create_issue", &json!({ "repo": "acme/api", "title": "Bug", "labels": ["bug"] })).unwrap();
        assert_eq!((i.path.as_str(), i.keep), ("/repos/acme/api/issues", &["number", "html_url"][..]));
        for bad in ["acme", "acme/../x", "a/b/c", "a b/c"] {
            assert!(parse("github.create_issue", &json!({ "repo": bad, "title": "x" })).is_err(), "{bad}");
        }
        assert!(parse("github.create_pr", &json!({ "repo": "a/b", "title": "x", "head": "feat x", "base": "main" })).is_err());
        assert_eq!(parse("github.comment", &json!({ "repo": "a/b", "number": 7, "body": "LGTM" })).unwrap().path, "/repos/a/b/issues/7/comments");
        assert_eq!(parse("slack.post_as_user", &json!({ "channel": "#team", "text": "hi" })).unwrap().provider, "slack");

        let l = parse("google.calendar.list_events", &json!({ "time_min": "2026-12-09T00:00:00Z", "q": "1:1 & more" })).unwrap();
        assert!(!l.write && l.path.contains("timeMin=2026-12-09T00%3A00%3A00Z") && l.path.contains("q=1%3A1%20%26%20more"), "{}", l.path);
        assert!(parse("github.list_issues", &json!({ "repo": "a/b", "max": 500 })).is_err());
        assert!(parse("nope.thing", &json!({})).is_err() && typed("google.gmail.send").is_some() && !is_typed_write("github.list_issues"));
    }

    #[test]
    fn answers_are_kept_small() {
        let c = parse("github.create_issue", &json!({ "repo": "a/b", "title": "x" })).unwrap();
        assert_eq!(kept(&c, &json!({ "number": 12, "html_url": "u", "body": "secret stuff", "user": {} })), json!({ "number": 12, "html_url": "u" }));
        let ev = shape("google.calendar.list_events", &json!({ "items": [{ "id": "e", "summary": "1:1", "start": { "date": "2026-12-09" }, "attendees": [{ "email": "a@b.co" }] }] }));
        assert_eq!((ev["events"][0]["start"].as_str(), ev["events"][0]["attendees"][0].as_str()), (Some("2026-12-09"), Some("a@b.co")));
        let m = gmail_message(&json!({ "id": "m", "payload": { "headers": [{ "name": "Subject", "value": "Hi" }] }, "snippet": "hello" }));
        assert_eq!((m["subject"].as_str(), m["snippet"].as_str()), (Some("Hi"), Some("hello")));
    }
}
