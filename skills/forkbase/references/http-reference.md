<!-- Generated from docs/http-reference.md by docs/build-llms.sh: edit that file, not this one. -->

# HTTP reference

Every route Forkbase serves. Keys: **A** anon key, **U** a signed-in person's token, **S** service key, **G** agent
token `fba_`, **R** run token `fbr_`, **J** job token `fbj_`, **M** MCP token `fbm_`, **—** none.

Send the API key as `apikey: <key>`; send tokens (and the service key, outside `/rest`, `/auth`, `/storage`) as
`Authorization: Bearer <token>`. Bodies are JSON unless said.

## Server

| Method | Path | Key | |
|---|---|---|---|
| GET | `/` | — | name, version, mode, API prefixes |
| GET | `/health` | — | 200 ok, 503 degraded |
| GET | `/metrics` | — | Prometheus text |
| GET | `/skills/index.json` | — | the skill pack: skills and their files |
| GET | `/skills/{skill}/{path}` | — | one file of the pack |
| GET | `/skills/install.sh` | — | downloads the pack into `.claude/skills` (or `sh -s -- <folder>`) |
| GET | `/skill/SKILL.md`, `/skill/setup.md` | — | the forkbase-agent and forkbase-setup skills |
| GET | `/llms.txt`, `/llms-full.txt` | — | these docs for language models |
| GET | `/dashboard/...` | — | the dashboard's pages |

## `/auth/v1`

| Method | Path | Key |
|---|---|---|
| GET | `/settings` | A |
| POST | `/signup` | A |
| POST | `/token?grant_type=password\|refresh_token\|email_code\|pkce` | A |
| POST | `/otp` | A |
| GET, POST | `/verify` | — (from an emailed link) |
| GET | `/authorize?provider=` | — |
| GET | `/callback/{provider}` | — (from the provider) |
| POST | `/recover`, `/reset`, `/resend` | A |
| GET, PUT | `/user` | U |
| POST | `/factors` | U |
| DELETE | `/factors/{id}` | U (a verified factor: from an `aal2` session) |
| POST | `/factors/{id}/challenge`, `/factors/{id}/verify` | U |
| POST | `/logout?scope=` | U |
| GET | `/.well-known/jwks.json` | — |
| GET, POST | `/admin/users` | S |
| GET, PUT, DELETE | `/admin/users/{id}` | S |
| GET | `/admin/users/{id}/sessions` | S |
| POST | `/admin/users/{id}/logout` | S |
| GET | `/admin/users/{id}/factors` | S |
| DELETE | `/admin/users/{id}/factors/{factor}` | S |
| POST | `/admin/invite` | S |
| GET | `/admin/events` | S |
| GET | `/admin/keys` | S |
| POST | `/admin/keys/rotate`, `/admin/keys/{kid}/retire` | S |
| POST | `/verify` (JSON `{type: "sms"\|"phone_change"\|"email", phone\|email, token}`) | A |
| POST | `/callback/{provider}` | — (Apple's form post) |
| POST | `/sso` | A |
| GET | `/sso/saml/metadata` | — |
| POST | `/sso/saml/acs` | — (from the identity provider) |
| GET | `/sso/saml/post?state=` | — (a page that posts the request) |
| GET | `/sso/oidc/callback` | — (from the identity provider) |
| GET, POST | `/admin/sso/providers` | S |
| GET, PUT, DELETE | `/admin/sso/providers/{id}` | S |

## `/rest/v1`

| Method | Path | Key |
|---|---|---|
| GET | `/` | A, U, S |
| GET, POST, PATCH, DELETE | `/{table}` | A, U, S (as RLS allows) |
| GET (stable functions), POST | `/rpc/{function}` | A, U, S (as grants and RLS allow) |

## `/graphql/v1`

| Method | Path | Key |
|---|---|---|
| POST | `/` (`{"query", "variables"?, "operationName"?}`, or `application/graphql`) | A, U, S (as grants and RLS allow) |
| GET | `/?query=&variables=&operationName=` (queries only) | A, U, S |

See [GraphQL](graphql.md).

## `/realtime/v1`

| Method | Path | Key |
|---|---|---|
| GET (WebSocket) | `/websocket?apikey=&vsn=2.0.0` (or `1.0.0`) | A, U, S |
| GET, POST | `/tables` | S |
| DELETE | `/tables/{schema.table}` | S |
| GET | `/inspect` | S |
| POST | `/api/broadcast` | A, U, S (private messages: S, or U as `realtime.messages` insert policies allow) |
| GET, PATCH | `/settings` (`private_only`) | S |

## `/storage/v1`

| Method | Path | Key |
|---|---|---|
| GET, POST | `/bucket` | A, U, S (as RLS allows) |
| GET, PUT, DELETE | `/bucket/{id}` | ditto |
| POST | `/bucket/{id}/empty` | ditto |
| POST, PUT, GET, DELETE | `/object/{bucket}/{path}` | ditto |
| DELETE | `/object/{bucket}` | ditto |
| GET | `/object/authenticated/{bucket}/{path}` | ditto |
| GET | `/object/public/{bucket}/{path}`, `/object/info/public/{bucket}/{path}` | — (public buckets) |
| GET | `/object/info/{bucket}/{path}`, `/object/info/authenticated/{bucket}/{path}` | A, U, S |
| POST | `/object/list/{bucket}` | A, U, S |
| POST | `/object/move`, `/object/copy` | A, U, S |
| POST | `/object/sign/{bucket}`, `/object/sign/{bucket}/{path}` | A, U, S |
| GET | `/object/sign/{bucket}/{path}?token=` | — (a signed URL) |
| POST | `/object/upload/sign/{bucket}/{path}` | A, U, S |
| PUT | `/object/upload/sign/{bucket}/{path}?token=` | — (a signed upload URL) |
| POST, OPTIONS | `/upload/resumable` | A, U, S (TUS 1.0) |
| HEAD, PATCH, DELETE | `/upload/resumable/{id}` | the same caller that started it |
| POST | `/upload/resumable/sign`, then HEAD, PATCH, DELETE `/upload/resumable/sign/{id}` | — (`x-signature`: a signed upload URL's token) |
| GET | `/render/image/public/{bucket}/{path}` | — (public buckets) |
| GET | `/render/image/authenticated/{bucket}/{path}` | A, U, S |
| GET | `/render/image/sign/{bucket}/{path}?token=` | — (a signed URL with `transform`) |
| GET, POST | `/s3-credentials` | S (dashboard: admins) |
| DELETE | `/s3-credentials/{id}` | S (dashboard: admins) |
| any | `/s3`, `/s3/{bucket}`, `/s3/{bucket}/{key}` | AWS Signature V4: an S3 access key, or the anon key with a session token |

## `/vectors/v1`

Dashboard members too: any member reads and queries; changes take an admin.

| Method | Path | Key |
|---|---|---|
| GET, POST | `/collections` | S |
| GET, DELETE | `/collections/{name}` | S |
| GET, POST | `/collections/{name}/items` | S |
| GET, DELETE | `/collections/{name}/items/{id}` | S |
| POST | `/collections/{name}/remove` | S |
| POST | `/collections/{name}/query` | S |

## `/memory/v1`

U: a signed-in person, on their own memories only. R: a run's token (writes staged in the run); A: an agent's token
(reads only). Dashboard members too: viewers read and search, operators also forget and restore, admins do the rest.

| Method | Path | Key |
|---|---|---|
| POST | `/memories` | S, R |
| POST | `/extract` | S, R |
| GET | `/memories?user_id=&thread=&agent=&app=&kind=&limit=&before=&include_forgotten=&as_of=` | S, U, R, A |
| GET | `/memories/{id}?as_of=` | S, U, R, A |
| PATCH | `/memories/{id}` | S, R |
| POST | `/memories/{id}/forget` | S, U, R |
| POST | `/memories/{id}/restore` | S |
| GET | `/memories/{id}/history` | S |
| GET | `/runs/{run}` | S: a run's memory changes, each with the memory before and after, and when it was applied |
| POST | `/search` | S, U, R, A |
| GET | `/profile?user_id=&thread=&agent=&app=&kind=&limit=&as_of=` | S, U, R, A |
| DELETE | `/users/{user_id}` | S (dashboard: admins) |
| GET, PUT | `/settings` | S (dashboard: admins change) |

## `/agents/v1`

| Method | Path | Key |
|---|---|---|
| POST, GET | `/agents` | S |
| DELETE | `/agents/{name}` | S |
| POST | `/runs` | S, G |
| GET | `/runs` | S, G |
| GET | `/runs/{id}` | S, G, R |
| POST | `/runs/{id}/sql` | S, G, R |
| GET | `/runs/{id}/changes?view=rows\|summary\|sql&limit=` | S, G, R |
| GET | `/runs/{id}/ledger?after=&limit=&format=jsonl` | S, G, R |
| GET | `/runs/{id}/snapshot` | S, G, R |
| POST | `/runs/{id}/usage` (model calls made elsewhere) | S, G, R |
| POST | `/runs/{id}/ledger` (client entries) | S, G, R |
| POST, GET | `/runs/{id}/checkpoints` | S, G, R |
| POST | `/runs/{id}/restore` | S, G, R |
| GET | `/threads/{thread}/checkpoints?ns=&before=&limit=` | S, G, R |
| GET, PUT | `/threads/{thread}/checkpoints/{id}` (`latest` to read the newest) | S, G, R |
| PUT | `/threads/{thread}/checkpoints/{id}/writes` | S, G, R |
| DELETE | `/threads/{thread}` | S, G, R |
| GET | `/conversations/threads?resource_id=&order=&dir=&limit=&offset=` | S, G, R |
| GET, PUT, DELETE | `/conversations/threads/{id}` | S, G, R |
| POST | `/conversations/messages`, `/conversations/messages/query`, `/conversations/messages/delete` | S, G, R |
| GET | `/compare?a=&b=&ignore=` | S, G |
| POST | `/runs/{id}/propose`, `/runs/{id}/discard` | S, G, R |
| POST | `/runs/{id}/approve`, `/runs/{id}/reject`, `/runs/{id}/undo` | S |
| GET, POST | `/approvals/{token}` | — (a signed approval link) |
| POST, GET | `/webhooks` | S |
| DELETE | `/webhooks/{id}` | S |
| GET | `/events` | S |
| GET | `/policies` | S |
| PUT, DELETE | `/policies/{name}` | S |
| POST | `/policies/check` | S |
| GET | `/guardrails` | S |
| GET | `/guardrails/hits?run=&agent=&kind=&action=&limit=&before=` | S |
| PUT | `/guardrails/{policy}` | S |
| POST | `/guardrails/test` | S |

## `/gateway/v1`

| Method | Path | Key |
|---|---|---|
| POST, GET | `/connections` | S |
| GET, PATCH, DELETE | `/connections/{name}` (`DELETE ?force=true` while used) | S |
| POST | `/connections/{name}/test` | S |
| GET | `/actions?status=&run=&limit=` | S |
| POST | `/actions/{id}/retry`, `/actions/{id}/dismiss` | S |
| GET | `/prices` | S |
| PUT, DELETE | `/prices/{model}` | S |
| POST | `/accounts/link` (`{provider, scopes?, redirect_to?, user_id?}`: the consent URL) | U, S |
| GET | `/accounts/callback` (the provider sends the browser back here) | — |
| GET | `/accounts?user_id=&provider=` (a person: their own) | U, S |
| GET, DELETE | `/accounts/{id}` (`DELETE` revokes at the provider) | U, S |
| POST | `/accounts/{id}/test` | U, S |
| POST | `/accounts/request` (`{run, provider, account?, path}`: a GET with the run's person's account, at once) | R, G, S |

## `/llm/v1`

| Method | Path | Key |
|---|---|---|
| POST | `/messages` (Anthropic) | R, A |
| POST | `/chat/completions` (OpenAI) | R, A |
| POST | `/responses` (OpenAI Responses, not stored) | R, A |
| GET | `/models` | R, A |

## `/jobs/v1`

| Method | Path | Key |
|---|---|---|
| GET | `/runtimes` | S |
| POST, GET | `/functions` | S |
| GET, PATCH, DELETE | `/functions/{name}` | S |
| POST | `/functions/{name}/invoke?wait=` | S |
| GET | `/jobs?function=&status=&before=&limit=` | S |
| POST | `/replay?wait=` | S |
| GET | `/jobs/{id}` | S |
| POST | `/jobs/{id}/cancel`, `/jobs/{id}/retry` | S |
| POST, GET | `/schedules` | S |
| GET, PATCH, DELETE | `/schedules/{id}` | S |
| POST | `/schedules/{id}/run` | S |
| POST, GET | `/triggers` | S |
| PATCH, DELETE | `/triggers/{id}` | S |
| GET | `/self` | J |
| GET, PUT | `/self/steps/{name}` | J |

## `/functions/v1`

Functions deployed with `http` (see [Jobs](jobs.md#called-over-http)).

| Method | Path | Key |
|---|---|---|
| any | `/{name}`, `/{name}/{path}` | A, U (`http: public`); U (`http: user`); S (any function) |

## `/chat/v1`

A person's token (**U**, with the anon key), or the service key with `user_id`. See [Chat](chat.md).

| Method | Path | Key |
|---|---|---|
| POST, GET | `/threads` (`?agent=`) | U, S |
| GET, DELETE | `/threads/{id}` | U, S |
| POST | `/threads/{id}/messages` (SSE with `Accept: text/event-stream`) | U, S |
| GET | `/threads/{id}/messages/{reply}/stream` | U, S |

## MCP and OAuth

| Method | Path | Key |
|---|---|---|
| POST | `/mcp` | M, G |
| GET | `/.well-known/oauth-protected-resource`, `/.well-known/oauth-protected-resource/mcp` | — |
| GET | `/.well-known/oauth-authorization-server` | — |
| POST | `/oauth/register`, `/oauth/token`, `/oauth/revoke` | — |
| GET | `/oauth/authorize` | — |
| GET | `/oauth/request`, POST `/oauth/consent` | S or a member (the consent page; only admins connect an app as an agent) |
| GET | `/oauth/grants` | S |
| DELETE | `/oauth/grants/{id}` | S |

An MCP client connects either **as an agent** (its changes go through that agent's runs and merge policy) or **as
the person consenting** (`"as": "member"`, optional `"role"` up to their own and `"read_only": true`). A person's
connection gets `whoami`, `describe_schema`, `api_reference`, `api_request` (any route here, as that member, checked
by their role on every call and written to the audit log) and, for admins, `execute_sql`.

## `/platform/v1`

| Method | Path | Key |
|---|---|---|
| GET | `/project`, `/tables`, `/logs`, `/stats?range=1h\|24h\|7d`, `/me` | S, T |
| POST | `/sql` | S, T admin |
| GET | `/database?schema=`, `/connection`, `/backups` | S, T |
| POST | `/backups` (both modes), `/backups/checkpoints` (chronos), `/backups/restore` (`{backup, confirm}` postgres; `{checkpoint \| at, confirm}` chronos) | S, T admin |
| DELETE | `/backups/{name}` | S, T admin |
| GET | `/backups/{name}/download`, `/backups/dump` (postgres mode) | S, T admin |
| GET | `/upgrade` (`?refresh=1` looks for the newest release now): the running, installed and newest versions, the `[upgrades]` settings, an upgrade under way and the last one | S, T admin |
| POST | `/upgrade` (`{version?, backup?}`: upgrade in the background, then restart on it; `202`), `/upgrade/restart` (restart on the `forkbase` installed now; `202`) | S, T admin |
| GET, POST | `/log-drains` ([observability](observability.md#log-drains)) | S, T (POST admin) |
| PATCH, DELETE | `/log-drains/{id}` | S, T admin |
| POST | `/log-drains/{id}/test` | S, T admin |
| GET, POST | `/branches` ([branches](branches.md)) | S, T (POST admin) |
| GET, DELETE | `/branches/{name}` | S, T (DELETE admin) |
| POST | `/branches/{name}/reset` (`{confirm: true}`), `/branches/{name}/merge` (`{dry_run}`) | S, T admin |
| GET | `/branches/{name}/keys` | S, T admin |
| any | `/b/{name}/...`: the branch's own API (its keys; this server's service key or a member is passed as the branch's) | the branch's |
| GET, POST | `/members` | S, T admin |
| PATCH, DELETE | `/members/{id}` | S, T admin |
| POST | `/members/{id}/key` | S, T admin |
| GET | `/audit?limit=&before=&actor=` | S, T |
| GET | `/migrations`, `/types?lang=typescript&schemas=` ([migrations](migrations.md)) | S, T |
| POST | `/migrations` | S, T admin |
| GET, POST | `/snippets?folder=&q=` ([snippets](dashboard.md#sql-snippets)) | S, T admin |
| GET, PATCH, DELETE | `/snippets/{id}` (owner changes and deletes) | S, T admin |
| GET, POST | `/sql/assist` ([assistant](dashboard.md#sql-assistant); SSE with `"stream": true`) | S, T admin |
| GET | `/reports/{kind}?range=1h\|24h\|7d`: `api`, `auth`, `storage`, `realtime`, `database`, `jobs`, `agents` ([reports](dashboard.md#reports)) | S, T |
| GET | `/vault/secrets`, `/vault/secrets/{id}` ([vault](vault.md); never a value) | S, T |
| POST | `/vault/secrets` | S, T admin |
| PATCH, DELETE | `/vault/secrets/{id}` | S, T admin |
| POST | `/vault/secrets/{id}/reveal` (audited) | S, T admin |
| GET | `/vault/keys` (the keys, and the [rotation](vault.md#rotating-the-key)'s progress) | S, T admin |
| POST | `/vault/keys/rotate` (202; audited) | S, T admin |
| GET | `/advisors?type=security\|performance`, `/advisors/security`, `/advisors/performance` ([advisors](advisors.md)) | S, T |

T is a [team member's key](dashboard.md#team) (`fbtm_`): viewers read, operators also decide runs and jobs, admins do
everything S does.

## Errors

| Where | Shape |
|---|---|
| `/rest/v1` | `{"code", "message", "details", "hint"}` (PostgREST's; Postgres SQLSTATE or `PGRST...`) |
| `/graphql/v1` | `{"data": null, "errors": [{"message", "locations"?}]}` with status 200 (GraphQL's); 401 without a valid key |
| `/auth/v1` | `{"error", "message"}` |
| `/storage/v1` | `{"statusCode", "error", "message"}` (Supabase Storage's); `/storage/v1/s3`: S3's `<Error><Code>` XML |
| `/agents/v1`, `/jobs/v1`, `/functions/v1`, `/platform/v1` | `{"code", "message", ...}`; a conflict adds `conflicts` |
| `/mcp` | JSON-RPC errors; a tool's failure is a result with `isError: true` |

| HTTP | Means |
|---|---|
| 400 | the request is wrong; `message` says how |
| 401 | no key or token, or it's invalid or expired |
| 403 | the key is valid but may not do this (e.g. needs the service key) |
| 404 | no such thing |
| 409 | a conflict: a run's rows changed, a run isn't in the state the call needs |
| 429 | too many sign-in attempts or emails |
| 503 | the database or the engine isn't answering |
