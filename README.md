# Chronobase

The self-hostable backend for agents and agentic apps.

Chronobase gives an app, and the AI agents that work inside it, one backend: a database, sign-in for people and
agents, an auto REST API, storage, realtime, an agent runtime with schedules and jobs, and the part no other backend
has: **every agent run works on its own fork of the data, policy decides what merges, people review the rest, and any
agent's change can be undone row by row.** It runs on a Postgres you already have, or on the Chronos engine.

> Status: **M0 (foundation)**. The server, both database modes, the bundled engine, Chronobase's schemas and health
> checks work. Auth, REST, storage, realtime, agents, runtime, MCP and the dashboard come in M1–M8 (see
> [docs/ROADMAP.md](docs/ROADMAP.md)).

## Run it

```bash
# over your Postgres 16+
chronobase init --db postgres --database-url postgres://user:pass@127.0.0.1:5432/app
chronobase start

# or with the Chronos engine as the database (needs `chronos` on PATH or CHRONOBASE_CHRONOS_BIN)
chronobase init --db chronos
chronobase start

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

## HTTP

| Route | |
|---|---|
| `GET /` | name, version, mode |
| `GET /health` | 200 when the database (and in chronos mode the engine) answers, 503 otherwise |
| `GET /metrics` | Prometheus text |

## Build and test

Through `ctest` on the shared build machine (see the parent CLAUDE.md): `ctest check` while coding, `ctest` to build
and run the related tests. The end-to-end tests need a Postgres (`CHRONOBASE_TEST_PG`, else the reference server on
port 5416) and the `chronos` engine; without them they say SKIPPED, unless `CHRONOBASE_E2E_REQUIRED=1`.

## Licence

[FSL-1.1-ALv2](LICENSE): source-available; each version becomes Apache-2.0 two years after its release.
