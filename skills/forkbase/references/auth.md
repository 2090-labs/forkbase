<!-- Generated from docs/auth.md by docs/build-llms.sh: edit that file, not this one. -->

# Auth

`/auth/v1` signs in your app's people: email and password, emailed sign-in links and six-digit codes, Google and
GitHub, anonymous users, and a second factor from an authenticator app. It speaks the API supabase-js uses, so
`supabase.auth.signUp`, `signInWithPassword`, `signInWithOtp`, `signInWithOAuth`, `signInAnonymously`, `getUser`,
`signOut` and `supabase.auth.mfa.*` work against Forkbase.

## Keys and tokens

Every request carries an API key in the `apikey` header:

- `anon` from browsers and phone apps,
- `service_role` from your servers only.

A signed-in person's app also sends `Authorization: Bearer <access token>`. Access tokens are JWTs signed with
EdDSA. Check them offline against `GET /auth/v1/.well-known/jwks.json`. They live `auth.access_ttl_s` (an hour).

Refresh tokens rotate on every use. A spent refresh token presented again ends its whole session: someone copied it.

### Session lifetime

Each sign-in is a session. How long one lasts is up to you (Supabase's defaults):

| Setting | Default | |
|---|---|---|
| `auth.access_ttl_s` | `3600` | how long an access token (the JWT) lives, 60 seconds to 7 days. The app refreshes it before then. |
| `auth.session_ttl_s` | `0` (never) | how long a session lasts from sign-in, however often it is refreshed. `0` or `"never"`: the session never expires, and its refresh token keeps working until the person signs out. |
| `auth.inactivity_ttl_s` | `0` (never) | a session whose app hasn't refreshed it for this long ends. `0` or `"never"`: no timeout. Keep it longer than `access_ttl_s`, since an app refreshes about once per access token. |

With a lifetime set, a session's access tokens never outlive it (`expires_in` is cut short near the end). An ended
session's refresh answers `400 {"error": "session_expired"}`: sign in again. The settings apply to sessions already
open, from their next refresh. Change them in `forkbase.toml` or in the dashboard (**Authentication, Settings, Sign-in
methods, Sessions**), at once and without a restart.

The claims your SQL sees: `sub` (the user's id), `role` (`authenticated`), `email`, `phone`, `aal` (`aal1`, or `aal2` after
a second factor), `amr` (how the session was signed in, newest first: `[{"method": "totp", "timestamp"}, {"method":
"password", ...}]`; a texted code is `otp`, a social provider `oauth`, SSO `sso/saml` or `sso/oidc`), `is_anonymous`, `session_id`, `app_metadata`, `user_metadata`. In SQL, `auth.uid()` (text), `auth.role()` and `auth.jwt()` read them.

## Routes

| Route | Body | |
|---|---|---|
| `GET /settings` | | which sign-ins are on: `passwords`, `magic_links`, `signups`, `providers`, `phone`, `sso`, `anonymous_users`, `mfa`, `captcha`, and Supabase's `external` map |
| `POST /signup` | `{email, password, name?, data?, redirect_to?}` | makes the user, signs them in, emails a verification link |
| `POST /signup` | `{data?}` (no email) | an anonymous user, signed in (see [Anonymous users](#anonymous-users)) |
| `POST /token?grant_type=password` | `{email, password}` | sign in |
| `POST /token?grant_type=refresh_token` | `{refresh_token}` | a new access token |
| `POST /otp` | `{email, code_challenge, redirect_to?}` | emails a sign-in link and a six-digit code |
| `POST /token?grant_type=email_code` | `{email, code}` | sign in with the code |
| `POST /token?grant_type=pkce` | `{auth_code, code_verifier}` | redeem the `?code=` a link or social sign-in returned |
| `GET /authorize?provider=google\|github&code_challenge=&redirect_to=` | | start social sign-in |
| `POST /recover` | `{email, redirect_to?}` | emails a reset link (`?type=recovery&token=`) |
| `POST /reset` | `{token, password}` | set the new password |
| `POST /resend` | `{email}` | another verification email |
| `GET /user` | | the signed-in person |
| `PUT /user` | `{password?, name?, data?}` | change own password, name, `data`; an anonymous user also `email` |
| `POST /factors` | `{factor_type: "totp", friendly_name?, issuer?}` | add an authenticator app (see [Multi-factor sign-in](#multi-factor-sign-in)) |
| `POST /factors/{id}/challenge` | | a challenge, answered within 5 minutes |
| `POST /factors/{id}/verify` | `{challenge_id, code}` | check a code: the session becomes `aal2` |
| `DELETE /factors/{id}` | | remove a factor |
| `POST /logout?scope=local\|global\|others` | | this session, all sessions, or the others |

Sign-in answers `{access_token, token_type, expires_in, expires_at, refresh_token, user}`.

### Links never carry tokens

Emailed links and social sign-ins send the person back to your page (`auth.site_url`, or an allowed `redirect_to`)
with a one-time `?code=`. Only the PKCE `code_verifier` your page kept can redeem it (`grant_type=pkce`). supabase-js
does this for you with `flowType: 'pkce'`.

`redirect_to` must be `auth.site_url` or start with one of `auth.redirect_urls`.

### Limits

- Failed sign-ins: 10 per 15 minutes per address, and per IP when a proxy sets `X-Forwarded-For`.
- Emails: 5 of a kind per address per hour.

## Admin (service key)

| Route | |
|---|---|
| `GET /admin/users`, `POST /admin/users` | list (`?page=&per_page=&q=`, newest first), make a user (`email`, `password`, `name`, `email_confirm`, `app_metadata`, `user_metadata`) |
| `GET`, `PUT`, `DELETE /admin/users/{id}` | one user: read, change (`email`, `password`, `name`, `email_confirm`, `disabled`, metadata), delete |
| `GET /admin/users/{id}/sessions`, `POST /admin/users/{id}/logout` | their sessions; sign them out everywhere |
| `POST /admin/invite` | `{email, redirect_to?}`: emails an invitation |
| `GET /admin/events` | the sign-in audit log |
| `GET /admin/users/{id}/factors`, `DELETE /admin/users/{id}/factors/{factor}` | a user's MFA factors; remove one (`supabase.auth.admin.mfa.*`) |
| `GET /admin/keys`, `POST /admin/keys/rotate`, `POST /admin/keys/{kid}/retire` | the signing keys: list, add a new one, retire an old one |

Rotate signing keys without signing anyone out: `rotate` adds a key that signs from now on while the old one still
verifies; `retire` the old one once its tokens have expired.

## Settings

All in `[auth]` in `forkbase.toml` (see [Configuration](configuration.md#auth)):

```toml
[auth]
external_url = "https://api.myapp.com"   # where this server is reached; tokens name it, links point at it
site_url = "https://myapp.com"           # your app: where people come back to
redirect_urls = ["https://myapp.com/auth", "http://localhost:3000/auth"]   # http:// or https:// only
origins = ["https://admin.myapp.com"]    # extra browser origins (site_url's is always allowed)
signups = true
passwords = true
magic_links = true
require_verified = false                 # true: a password sign-in waits for a verified address
access_ttl_s = 3600                      # the access token (JWT), in seconds
session_ttl_s = 0                        # 0 or "never": sessions last until sign-out
inactivity_ttl_s = 0                     # 0 or "never": no inactivity timeout
```

### Email

`auth.email.mode`:

| Mode | |
|---|---|
| `log` (default) | emails, links included, are written to the server's log. Development only. |
| `smtp` | sent through `smtp_host`, `smtp_port` (587), `smtp_user`, `smtp_password`, `smtp_tls` (`starttls`, `tls` or `none`) |
| `file` | appended as JSON lines to `auth.email.file` (tests, or piping to another sender) |
| `off` | anything that needs an email is refused |

Set `from` to `"My App <noreply@myapp.com>"`. Put the password in `FORKBASE_SMTP_PASSWORD`, not the file.

### Google and GitHub

```toml
[auth.google]
client_id = "....apps.googleusercontent.com"   # secret: FORKBASE_GOOGLE_CLIENT_SECRET
[auth.github]
client_id = "Iv1...."                          # secret: FORKBASE_GITHUB_CLIENT_SECRET
```

Register the callback `https://<external_url>/auth/v1/callback/google` (or `/github`) with the provider. A provider is
on when it has both a client id and a secret.

## More social providers

Beside Google and GitHub: Apple, Azure (Microsoft), GitLab, Bitbucket, Discord, Facebook, Twitter (X, OAuth 2),
Slack (OpenID Connect), Spotify, Twitch, LinkedIn (OpenID Connect), Notion, Zoom, Keycloak, WorkOS, Figma and Kakao.
Each is a section named after it, on when it has a client id and secret:

```toml
[auth.discord]
client_id = "1234..."                  # secret: FORKBASE_DISCORD_CLIENT_SECRET
```

Start one as with Google: `GET /authorize?provider=discord&code_challenge=&redirect_to=` (supabase-js
`signInWithOAuth({provider: 'discord'})`). Send more `scopes` (space or comma separated) to ask for more than the
default. Register `https://<external_url>/auth/v1/callback/<provider>` with the provider; **Auth, Settings,
Providers** in the dashboard shows each one's address, and sets ids and secrets there (secrets sealed).

| Provider | Also needs |
|---|---|
| `apple` | `client_id` is the Services ID. Instead of a secret: `team_id`, `key_id` and `private_key` (the `.p8` file's text, or `FORKBASE_APPLE_PRIVATE_KEY`); the client secret is made from it for each sign-in. Apple posts back to the callback. |
| `azure` | `url`: `https://login.microsoftonline.com/<tenant>` (default `common`) |
| `gitlab` | `url` for a self-hosted GitLab (default `https://gitlab.com`) |
| `keycloak` | `url`: the realm, `https://kc.example.com/realms/<realm>` |
| `workos` | start with `connection`, `organization` or `workos_provider` beside `provider=workos` |

An account at a provider is linked to a user by the provider's own id. The first time, it joins the user with the
same address only when the provider says the address is verified.

## Phone sign-in

Codes by text message, and phone + password, as in Supabase:

| Route | Body | |
|---|---|---|
| `POST /otp` | `{phone, create_user?, data?, channel?}` | texts a six-digit code (`channel`: `sms`, or `whatsapp` with Twilio) |
| `POST /verify` | `{type: "sms", phone, token}` | signs in (or up) with the code |
| `POST /signup` | `{phone, password, data?}` | an account, confirmed by the code texted to it |
| `POST /token?grant_type=password` | `{phone, password}` | sign in |
| `PUT /user` | `{phone}` | texts a code to a new number; `POST /verify {type: "phone_change", phone, token}` makes it the account's |
| `POST /resend` | `{type: "sms" \| "phone_change", phone}` | another code |

Numbers are stored as digits without the `+` (`15550100001`), as Supabase does. A code lasts `otp_ttl_s` (5
minutes) and takes five tries. One code a minute (`max_frequency_s`) and five an hour go to a number.

```toml
[auth.phone]
enabled = true
provider = "twilio"            # twilio, twilio_verify, messagebird, vonage, or log (development)
twilio_account_sid = "AC..."
twilio_message_service_sid = "MG..."   # or the number texts come from
# secret: FORKBASE_TWILIO_AUTH_TOKEN
template = "Your code is {{ .Code }}"
test_otp = "15550000000=123456"        # numbers that get a fixed code, never texted
```

With `twilio_verify`, Twilio makes and checks the codes (`twilio_verify_service_sid`). MessageBird takes
`messagebird_access_key` and `messagebird_originator`; Vonage `vonage_api_key`, `vonage_api_secret` and
`vonage_from`. All can be set from **Auth, Settings, Phone** in the dashboard, secrets sealed.

## Single sign-on (SSO)

A company's identity provider signs its people in, by SAML 2.0 (Okta, Entra ID, Google Workspace, ADFS, ...) or
OpenID Connect. supabase-js:

```js
const { data } = await supabase.auth.signInWithSSO({ domain: 'acme.com' })   // or { providerId }
window.location.href = data.url
```

`POST /sso {domain | provider_id, redirect_to?, code_challenge}` answers `{url}`, the identity provider's sign-in
page. It comes back to this server, which signs the person in and goes on to your page with a one-time `?code=`,
redeemed like any other (`grant_type=pkce`).

### Adding a provider

In the dashboard: **Auth, SSO**. Or with the service key, the same API as Supabase:

```sh
curl -X POST "$URL/auth/v1/admin/sso/providers" -H "apikey: $SERVICE_KEY" -H 'content-type: application/json' \
  -d '{"type": "saml", "metadata_url": "https://idp.acme.com/metadata", "domains": ["acme.com"]}'
```

| Route | |
|---|---|
| `GET`, `POST /admin/sso/providers` | list (`{items}`), add |
| `GET`, `PUT`, `DELETE /admin/sso/providers/{id}` | one provider (by its id or `resource_id`): read, change, remove |

A SAML provider takes `metadata_url` (https) or `metadata_xml`, `domains`, and optionally `attribute_mapping`
(`{"keys": {"email": {"name": "mail"}, "name": {"names": ["displayName", "cn"]}}}`), `name_id_format` and
`resource_id`. An OIDC provider takes `issuer` (its `/.well-known/openid-configuration` is read), `client_id`,
`client_secret` (sealed; never sent back), `scopes`, `domains`. `disabled: true` turns one off.

Give the identity provider this server's details:

| | |
|---|---|
| SAML entity id and metadata | `https://<external_url>/auth/v1/sso/saml/metadata` (`?download=true` to save it) |
| SAML ACS (reply) URL | `https://<external_url>/auth/v1/sso/saml/acs` |
| OIDC redirect URI | `https://<external_url>/auth/v1/sso/oidc/callback` |

### What is checked

- SAML: the response or the assertion is signed (RSA or ECDSA with SHA-256 or more) by a certificate in the
  provider's metadata; one assertion, for this server (`Audience`, `Recipient`, `Destination`), answering the request
  this server sent (`InResponseTo`), within its times (two minutes of clock skew). Each assertion is taken once.
  Encrypted assertions and sign-ins started at the identity provider are refused.
- OIDC: the authorization code flow with PKCE and a nonce; the ID token's signature against the issuer's keys, its
  issuer, audience and expiry.

The email comes from the attribute mapping, the usual attribute names, or an email-shaped NameID. An address in one
of the provider's domains counts as verified; so does one an OIDC provider says is verified.
## Anonymous users

With `auth.anonymous_sign_ins = true` (off by default; sign-ups must be open too), `POST /signup` with no email
makes a user with `is_anonymous: true` and no email, and signs them in. Their tokens carry `"is_anonymous": true`
and the role `authenticated`, so policies can tell them apart:

```sql
create policy members_only on posts for insert to authenticated
  with check ((auth.jwt() ->> 'is_anonymous')::boolean is false);
```

```js
const { data } = await supabase.auth.signInAnonymously({ options: { data: { theme: 'dark' } } })
// later: keep everything, make the account permanent (the same user id)
await supabase.auth.updateUser({ email: 'ann@example.com', password: 'correct horse' })
```

`PUT /user {email, password?}` makes an anonymous user permanent: the address is set (unverified, a verification
email goes to it) and `is_anonymous` becomes false. An address that already has an account answers `422
email_exists`. `PUT /user {phone}` does it with a number instead, once the texted code is verified (`POST /verify
{type: "phone_change"}`). A password alone is refused until there is an email or a number. At most 30 anonymous sign-ins an hour come from
one IP (when a proxy sets `X-Forwarded-For`). Admins see anonymous users in the list with an empty email.

## Multi-factor sign-in

People add an authenticator app (TOTP: RFC 6238, SHA-1, 30-second codes of six digits) and verify a code to raise
their session from `aal1` to `aal2`, as `supabase.auth.mfa.*` expects:

```js
const { data: f } = await supabase.auth.mfa.enroll({ factorType: 'totp', friendlyName: 'Phone' })
// <img src={f.totp.qr_code}> (an SVG data URL from supabase-js), or show f.totp.secret once
const { data: ch } = await supabase.auth.mfa.challenge({ factorId: f.id })
await supabase.auth.mfa.verify({ factorId: f.id, challengeId: ch.id, code: '123456' })
const { data: aal } = await supabase.auth.mfa.getAuthenticatorAssuranceLevel()   // currentLevel 'aal2'
```

- `POST /factors` answers `{id, type: "totp", friendly_name, totp: {qr_code, secret, uri}}`; `qr_code` is the raw
  SVG (`<svg...>`), exactly as GoTrue answers it. The clients add the prefix: supabase-js, supabase-py and
  supabase_flutter return `data:image/svg+xml;utf-8,<svg...>`, ready for `<img src>`; calling the HTTP API directly,
  prepend it yourself (the SVG has no `#` or `%`, so it needs no encoding). The secret is sealed
  with the instance's key and never shown again. A person who has a verified factor adds another only from an
  `aal2` session. Up to `auth.mfa.max_factors` (10); friendly names are unique per person.
- `POST /factors/{id}/verify` answers a new session (`access_token` with `aal: "aal2"` and `totp` first in `amr`,
  `refresh_token`, `user`); refreshing keeps `aal2`. The first code a factor verifies makes it `verified` and ends
  the person's other sessions that are not `aal2`.
- A code is accepted within one 30-second step of the server's clock, and once only. Wrong codes: 5 per factor per
  15 minutes, then `429`. A challenge is answered once, within 5 minutes.
- The user (`GET /user`) lists `factors` (`id`, `friendly_name`, `factor_type`, `status`: `unverified` or
  `verified`). Removing a verified factor needs an `aal2` session; sessions it raised go back to `aal1`.
- Require `aal2` in your policies where it matters: `(auth.jwt() ->> 'aal') = 'aal2'`.

Admins list and remove a person's factors from the dashboard (**Authentication, Users**, a user) or with
`GET`/`DELETE /admin/users/{id}/factors`. `auth.mfa.totp = false` stops enrolling and verifying.

## Captcha

With a captcha on, sign-up (anonymous and by phone too), password sign-in (email or phone), `POST /otp` (email
or phone) and `POST /recover` need the token your
page got from the widget, in `gotrue_meta_security.captcha_token` (supabase-js: `options: { captchaToken }`). It is
checked with the provider before anything else; a missing or refused token answers `400 captcha_failed`.

```toml
[auth.captcha]
provider = "turnstile"        # or "hcaptcha"
# secret: FORKBASE_CAPTCHA_SECRET, or the dashboard (sealed there)
```

## Auth hooks

Four HTTP hooks, as Supabase's: endpoints of yours that Forkbase calls at a step of sign-in. Each call is a JSON
`POST` signed the [Standard Webhooks](https://www.standardwebhooks.com/) way: headers `webhook-id`,
`webhook-timestamp` and `webhook-signature: v1,<base64 HMAC-SHA256 of "<id>.<timestamp>.<body>">`, keyed with the
base64 after `v1,whsec_` in the hook's secret (the `standardwebhooks` libraries check it for you). Forkbase waits
`timeout_ms` (5 seconds) for the answer.

| Hook | Called | Body | Answer |
|---|---|---|---|
| `custom_access_token` | before each access token is signed (sign-in, refresh, MFA verify) | `{user_id, claims, authentication_method}` | `{claims}`: the claims to sign |
| `send_email` | instead of sending each sign-in email | `{user, email_data: {token, token_hash, redirect_to, email_action_type, site_url, link}}` | `{}` |
| `send_sms` | instead of texting each sign-in code through `auth.phone.provider` | `{user, sms: {otp, channel}}` | `{}` |
| `before_user_created` | before an account is made by sign-up, an emailed link, a texted code, a social provider, SSO, or an anonymous sign-in | `{metadata: {uuid, time, name, ip_address}, user}` | `{}` to allow |

- **Custom access token**: add claims (`app_role`, a plan, ...). `sub`, `session_id`, `role`, `aal`,
  `is_anonymous`, `iat` and `iss` must come back unchanged, and `exp` no later than it was sent.
  `authentication_method` is the sign-in's (`password`, `otp`, `oauth`, `sso/saml`, `sso/oidc`, `anonymous`,
  `recovery`, `totp`) or `token_refresh`. A texted code is `otp`, a phone and password `password`.
- **Send email**: `email_action_type` is `signup` (verify the address), `magiclink`, `recovery` or `invite`;
  `token` is the six-digit code (sign-in emails only); `link` is the link Forkbase would have sent, and
  `token_hash` the token in it (`/auth/v1/verify?token=`, or `?token=` on your page for `recovery` and `invite`).
  `user.id` is null for an address that has no account yet. With this hook on, email counts as set up even with
  `auth.email.mode = "off"`.
- **Send SMS**: `sms.otp` is the six-digit code to text to `user.phone` (digits, no `+`); `user` is just `{phone}`
  for a number with no account yet. With this hook on, texting counts as set up whatever `auth.phone.provider` is,
  and the codes are checked here (not by Twilio Verify).
- **Before user created**: refuse with `{"error": {"http_code": 403, "message": "..."}}` (that status and message
  go to the app) or `{"decision": "reject", "message": "..."}`. `user.id` is the id the account will have. Users
  an admin makes or invites don't go through it.

Any hook that can't be reached, times out, answers a non-2xx status without an `error`, or answers claims that
break the rules above fails the step with `500 {"error": "hook_failed", "message": "the <hook> hook failed:
<why>"}`: nothing is signed, sent or made. Errors are logged without the secret.

```toml
[auth.hooks.custom_access_token]
url = "https://api.myapp.com/hooks/claims"
# secret: FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_SECRET = "v1,whsec_..."
timeout_ms = 5000
```

Set them in `forkbase.toml` or in the dashboard (**Authentication, Settings, Hooks**), where the secrets are sealed.

## Row-level security

Requests to `/rest/v1`, `/storage/v1` and `/realtime/v1` run as a database role:

| Caller | Role |
|---|---|
| the anon key alone | `anon` |
| a signed-in person | `authenticated` |
| the service key | `service_role` (bypasses RLS) |

Forkbase makes these roles when it starts. Write policies as in Supabase:

```sql
create table notes (id text primary key, owner text not null default auth.uid(), body text);
grant select, insert, update, delete on notes to authenticated;
alter table notes enable row level security;
create policy own on notes for all to authenticated
  using (owner = auth.uid()) with check (owner = auth.uid());
```

People live in `auth.users`. Don't write that table by hand; use the routes above.
