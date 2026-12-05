//! The social sign-in providers, as data: where each sends people to sign in, where the code is traded for a token,
//! where the person's profile is read, and which fields of it are the account's id, address, name and picture.
//! Adding a provider is adding a row here (and its settings in `fb_core::config::Auth`).

use fb_core::config::Provider;
use serde_json::Value;

/// How the provider says whether the address is verified.
#[derive(Clone, Copy)]
pub enum Verified {
    /// A field that is `true` (or `"true"`, or 1).
    Field(&'static str),
    /// Two fields that must both be true (Kakao).
    Both(&'static str, &'static str),
    /// The provider only gives out verified addresses.
    Always,
    /// It doesn't say: the address counts as unverified.
    Never,
}

/// Where the profile comes from.
#[derive(Clone, Copy, PartialEq)]
pub enum Source {
    /// `GET` the profile endpoint with the access token.
    Profile,
    /// The token answer itself (at this path in it).
    Token(&'static str),
    /// The ID token in the token answer, checked against the provider's keys.
    IdToken,
}

/// Something a provider needs beyond the usual.
#[derive(Clone, Copy, PartialEq)]
pub enum Extra {
    None,
    /// GitHub: the verified primary address from `/user/emails` (the API base is `api`).
    GithubEmails,
    /// Bitbucket: the confirmed primary address from `/2.0/user/emails`.
    BitbucketEmails,
    /// Discord: the picture is made from the user id and avatar hash.
    DiscordAvatar,
}

#[derive(Clone, Copy)]
pub struct Spec {
    pub id: &'static str,
    pub label: &'static str,
    /// Endpoints; `{url}` is the provider's own address (`url` setting, or `base`).
    pub auth: &'static str,
    pub token: &'static str,
    pub profile: &'static str,
    pub base: &'static str,
    pub scopes: &'static str,
    /// Sends a PKCE challenge (S256) with the sign-in, and the verifier with the code.
    pub pkce: bool,
    /// The client authenticates with HTTP Basic at the token endpoint (else the id and secret are in the form).
    pub basic: bool,
    /// The token endpoint takes JSON (Notion).
    pub json_token: bool,
    pub from: Source,
    /// Paths into the profile (`a.b.0.c`); the first that has a value wins.
    pub id_at: &'static [&'static str],
    pub email_at: &'static [&'static str],
    pub verified: Verified,
    pub name_at: &'static [&'static str],
    pub avatar_at: &'static [&'static str],
    pub extra: Extra,
    /// Headers on the profile request (Notion's API version).
    pub headers: &'static [(&'static str, &'static str)],
    /// The profile request also carries the client id in this header (Twitch).
    pub client_id_header: Option<&'static str>,
    /// More parameters on the sign-in URL.
    pub params: &'static [(&'static str, &'static str)],
    /// Apple: the client secret is made from a key, and the answer comes back as a form post.
    pub apple: bool,
    /// Where the ID token's keys are and who issues it (`Source::IdToken`).
    pub jwks: &'static str,
    pub issuer: &'static str,
}

const BASE: Spec = Spec {
    id: "",
    label: "",
    auth: "",
    token: "",
    profile: "",
    base: "",
    scopes: "",
    pkce: true,
    basic: false,
    json_token: false,
    from: Source::Profile,
    id_at: &["id"],
    email_at: &["email"],
    verified: Verified::Never,
    name_at: &["name"],
    avatar_at: &[],
    extra: Extra::None,
    headers: &[],
    client_id_header: None,
    params: &[],
    apple: false,
    jwks: "",
    issuer: "",
};

pub const SPECS: &[Spec] = &[
    Spec {
        id: "google",
        label: "Google",
        auth: "https://accounts.google.com/o/oauth2/v2/auth",
        token: "https://oauth2.googleapis.com/token",
        profile: "https://openidconnect.googleapis.com/v1/userinfo",
        scopes: "openid email profile",
        id_at: &["sub"],
        verified: Verified::Field("email_verified"),
        avatar_at: &["picture"],
        params: &[("prompt", "select_account")],
        ..BASE
    },
    Spec {
        id: "github",
        label: "GitHub",
        auth: "https://github.com/login/oauth/authorize",
        token: "https://github.com/login/oauth/access_token",
        profile: "https://api.github.com",
        scopes: "read:user user:email",
        name_at: &["name", "login"],
        avatar_at: &["avatar_url"],
        extra: Extra::GithubEmails,
        ..BASE
    },
    Spec {
        id: "apple",
        label: "Apple",
        auth: "https://appleid.apple.com/auth/authorize",
        token: "https://appleid.apple.com/auth/token",
        scopes: "name email",
        pkce: false,
        from: Source::IdToken,
        id_at: &["sub"],
        verified: Verified::Field("email_verified"),
        params: &[("response_mode", "form_post")],
        apple: true,
        jwks: "https://appleid.apple.com/auth/keys",
        issuer: "https://appleid.apple.com",
        ..BASE
    },
    Spec {
        id: "azure",
        label: "Microsoft",
        auth: "{url}/oauth2/v2.0/authorize",
        token: "{url}/oauth2/v2.0/token",
        profile: "https://graph.microsoft.com/oidc/userinfo",
        base: "https://login.microsoftonline.com/common",
        scopes: "openid email profile",
        id_at: &["sub"],
        verified: Verified::Field("email_verified"),
        avatar_at: &["picture"],
        ..BASE
    },
    Spec {
        id: "gitlab",
        label: "GitLab",
        auth: "{url}/oauth/authorize",
        token: "{url}/oauth/token",
        profile: "{url}/api/v4/user",
        base: "https://gitlab.com",
        scopes: "read_user",
        verified: Verified::Field("confirmed_at"),
        name_at: &["name", "username"],
        avatar_at: &["avatar_url"],
        ..BASE
    },
    Spec {
        id: "bitbucket",
        label: "Bitbucket",
        auth: "https://bitbucket.org/site/oauth2/authorize",
        token: "https://bitbucket.org/site/oauth2/access_token",
        profile: "https://api.bitbucket.org/2.0",
        scopes: "account email",
        basic: true,
        id_at: &["uuid", "account_id"],
        email_at: &[],
        name_at: &["display_name", "username"],
        avatar_at: &["links.avatar.href"],
        extra: Extra::BitbucketEmails,
        ..BASE
    },
    Spec {
        id: "discord",
        label: "Discord",
        auth: "https://discord.com/api/oauth2/authorize",
        token: "https://discord.com/api/oauth2/token",
        profile: "https://discord.com/api/users/@me",
        scopes: "identify email",
        verified: Verified::Field("verified"),
        name_at: &["global_name", "username"],
        extra: Extra::DiscordAvatar,
        ..BASE
    },
    Spec {
        id: "facebook",
        label: "Facebook",
        auth: "https://www.facebook.com/v19.0/dialog/oauth",
        token: "https://graph.facebook.com/v19.0/oauth/access_token",
        profile: "https://graph.facebook.com/v19.0/me?fields=id,name,email,picture",
        scopes: "email public_profile",
        verified: Verified::Always,
        avatar_at: &["picture.data.url"],
        ..BASE
    },
    Spec {
        id: "twitter",
        label: "X (Twitter)",
        auth: "https://twitter.com/i/oauth2/authorize",
        token: "https://api.twitter.com/2/oauth2/token",
        profile: "https://api.twitter.com/2/users/me?user.fields=profile_image_url,confirmed_email",
        scopes: "users.read tweet.read users.email",
        basic: true,
        id_at: &["data.id"],
        email_at: &["data.confirmed_email"],
        verified: Verified::Always,
        name_at: &["data.name", "data.username"],
        avatar_at: &["data.profile_image_url"],
        ..BASE
    },
    Spec {
        id: "slack",
        label: "Slack",
        auth: "https://slack.com/openid/connect/authorize",
        token: "https://slack.com/api/openid.connect.token",
        profile: "https://slack.com/api/openid.connect.userInfo",
        scopes: "openid email profile",
        pkce: false,
        id_at: &["sub", "https://slack.com/user_id"],
        verified: Verified::Field("email_verified"),
        avatar_at: &["picture"],
        ..BASE
    },
    Spec {
        id: "spotify",
        label: "Spotify",
        auth: "https://accounts.spotify.com/authorize",
        token: "https://accounts.spotify.com/api/token",
        profile: "https://api.spotify.com/v1/me",
        scopes: "user-read-email user-read-private",
        name_at: &["display_name"],
        avatar_at: &["images.0.url"],
        ..BASE
    },
    Spec {
        id: "twitch",
        label: "Twitch",
        auth: "https://id.twitch.tv/oauth2/authorize",
        token: "https://id.twitch.tv/oauth2/token",
        profile: "https://api.twitch.tv/helix/users",
        scopes: "user:read:email",
        pkce: false,
        id_at: &["data.0.id"],
        email_at: &["data.0.email"],
        verified: Verified::Always,
        name_at: &["data.0.display_name", "data.0.login"],
        avatar_at: &["data.0.profile_image_url"],
        client_id_header: Some("Client-Id"),
        ..BASE
    },
    Spec {
        id: "linkedin",
        label: "LinkedIn",
        auth: "https://www.linkedin.com/oauth/v2/authorization",
        token: "https://www.linkedin.com/oauth/v2/accessToken",
        profile: "https://api.linkedin.com/v2/userinfo",
        scopes: "openid profile email",
        pkce: false,
        id_at: &["sub"],
        verified: Verified::Field("email_verified"),
        avatar_at: &["picture"],
        ..BASE
    },
    Spec {
        id: "notion",
        label: "Notion",
        auth: "https://api.notion.com/v1/oauth/authorize",
        token: "https://api.notion.com/v1/oauth/token",
        pkce: false,
        basic: true,
        json_token: true,
        from: Source::Token("owner.user"),
        email_at: &["person.email"],
        verified: Verified::Always,
        avatar_at: &["avatar_url"],
        params: &[("owner", "user")],
        ..BASE
    },
    Spec {
        id: "zoom",
        label: "Zoom",
        auth: "https://zoom.us/oauth/authorize",
        token: "https://zoom.us/oauth/token",
        profile: "https://api.zoom.us/v2/users/me",
        basic: true,
        verified: Verified::Field("verified"),
        name_at: &["display_name", "first_name"],
        avatar_at: &["pic_url"],
        ..BASE
    },
    Spec {
        id: "keycloak",
        label: "Keycloak",
        auth: "{url}/protocol/openid-connect/auth",
        token: "{url}/protocol/openid-connect/token",
        profile: "{url}/protocol/openid-connect/userinfo",
        scopes: "openid email profile",
        id_at: &["sub"],
        verified: Verified::Field("email_verified"),
        name_at: &["name", "preferred_username"],
        avatar_at: &["picture"],
        ..BASE
    },
    Spec {
        id: "workos",
        label: "WorkOS",
        auth: "{url}/sso/authorize",
        token: "{url}/sso/token",
        base: "https://api.workos.com",
        pkce: false,
        from: Source::Token("profile"),
        verified: Verified::Always,
        name_at: &["first_name"],
        ..BASE
    },
    Spec {
        id: "figma",
        label: "Figma",
        auth: "https://www.figma.com/oauth",
        token: "https://api.figma.com/v1/oauth/token",
        profile: "https://api.figma.com/v1/me",
        scopes: "current_user:read",
        basic: true,
        verified: Verified::Always,
        name_at: &["handle"],
        avatar_at: &["img_url"],
        ..BASE
    },
    Spec {
        id: "kakao",
        label: "Kakao",
        auth: "https://kauth.kakao.com/oauth/authorize",
        token: "https://kauth.kakao.com/oauth/token",
        profile: "https://kapi.kakao.com/v2/user/me",
        scopes: "account_email profile_image profile_nickname",
        email_at: &["kakao_account.email"],
        verified: Verified::Both("kakao_account.is_email_verified", "kakao_account.is_email_valid"),
        name_at: &["kakao_account.profile.nickname", "properties.nickname"],
        avatar_at: &["kakao_account.profile.profile_image_url", "properties.profile_image"],
        ..BASE
    },
];

pub fn spec(id: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.id == id)
}

/// Every provider's id, in the order the dashboard lists them.
pub fn ids() -> impl Iterator<Item = &'static str> {
    SPECS.iter().map(|s| s.id)
}

/// Whether a provider is set up: a client id, and a secret (Apple: or the key to make one), and its own address
/// where it has one per customer and no default.
pub fn ready(sp: &Spec, s: &Provider) -> bool {
    if s.client_id.trim().is_empty() {
        return false;
    }
    let secret = !s.client_secret.is_empty()
        || (sp.apple && !s.team_id.trim().is_empty() && !s.key_id.trim().is_empty() && !s.private_key.is_empty());
    let url = !sp.auth.contains("{url}") || !sp.base.is_empty() || s.url.as_deref().is_some_and(|u| !u.trim().is_empty());
    secret && url
}

/// An endpoint with the provider's address filled in.
pub fn fill(pattern: &str, sp: &Spec, s: &Provider) -> String {
    let base = s.url.as_deref().map(str::trim).filter(|u| !u.is_empty()).unwrap_or(sp.base).trim_end_matches('/');
    pattern.replace("{url}", base)
}

pub struct Urls {
    pub auth: String,
    pub token: String,
    pub profile: String,
}

/// The endpoints in force: the settings' overrides, else the provider's.
pub fn urls(sp: &Spec, s: &Provider) -> Urls {
    Urls {
        auth: s.auth_url.clone().unwrap_or_else(|| fill(sp.auth, sp, s)),
        token: s.token_url.clone().unwrap_or_else(|| fill(sp.token, sp, s)),
        profile: s.api_url.clone().unwrap_or_else(|| fill(sp.profile, sp, s)).trim_end_matches('/').to_string(),
    }
}

/// The value at `path` (`a.b.0.c`).
pub fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for p in path.split('.') {
        cur = match cur {
            Value::Object(m) => m.get(p)?,
            Value::Array(a) => a.get(p.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    (!cur.is_null()).then_some(cur)
}

/// The first of `paths` that has a text (a number is written out).
pub fn text(v: &Value, paths: &[&str]) -> Option<String> {
    paths.iter().find_map(|p| match at(v, p)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || (!s.is_empty() && s != "false" && s != "0"),
        Some(Value::Number(n)) => n.as_i64().is_some_and(|n| n != 0),
        _ => false,
    }
}

/// Whether the profile says the address is verified.
pub fn verified(sp: &Spec, v: &Value) -> bool {
    match sp.verified {
        Verified::Field(f) => truthy(at(v, f)),
        Verified::Both(a, b) => truthy(at(v, a)) && truthy(at(v, b)),
        Verified::Always => true,
        Verified::Never => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_provider_is_complete() {
        let mut seen = std::collections::BTreeSet::new();
        for s in SPECS {
            assert!(seen.insert(s.id), "{} twice", s.id);
            assert!(!s.auth.is_empty() && !s.token.is_empty(), "{}", s.id);
            assert!(s.from != Source::Profile || !s.profile.is_empty(), "{} reads a profile from nowhere", s.id);
            assert!(s.from != Source::IdToken || (!s.jwks.is_empty() && !s.issuer.is_empty()), "{}", s.id);
            assert!(!s.id_at.is_empty(), "{}", s.id);
            let cfg = fb_core::AuthConfig::default();
            assert!(cfg.provider(s.id).is_some(), "{} has settings", s.id);
        }
        for p in fb_core::config::MORE_PROVIDERS {
            assert!(spec(p).is_some(), "{p} has a spec");
        }
        assert_eq!(SPECS.len(), 2 + fb_core::config::MORE_PROVIDERS.len());
    }

    #[test]
    fn readiness_and_urls() {
        let kc = spec("keycloak").unwrap();
        let mut s = Provider { client_id: "id".into(), client_secret: fb_core::Secret("s".into()), ..Default::default() };
        assert!(!ready(kc, &s), "Keycloak needs its realm's address");
        s.url = Some("https://kc.test/realms/r/".into());
        assert!(ready(kc, &s));
        assert_eq!(urls(kc, &s).token, "https://kc.test/realms/r/protocol/openid-connect/token");
        let az = spec("azure").unwrap();
        let a = Provider { client_id: "id".into(), client_secret: fb_core::Secret("s".into()), ..Default::default() };
        assert_eq!(urls(az, &a).auth, "https://login.microsoftonline.com/common/oauth2/v2.0/authorize");
        let apple = spec("apple").unwrap();
        let mut p = Provider { client_id: "com.x".into(), ..Default::default() };
        assert!(!ready(apple, &p));
        p.team_id = "T".into();
        p.key_id = "K".into();
        p.private_key = fb_core::Secret("pem".into());
        assert!(ready(apple, &p), "a key in place of a secret");
    }

    #[test]
    fn reading_profiles() {
        let v = json!({"data": [{"id": 42, "email": "a@x.test"}], "kakao_account": {"is_email_verified": true, "is_email_valid": "true"}});
        assert_eq!(text(&v, &["nope", "data.0.id"]).as_deref(), Some("42"));
        assert_eq!(text(&v, &["data.0.email"]).as_deref(), Some("a@x.test"));
        assert!(verified(spec("kakao").unwrap(), &v));
        assert!(!verified(spec("discord").unwrap(), &v));
        assert!(verified(spec("gitlab").unwrap(), &json!({"confirmed_at": "2020-01-01T00:00:00Z"})));
        assert!(!verified(spec("gitlab").unwrap(), &json!({"confirmed_at": null})));
    }
}
