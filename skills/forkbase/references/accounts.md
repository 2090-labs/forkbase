<!-- Generated from docs/accounts.md by docs/build-llms.sh: edit that file, not this one. -->

# People's accounts

Your users link their own Google, Microsoft, GitHub or Slack account once; an agent working for one of them can then
read their calendar or mail and, after its run merges, send an email or create an event as them. Forkbase keeps the
tokens (sealed, refreshed, revoked on unlink); the agent never sees one.

This page is the setup guide: one OAuth app per provider, a policy, and the link in your app. The reference for the
routes, policies and typed actions is in [Gateway ▸ People's own accounts](gateway.md#peoples-own-accounts).

## How it fits together

1. **An OAuth connection.** You register an app at the provider and add it in **Settings ▸ Connections** (kind
   `oauth_google`, `oauth_microsoft`, `oauth_github`, `oauth_slack`, or `oauth2` for any OAuth 2 server).
2. **A person links their account.** Your app calls `fb.accounts.link(...)` (or `POST /gateway/v1/accounts/link`)
   with their token and sends their browser to the URL it answers. They consent at the provider; Forkbase keeps the
   account and sends them back to your app. **Agents ▸ Accounts** in the dashboard lists every linked account.
3. **A run acts for that person.** A run started with `act_as` (their token, a chat turn, a job with `act_as`) may use
   their accounts, and only theirs, under its policy's `[forkbase.accounts]`. Reads happen at once; writes are
   effects, sent once after the run merges and never if it is rejected.

```toml
# policies/assistant.toml
[forkbase.accounts]
providers = ["google"]
read = ["google.calendar.*", "google.gmail.search"]
write = ["google.calendar.create_event"]
review = ["google.gmail.send"]          # allowed, but the run waits for a person to approve
max_writes = 5
external_recipients = "review"           # mail or invitations outside the person's domain wait for a person
```

```ts
// in your app, for the signed-in person
const { url } = await fb.accounts.link("google", { token: session.access_token, scopes: ["calendar.events"], redirectTo: "https://myapp.com/settings" });
window.location.href = url;
```

An agent then gets the tools `account_list`, `account_read` and `account_write` (over [MCP](mcp.md), in the SDK
toolkits, and in a declared agent with `tools: - account: [...]`), or calls the routes itself.

## The redirect URI

Every provider asks for one. It is the same for all of them:

```
<auth.external_url>/gateway/v1/accounts/callback
```

`auth.external_url` is the address people's browsers reach Forkbase at (`https://api.myapp.com`). Local testing
with `http://localhost:8000` works at Google, Microsoft and GitHub; Slack wants HTTPS (a tunnel works).

## Google

1. In the [Google Cloud console](https://console.cloud.google.com/), pick or make a project.
2. **APIs & Services ▸ Library**: enable the **Gmail API** and the **Google Calendar API** (the ones your actions
   use).
3. **Google Auth Platform ▸ Branding** (the OAuth consent screen): the app's name, support email, your domain, and
   links to your privacy policy and terms. **Audience**: External, unless only your own Workspace's people link.
4. **Data access**: add the scopes your agents need (below).
5. **Clients ▸ Create client**: type *Web application*; add the redirect URI above under *Authorized redirect URIs*.
   Copy the client ID and secret.
6. In Forkbase: **Settings ▸ Connections ▸ New connection**, kind *Google (people's accounts)*, name `google`, the
   client ID and secret, and the scopes. Over HTTP:
   `POST /gateway/v1/connections {"name": "google", "kind": "oauth_google", "secret": {"client_secret": "..."}, "meta": {"client_id": "...", "scopes": ["calendar.events", "gmail.send"]}}`.

Scopes take Google's short names (`calendar.events`, not the whole URL). Forkbase adds `openid` and `email` (to know
who the account is) and asks for offline access, so it gets a refresh token.

| Typed actions | Scope |
|---|---|
| `google.calendar.list_events`, `create_event`, `update_event`, `delete_event` | `calendar.events` (`calendar.events.readonly` for reads only) |
| `google.gmail.send` | `gmail.send` |
| `google.gmail.draft` | `gmail.compose` |
| `google.gmail.search` | `gmail.readonly` |

**Google's verification.** Until Google verifies your app, it works only for the test users you list under
*Audience* (up to 100), they see an "unverified app" warning, and, while the app's publishing status is *Testing*,
their refresh tokens stop working after 7 days (the account turns `needs_relink`). To go to production:

- `calendar.events`, `gmail.send` and `gmail.compose` are **sensitive** scopes: Google reviews the app (your domain
  verified, a privacy policy, a short video of the consent flow and how you use the data). Expect days to weeks.
- `gmail.readonly` is a **restricted** scope: on top of that review, an annual third-party security assessment
  (CASA). If you can, leave mail search out and use `gmail.send` or `gmail.compose` only.
- A Workspace that links only its own people can mark the app *Internal* and skip verification.

## Microsoft (Outlook, Microsoft 365)

1. In the [Microsoft Entra admin center](https://entra.microsoft.com/), **App registrations ▸ New registration**.
   Supported account types: "any organizational directory and personal Microsoft accounts" for anyone, or your own
   tenant only. Redirect URI: platform *Web*, the URI above.
2. **Certificates & secrets ▸ New client secret**. Copy its value (shown once) and the app's *Application (client)
   ID*.
3. **API permissions ▸ Add a permission ▸ Microsoft Graph ▸ Delegated**: the permissions below. An organization's
   admin may need to grant consent for its people (**Grant admin consent**).
4. In Forkbase: kind *Microsoft (people's accounts)*, name `microsoft`, the client ID and secret, `tenant`
   (`common` by default; `organizations`, or your tenant's id to allow only your own), and the scopes.

Scopes are Graph's names. Forkbase adds `openid`, `email` and `offline_access`.

| Typed actions | Scope |
|---|---|
| `microsoft.mail.send` | `Mail.Send` |
| `microsoft.mail.search` | `Mail.Read` |
| `microsoft.calendar.create_event`, `microsoft.calendar.list_events` | `Calendars.ReadWrite` (`Calendars.Read` for reads only) |

Microsoft has no endpoint to revoke one grant: unlinking forgets the tokens, and the person removes the app at
[myapps.microsoft.com](https://myapps.microsoft.com) if they want it gone there too. A client secret expires (24
months at most): add a new one and update the connection before it does.

## GitHub

1. **Settings ▸ Developer settings ▸ OAuth Apps ▸ New OAuth App** (under your organization for a shared app).
   Authorization callback URL: the URI above.
2. **Generate a new client secret**; copy it and the client ID.
3. In Forkbase: kind *GitHub (people's accounts)*, name `github`, the client ID and secret, and the scopes. For
   GitHub Enterprise Server, set `auth_url`, `token_url` and `api_base_url` to your server's.

| Typed actions | Scope |
|---|---|
| `github.list_issues`, `github.create_issue`, `github.comment`, `github.create_pr` | `repo` (`public_repo` for public repositories only) |

An OAuth App's tokens don't expire unless you turn on token expiration. An organization with OAuth App access
restrictions must approve the app before its private repositories are reachable.

## Slack

This is a person's own Slack account (posting as them). For a bot that posts as your app, and for approvals in
Slack, use a `slack` connection instead ([Gateway ▸ Slack approvals](gateway.md#slack-approvals)).

1. At [api.slack.com/apps](https://api.slack.com/apps), **Create New App ▸ From scratch**.
2. **OAuth & Permissions**: add the redirect URL above; under **User Token Scopes** add the scopes below (not Bot
   Token Scopes).
3. **Basic Information**: copy the client ID and secret. To let other workspaces link, turn on **Manage
   Distribution**.
4. In Forkbase: kind *Slack (people's accounts)*, name `slack`, the client ID and secret, and `user_scopes`.

| Typed actions | User scope |
|---|---|
| `slack.post_as_user` | `chat:write` |

## Any OAuth 2 server

Kind `oauth2` takes `auth_url`, `token_url` and `api_base_url` (all three required), `userinfo_url` (to know who the
account is), `revoke_url`, `scopes` and `pkce` (on unless `false`). There are no typed actions for it: runs use
`account.request` for reads and `account.http` for writes, under `api_base_url` only.

## In your app

```ts
const fb = createClient(FORKBASE_URL, ANON_KEY);
const token = session.access_token;                                   // the signed-in person
const { url } = await fb.accounts.link("google", { token, redirectTo: "https://myapp.com/settings/accounts" });
// ... the person comes back to redirectTo?account=<id>&provider=google (or ?error=...)
const mine = await fb.accounts.list({ token });                        // [{ id, provider, account, scopes, status, ... }]
await fb.accounts.test(mine[0].id, { token });                         // { ok, account, detail }
await fb.accounts.unlink(mine[0].id, { token });                       // revoked at the provider where it can be
```

```python
fb = create_client(url, service_key)
link = fb.accounts.link("google", user_id="usr_...", scopes=["calendar.events"], redirect_to="https://myapp.com/back")
```

Show a person their accounts with `status`: `needs_relink` means the provider refused the refresh token (revoked,
expired, the password changed); send them through `link` again and the same account keeps its id.

## Troubleshooting

| What you see | Why |
|---|---|
| Back on the app's page with `error=cancelled` | The person pressed **Cancel** on Forkbase's "Link this account?" page, which comes after the provider's consent. |
| `redirect_uri_mismatch` at the provider | The registered URI isn't exactly `<auth.external_url>/gateway/v1/accounts/callback` (scheme, host, port, no trailing slash). |
| `?error=access_denied` back in your app | The person declined, or (Google, testing) isn't a listed test user. |
| `scope ... isn't one the google app allows` (400) | `link` asked for a scope the connection doesn't list. Add it to the connection, and at the provider. |
| A run is held: "the run's person has no google account linked" | The person hasn't linked one, or the run doesn't act for them (`act_as`). |
| A run is held: "... needs linking again" | The account is `needs_relink`. |
| An account turns `needs_relink` after a week | A Google app in *Testing*: publish it (see verification above). |
| `rate_limited` (429) on reads | `gateway.account_calls_per_minute` (60) per person and provider. |
