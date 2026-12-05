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
| `GET /settings` | | which sign-ins are on: `passwords`, `magic_links`, `signups`, `providers` |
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
