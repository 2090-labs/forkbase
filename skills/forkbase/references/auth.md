<!-- Generated from docs/auth.md by docs/build-llms.sh: edit that file, not this one. -->

# Auth

`/auth/v1` signs in your app's people: email and password, emailed sign-in links and six-digit codes, Google and
GitHub. It speaks the API supabase-js uses, so `supabase.auth.signUp`, `signInWithPassword`, `signInWithOtp`,
`signInWithOAuth`, `getUser` and `signOut` work against Forkbase.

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

The claims your SQL sees: `sub` (the user's id), `role` (`authenticated`), `email`, `aal`, `session_id`,
`app_metadata`, `user_metadata`. In SQL, `auth.uid()` (text), `auth.role()` and `auth.jwt()` read them.

## Routes

| Route | Body | |
|---|---|---|
| `GET /settings` | | which sign-ins are on: `passwords`, `magic_links`, `signups`, `providers`, `phone`, `sso`, and Supabase's `external` map |
| `POST /signup` | `{email, password, name?, data?, redirect_to?}` | makes the user, signs them in, emails a verification link |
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
| `PUT /user` | `{password?, name?, data?}` | change own password, name, `data` |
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
