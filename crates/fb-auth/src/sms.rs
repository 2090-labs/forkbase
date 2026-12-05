//! Text messages, through the SMS provider in `auth.phone.provider`: Twilio (Messages API), Twilio Verify (which
//! makes and checks the code itself), MessageBird, Vonage; or `log` (the server's log: development only). Credentials
//! are settings (secrets sealed when set from the dashboard); `api_url` points a provider at a stand-in for tests.

use crate::error::{Fail, Res};
use fb_core::config::Phone;
use serde_json::Value;

fn base(p: &Phone, default: &str) -> String {
    p.api_url.as_deref().map(str::trim).filter(|u| !u.is_empty()).unwrap_or(default).trim_end_matches('/').to_string()
}

fn missing(what: &str) -> Fail {
    Fail::new(axum::http::StatusCode::SERVICE_UNAVAILABLE, "sms_off", format!("texting is not set up on this server: {what}"))
}

/// Whether the settings can send texts, and if not, what is missing.
pub fn check(p: &Phone) -> Result<(), String> {
    let need = |ok: bool, what: &str| if ok { Ok(()) } else { Err(format!("auth.phone.{what} is not set")) };
    match p.provider.as_str() {
        "log" => Ok(()),
        "twilio" => {
            need(!p.twilio_account_sid.trim().is_empty(), "twilio_account_sid")?;
            need(!p.twilio_auth_token.is_empty(), "twilio_auth_token")?;
            need(!p.twilio_message_service_sid.trim().is_empty(), "twilio_message_service_sid")
        }
        "twilio_verify" => {
            need(!p.twilio_account_sid.trim().is_empty(), "twilio_account_sid")?;
            need(!p.twilio_auth_token.is_empty(), "twilio_auth_token")?;
            need(!p.twilio_verify_service_sid.trim().is_empty(), "twilio_verify_service_sid")
        }
        "messagebird" => {
            need(!p.messagebird_access_key.is_empty(), "messagebird_access_key")?;
            need(!p.messagebird_originator.trim().is_empty(), "messagebird_originator")
        }
        "vonage" => {
            need(!p.vonage_api_key.trim().is_empty(), "vonage_api_key")?;
            need(!p.vonage_api_secret.is_empty(), "vonage_api_secret")?;
            need(!p.vonage_from.trim().is_empty(), "vonage_from")
        }
        o => Err(format!("auth.phone.provider {o:?} is not one this server knows")),
    }
}

/// Whether the provider makes and checks codes itself.
pub fn keeps_codes(p: &Phone) -> bool {
    p.provider == "twilio_verify"
}

/// The text for `code`.
pub fn body(p: &Phone, code: &str) -> String {
    let t = if p.template.trim().is_empty() { "Your code is {{ .Code }}" } else { p.template.as_str() };
    t.replace("{{ .Code }}", code).replace("{{.Code}}", code)
}

async fn answer(what: &str, r: reqwest::Result<reqwest::Response>) -> Res<Value> {
    let r = r.map_err(|_| Fail::upstream(format!("{what} didn't answer: the text was not sent")))?;
    let status = r.status();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = v["message"].as_str().or(v["error_text"].as_str()).or(v["errors"][0]["description"].as_str()).unwrap_or("");
        tracing::warn!(status = status.as_u16(), "{what} refused a text: {msg}");
        return Err(Fail::upstream(format!("{what} refused the text ({}){}", status.as_u16(), if msg.is_empty() { String::new() } else { format!(": {msg}") })));
    }
    Ok(v)
}

/// Sends `code` to `phone` (digits) over `channel` (`sms`, or `whatsapp` with Twilio). With Twilio Verify the
/// provider makes the code and `code` is not used. The provider's message id, when it gives one.
pub async fn send(http: &reqwest::Client, p: &Phone, phone: &str, code: &str, channel: &str) -> Res<Option<String>> {
    check(p).map_err(|e| missing(&e))?;
    let to = format!("+{phone}");
    let text = body(p, code);
    match p.provider.as_str() {
        "log" => {
            tracing::info!(to = %to, "text (auth.phone.provider = log): {text}");
            Ok(None)
        }
        "twilio" => {
            let sid = p.twilio_account_sid.trim();
            let url = format!("{}/2010-04-01/Accounts/{sid}/Messages.json", base(p, "https://api.twilio.com"));
            let from = p.twilio_message_service_sid.trim();
            let wa = channel == "whatsapp";
            let to = if wa { format!("whatsapp:{to}") } else { to };
            let mut form: Vec<(&str, String)> = vec![("To", to), ("Body", text)];
            if from.starts_with("MG") {
                form.push(("MessagingServiceSid", from.to_string()));
            } else {
                form.push(("From", if wa { format!("whatsapp:{from}") } else { from.to_string() }));
            }
            let r = http.post(&url).basic_auth(sid, Some(p.twilio_auth_token.as_str())).form(&form).send().await;
            let v = answer("Twilio", r).await?;
            Ok(v["sid"].as_str().map(String::from))
        }
        "twilio_verify" => {
            let url = format!("{}/v2/Services/{}/Verifications", base(p, "https://verify.twilio.com"), p.twilio_verify_service_sid.trim());
            let ch = if channel == "whatsapp" { "whatsapp" } else { "sms" };
            let r = http
                .post(&url)
                .basic_auth(p.twilio_account_sid.trim(), Some(p.twilio_auth_token.as_str()))
                .form(&[("To", to.as_str()), ("Channel", ch)])
                .send()
                .await;
            let v = answer("Twilio Verify", r).await?;
            Ok(v["sid"].as_str().map(String::from))
        }
        "messagebird" => {
            let url = format!("{}/messages", base(p, "https://rest.messagebird.com"));
            let r = http
                .post(&url)
                .header("authorization", format!("AccessKey {}", p.messagebird_access_key.as_str()))
                .json(&serde_json::json!({"recipients": [phone], "originator": p.messagebird_originator.trim(), "body": text}))
                .send()
                .await;
            let v = answer("MessageBird", r).await?;
            Ok(v["id"].as_str().map(String::from))
        }
        "vonage" => {
            let url = format!("{}/sms/json", base(p, "https://rest.nexmo.com"));
            let r = http
                .post(&url)
                .form(&[
                    ("api_key", p.vonage_api_key.trim()),
                    ("api_secret", p.vonage_api_secret.as_str()),
                    ("from", p.vonage_from.trim()),
                    ("to", phone),
                    ("text", text.as_str()),
                ])
                .send()
                .await;
            let v = answer("Vonage", r).await?;
            // Vonage answers 200 with a status per message: "0" is sent
            let m = &v["messages"][0];
            if m["status"].as_str() != Some("0") {
                let why = m["error-text"].as_str().unwrap_or("no status");
                tracing::warn!("Vonage refused a text: {why}");
                return Err(Fail::upstream(format!("Vonage refused the text: {why}")));
            }
            Ok(m["message-id"].as_str().map(String::from))
        }
        o => Err(missing(&format!("the provider {o:?}"))),
    }
}

/// Twilio Verify: whether `code` is the one it sent to `phone`.
pub async fn verify_check(http: &reqwest::Client, p: &Phone, phone: &str, code: &str) -> Res<bool> {
    let url = format!("{}/v2/Services/{}/VerificationCheck", base(p, "https://verify.twilio.com"), p.twilio_verify_service_sid.trim());
    let r = http
        .post(&url)
        .basic_auth(p.twilio_account_sid.trim(), Some(p.twilio_auth_token.as_str()))
        .form(&[("To", format!("+{phone}").as_str()), ("Code", code)])
        .send()
        .await
        .map_err(|_| Fail::upstream("Twilio Verify didn't answer: try again"))?;
    // a wrong, expired or used code is a 404 or a status other than approved
    if r.status().as_u16() == 404 {
        return Ok(false);
    }
    let v = answer("Twilio Verify", Ok(r)).await?;
    Ok(v["status"].as_str() == Some("approved"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_text() {
        let mut p = Phone::default();
        assert!(check(&p).is_ok(), "log needs nothing");
        p.provider = "twilio".into();
        assert!(check(&p).unwrap_err().contains("twilio_account_sid"));
        p.twilio_account_sid = "AC1".into();
        p.twilio_auth_token = fb_core::Secret("t".into());
        p.twilio_message_service_sid = "MG1".into();
        assert!(check(&p).is_ok());
        p.provider = "vonage".into();
        assert!(check(&p).is_err());
        assert_eq!(body(&p, "123456"), "Your code is 123456");
        p.template = "Code: {{.Code}}".into();
        assert_eq!(body(&p, "1"), "Code: 1");
    }
}
