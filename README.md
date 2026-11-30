# Chronobase

The self-hostable backend for agents and agentic apps.

Chronobase gives an app, and the AI agents that work inside it, one backend: a database, sign-in for people and
agents, an auto REST API, storage, realtime, an agent runtime with schedules and jobs, and the part no other backend
has: **every agent run works on its own fork of the data, policy decides what merges, people review the rest, and any
agent's change can be undone row by row.** It runs on a Postgres you already have, or on the Chronos engine.

> Status: **M1 (auth)**. The server, both database modes, the bundled engine, health checks, and sign-in for the
> app's people (passwords, emailed links and codes, Google, GitHub, sessions, API keys, admin) work. REST, storage,
> realtime, agents, runtime, MCP and the dashboard come in M2–M8 (see [docs/ROADMAP.md](docs/ROADMAP.md)).

## Run it

```bash
# over your Postgres 16+
chronobase init --db postgres --database-url postgres://user:pass@127.0.0.1:5432/app
chronobase start

# or with the Chronos engine as the database (needs `chronos` on PATH or CHRONOBASE_CHRONOS_BIN)
chronobase init --db chronos
chronobase start

chronobase keys             # the API keys: anon (browsers), service_role (your servers only)
chronobase status           # GET /health
```

Docker:

```bash
POSTGRES_PASSWORD=$(openssl rand -hex 16) docker compose -f deploy/docker-compose.postgres.yml up -d
docker compose -f deploy/docker-compose.chronos.yml up -d
```

## Database modes

| | `postgres` | `chronos` |
|---|---|---|
| Holds the data | your Postgres (16 or later) | the bundled Chronos engine |
| Agent worlds (fork, merge, undo) | through the bundled engine, attached to your Postgres (M4) | native |
| Apps connect with | your Postgres URL | `postgres://…@127.0.0.1:54329/main` |

In chronos mode Chronobase turns the engine's `protect_main` off, so apps write `main` as they would a Postgres;
agents still work in worlds and merge.

## Configuration

`chronobase.toml` (made by `chronobase init`), with any setting overridden by a variable:

| Variable | Setting |
|---|---|
| `CHRONOBASE_CONFIG` | the file (default `chronobase.toml`) |
| `CHRONOBASE_DATA` | the data folder: secrets, the engine's database, logs (default `.chronobase`) |
| `CHRONOBASE_LISTEN` | `server.listen` (default `127.0.0.1:8000`) |
| `CHRONOBASE_DB` | `database.mode`: `postgres` or `chronos` |
| `CHRONOBASE_DATABASE_URL`, `CHRONOBASE_DATABASE_URL_FILE` | `database.url` (postgres mode) |
| `CHRONOBASE_POOL_SIZE` | `database.pool_size` (default 16) |
| `CHRONOBASE_CHRONOS_BIN` | `chronos.bin` |
| `CHRONOBASE_CHRONOS_PG_LISTEN` | `chronos.pg_listen` (default `127.0.0.1:54329`) |
| `CHRONOBASE_LOG` | log filter (default `info`) |
| `CHRONOBASE_EXTERNAL_URL` | `auth.external_url`: where this server is reached (tokens name it; links point at it) |
| `CHRONOBASE_SITE_URL` | `auth.site_url`: your app, where people return after links and social sign-in |
| `CHRONOBASE_REDIRECT_URLS`, `CHRONOBASE_ORIGINS` | `auth.redirect_urls`, `auth.origins` (comma-separated) |
| `CHRONOBASE_SIGNUPS`, `CHRONOBASE_PASSWORDS`, `CHRONOBASE_MAGIC_LINKS`, `CHRONOBASE_REQUIRE_VERIFIED` | `auth.*` switches |
| `CHRONOBASE_ACCESS_TTL_S` | `auth.access_ttl_s` (default 3600) |
| `CHRONOBASE_MAIL` | `auth.email.mode`: `log` (default), `smtp`, `file`, `off` |
| `CHRONOBASE_MAIL_FROM`, `CHRONOBASE_SMTP_HOST`, `CHRONOBASE_SMTP_PORT`, `CHRONOBASE_SMTP_USER`, `CHRONOBASE_SMTP_PASSWORD`, `CHRONOBASE_SMTP_TLS` | `auth.email.*` |
| `CHRONOBASE_GOOGLE_CLIENT_ID`, `CHRONOBASE_GOOGLE_CLIENT_SECRET`, `CHRONOBASE_GITHUB_CLIENT_ID`, `CHRONOBASE_GITHUB_CLIENT_SECRET` | `auth.google`, `auth.github` |

## HTTP

| Route | |
|---|---|
| `GET /` | name, version, mode |
| `GET /health` | 200 when the database (and in chronos mode the engine) answers, 503 otherwise |
| `GET /metrics` | Prometheus text |
| `/auth/v1/...` | sign-in for your app's people (below) |

## Auth

Every call sends an API key in the `apikey` header: `anon` from browsers and phones, `service_role` from your
servers only. A signed-in person also sends `Authorization: Bearer <access token>`. Access tokens are JWTs signed
EdDSA, checkable offline against `/auth/v1/.well-known/jwks.json`; refresh tokens rotate on every use, and a
spent one presented again ends its session.

| Route | |
|---|---|
| `POST /auth/v1/signup` | `{email, password, name?, data?, redirect_to?}`: a user, signed in, and a verification email |
| `POST /auth/v1/token?grant_type=password` | `{email, password}` |
| `POST /auth/v1/token?grant_type=refresh_token` | `{refresh_token}` |
| `POST /auth/v1/otp` | `{email, code_challenge, redirect_to?}`: emails a sign-in link and a six-digit code |
| `POST /auth/v1/token?grant_type=email_code` | `{email, code}` |
| `POST /auth/v1/token?grant_type=pkce` | `{auth_code, code_verifier}`: the `?code=` a link or social sign-in hands your page |
| `GET /auth/v1/authorize?provider=google\|github&code_challenge=&redirect_to=` | social sign-in |
| `POST /auth/v1/recover`, `POST /auth/v1/reset` | forgotten password: emails `?type=recovery&token=`, then `{token, password}` |
| `POST /auth/v1/resend` | another verification email |
| `GET /auth/v1/user`, `PUT /auth/v1/user` | who is signed in; change own password, name, `data` |
| `POST /auth/v1/logout?scope=local\|global\|others` | sign out |
| `/auth/v1/admin/users[/{id}]`, `/admin/invite`, `/admin/events`, `/admin/keys[/rotate]` | `service_role` only |

Emailed links and social sign-ins return to your page (`auth.site_url`, or an allowed `redirect_to`) with a
one-time `?code=` that only the PKCE `code_verifier` your page kept can redeem: tokens never travel in a URL.
Failed sign-ins are throttled (10 per 15 minutes per address, and per IP when a proxy sets `X-Forwarded-For`);
emails are capped at 5 of a kind per address per hour.

## Build and test

Through `ctest` on the shared build machine (see the parent CLAUDE.md): `ctest check` while coding, `ctest` to build
and run the related tests. The end-to-end tests need a Postgres (`CHRONOBASE_TEST_PG`, else the reference server on
port 5416) and the `chronos` engine; without them they say SKIPPED, unless `CHRONOBASE_E2E_REQUIRED=1`.

## Licence

[FSL-1.1-ALv2](LICENSE): source-available; each version becomes Apache-2.0 two years after its release.
