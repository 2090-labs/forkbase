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

The claims your SQL sees: `sub` (the user's id), `role` (`authenticated`), `email`, `aal` (`aal1`, or `aal2` after
a second factor), `amr` (how the session was signed in, newest first: `[{"method": "totp", "timestamp"}, {"method":
"password", ...}]`), `is_anonymous`, `session_id`, `app_metadata`, `user_metadata`. In SQL, `auth.uid()` (text), `auth.role()` and `auth.jwt()` read them.

## Routes

| Route | Body | |
|---|---|---|
| `GET /settings` | | which sign-ins are on: `passwords`, `magic_links`, `signups`, `providers` |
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
email_exists`. A password alone is refused until there is an email. At most 30 anonymous sign-ins an hour come from
one IP (when a proxy sets `X-Forwarded-For`). Admins see anonymous users in the list with an empty email.

## Multi-factor sign-in

People add an authenticator app (TOTP: RFC 6238, SHA-1, 30-second codes of six digits) and verify a code to raise
their session from `aal1` to `aal2`, as `supabase.auth.mfa.*` expects:

```js
const { data: f } = await supabase.auth.mfa.enroll({ factorType: 'totp', friendlyName: 'Phone' })
// show f.totp.qr_code (supabase-js makes it an SVG data URI: <img src=...>) or f.totp.secret once
const { data: ch } = await supabase.auth.mfa.challenge({ factorId: f.id })
await supabase.auth.mfa.verify({ factorId: f.id, challengeId: ch.id, code: '123456' })
const { data: aal } = await supabase.auth.mfa.getAuthenticatorAssuranceLevel()   // currentLevel 'aal2'
```

- `POST /factors` answers `{id, type: "totp", friendly_name, totp: {qr_code, secret, uri}}`; `qr_code` is the SVG
  itself, as GoTrue answers it (supabase-js prefixes `data:image/svg+xml;utf-8,`). The secret is sealed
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

With a captcha on, sign-up (anonymous too), password sign-in, `POST /otp` and `POST /recover` need the token your
page got from the widget, in `gotrue_meta_security.captcha_token` (supabase-js: `options: { captchaToken }`). It is
checked with the provider before anything else; a missing or refused token answers `400 captcha_failed`.

```toml
[auth.captcha]
provider = "turnstile"        # or "hcaptcha"
# secret: FORKBASE_CAPTCHA_SECRET, or the dashboard (sealed there)
```

## Auth hooks

Three HTTP hooks, as Supabase's: endpoints of yours that Forkbase calls at a step of sign-in. Each call is a JSON
`POST` signed the [Standard Webhooks](https://www.standardwebhooks.com/) way: headers `webhook-id`,
`webhook-timestamp` and `webhook-signature: v1,<base64 HMAC-SHA256 of "<id>.<timestamp>.<body>">`, keyed with the
base64 after `v1,whsec_` in the hook's secret (the `standardwebhooks` libraries check it for you). Forkbase waits
`timeout_ms` (5 seconds) for the answer.

| Hook | Called | Body | Answer |
|---|---|---|---|
| `custom_access_token` | before each access token is signed (sign-in, refresh, MFA verify) | `{user_id, claims, authentication_method}` | `{claims}`: the claims to sign |
| `send_email` | instead of sending each sign-in email | `{user, email_data: {token, token_hash, redirect_to, email_action_type, site_url, link}}` | `{}` |
| `before_user_created` | before an account is made by sign-up, an emailed link, Google or GitHub, or an anonymous sign-in | `{metadata: {uuid, time, name, ip_address}, user}` | `{}` to allow |

- **Custom access token**: add claims (`app_role`, a plan, ...). `sub`, `session_id`, `role`, `aal`,
  `is_anonymous`, `iat` and `iss` must come back unchanged, and `exp` no later than it was sent.
  `authentication_method` is the sign-in's (`password`, `otp`, `oauth`, `anonymous`, `recovery`, `totp`) or
  `token_refresh`.
- **Send email**: `email_action_type` is `signup` (verify the address), `magiclink`, `recovery` or `invite`;
  `token` is the six-digit code (sign-in emails only); `link` is the link Forkbase would have sent, and
  `token_hash` the token in it (`/auth/v1/verify?token=`, or `?token=` on your page for `recovery` and `invite`).
  `user.id` is null for an address that has no account yet. With this hook on, email counts as set up even with
  `auth.email.mode = "off"`.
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
