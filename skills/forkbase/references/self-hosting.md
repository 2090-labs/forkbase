<!-- Generated from docs/self-hosting.md by docs/build-llms.sh: edit that file, not this one. -->

# Self-hosting

Forkbase is free to self-host under [FSL-1.1-ALv2](https://github.com/2090-labs/forkbase/blob/main/LICENSE): use it for your own apps and your company's; each
version becomes Apache-2.0 two years after its release. What the licence doesn't allow is offering Forkbase itself as
a competing hosted service.

## What you need

- A Linux or macOS machine. 1 vCPU and 1 GB of RAM run a small app; agents' worlds and jobs want more.
- **postgres mode**: Postgres 16 or later, anywhere Forkbase can reach. **chronos mode**: nothing else.
- The Chronos engine for agents (bundled in the Docker image).
- Node 22.6+ and/or Python 3 on the machine if you run [jobs](jobs.md).
- A TLS proxy (Caddy, nginx, a load balancer) in front. Forkbase serves plain HTTP.

## Docker

The image holds `forkbase` and the engine, runs as a non-root user, keeps its state in `/data`, and listens on
`0.0.0.0:8000`.

```bash
docker build -f deploy/Dockerfile -t forkbase .
```

Over your own Postgres:

```bash
POSTGRES_PASSWORD=$(openssl rand -hex 16) docker compose -f deploy/docker-compose.postgres.yml up -d
curl http://127.0.0.1:8000/health
docker compose -f deploy/docker-compose.postgres.yml exec forkbase forkbase keys
```

On the engine alone:

```bash
docker compose -f deploy/docker-compose.chronos.yml up -d
```

Both compose files publish port 8000 on the host's loopback only. Configure with `FORKBASE_*` variables (see
[Configuration](configuration.md)).

## A TLS proxy

Caddy, which gets the certificate itself:

```
api.myapp.com {
    reverse_proxy 127.0.0.1:8000
}
```

WebSockets (`/realtime/v1/websocket`) pass through as is. With nginx, forward `Upgrade` and `Connection` headers, and
set `X-Forwarded-For` so sign-in throttling sees real addresses.

Then set `auth.external_url` to `https://api.myapp.com`: tokens name it, and emailed links and OAuth point at it.

## systemd

```ini
# /etc/systemd/system/forkbase.service
[Unit]
After=network-online.target

[Service]
User=forkbase
WorkingDirectory=/etc/forkbase
Environment=FORKBASE_DATABASE_URL_FILE=/etc/forkbase/database-url
EnvironmentFile=-/etc/forkbase/env
ExecStart=/usr/local/bin/forkbase start
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

## Production checklist

- [ ] `auth.external_url` and `auth.site_url` set to `https://` addresses.
- [ ] Email is `smtp` (the default `log` writes sign-in links to the log).
- [ ] Secrets in variables or files readable by Forkbase's user only, not in `forkbase.toml`.
- [ ] The data folder is backed up. Its `secrets.json` signs the API keys and sessions and holds the engine's tokens;
      without it the old keys stop working.
- [ ] The service key is only on your servers. If it leaks, rotation alone doesn't stop it: `POST
      /auth/v1/admin/keys/rotate` (it answers the new `anon` and `service_role` keys and the new `kid`), put the new
      keys everywhere they're used, then `GET /auth/v1/admin/keys` and `POST /auth/v1/admin/keys/{kid}/retire` the
      old key, now `verifying`. Retiring ends every API key and session it signed.
- [ ] RLS is on for every table people reach with the anon key.
- [ ] Every agent has a merge policy you wrote; approvers get Slack or email.
- [ ] `/metrics` is scraped and `/health` is checked.
- [ ] Jobs run only code you trust.

## Several servers

Several Forkbase servers can share one database for more throughput or availability. Schedules fire once, jobs are
leased (a dead server's jobs go back in line), and realtime changes reach every server through `LISTEN`/`NOTIFY`. Give
them the same `secrets.json` (copy it from the first server's data folder): it holds the key the API keys and sessions
are signed with.

## Backups

- **postgres mode**: back up your Postgres as you do now (it holds your data and Forkbase's state), plus the data
  folder.
- **chronos mode**: stop Forkbase and copy the data folder, or back up with the engine's tools.
- **storage**: the local folder or your S3 bucket.

## Upgrades

Replace the binary (or image) and restart. Migrations run at start, are append-only, and never drop your data. Run
`forkbase migrate` first if several servers share the database.

## Monitoring

- `GET /health`: 200 when the database (and the engine) answer, 503 otherwise. The body has `status`, `version`,
  `mode`, `uptime_s`, `database` (pool) and `engine`.
- `GET /metrics`: Prometheus text.
- Logs on stderr; `FORKBASE_LOG=debug` for more.
