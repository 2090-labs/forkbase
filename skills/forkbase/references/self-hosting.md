<!-- Generated from docs/self-hosting.md by docs/build-llms.sh: edit that file, not this one. -->

# Self-hosting

Forkbase is free to self-host under [FSL-1.1-ALv2](https://github.com/2090-labs/forkbase/blob/main/LICENSE): use it for your own apps and your company's; each
version becomes Apache-2.0 two years after its release. What the licence doesn't allow is offering Forkbase itself as
a competing hosted service.

## Before you start

- [Requirements](requirements.md): platforms, memory, processor and disk for each kind of use, ports, and the
  software each part needs.
- [Install](install.md): the install script, every option, a server install into `/usr/local/bin`, installing by
  hand, upgrades and removal.
- [Docker](docker.md): the published image, `docker run`, Compose for both database modes, backups and upgrades in
  containers.

This page covers what comes after: a TLS proxy, systemd, the production checklist, several servers, backups,
upgrades and monitoring.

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

After installing into `/usr/local/bin`, give Forkbase its own user and folder:

```bash
sudo useradd --system --home /var/lib/forkbase --create-home forkbase
sudo install -d -o forkbase -m 700 /etc/forkbase
cd /etc/forkbase && sudo -u forkbase env FORKBASE_DATA=/var/lib/forkbase forkbase init --db chronos
# postgres mode: --db postgres, and the database URL in /etc/forkbase/database-url (owner-only)
```

```ini
# /etc/systemd/system/forkbase.service
[Unit]
After=network-online.target

[Service]
User=forkbase
WorkingDirectory=/etc/forkbase
Environment=FORKBASE_DATA=/var/lib/forkbase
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

The dashboard's **Database, Backups** (or `/platform/v1/backups`) makes, lists, downloads and deletes backups in both
modes, by hand or on a schedule:

```toml
[backups]
schedule = "0 3 * * *"      # cron, UTC; unset: no scheduled backups
retain = 7                  # scheduled backups kept; older ones are deleted (manual ones never)
destination = "local"       # or "s3": the bucket below, with storage's S3 credentials and endpoint
s3_bucket = "my-backups"    # default: storage.s3_bucket
s3_prefix = "forkbase-backups/"
```

- **postgres mode**: a backup is `pg_dump --format=custom --no-owner` of the whole database (your tables and
  Forkbase's), a `<data>/backups/<time>-<kind>.dump` file (or the same name in the bucket). It needs the Postgres
  client tools of the server's major version or newer: Forkbase looks on `PATH`, in the usual install folders
  (`/usr/lib/postgresql/*/bin`, Homebrew, Postgres.app), or `FORKBASE_PG_DUMP` / `FORKBASE_PG_RESTORE`; without them
  the page and the API say what to install. **Restore** (`POST /platform/v1/backups/restore {"backup": "<name>",
  "confirm": true}`) first makes a `pre-restore` backup of the database as it is, then runs `pg_restore --clean
  --if-exists --single-transaction` into the same database: all of it goes back, or nothing does. Apps may see errors
  while it runs. Point-in-time recovery stays your Postgres host's job (WAL archiving, your provider's PITR).
- **chronos mode**: a backup copies the engine's folder while it serves into `<data>/backups/<time>-<kind>` (on S3, and
  when downloaded, a `.tar.gz` of it). main also keeps its history: restore it to a checkpoint or a time from the same
  page. To start from a backup folder, stop Forkbase, put it in place of `<data>/chronos/db` (extract the `.tar.gz`
  there), and start it.
- A backup's name says its kind: `manual`, `scheduled` or `pre-restore`. One backup or restore runs at a time.
- Copy the data folder off the server too: `secrets.json` holds the key the signing keys are sealed with.
- `GET /platform/v1/backups/dump` still streams a `pg_dump` straight to you, without keeping it.
- **storage**: the local folder or your S3 bucket.

## Upgrades

Run the installer again (it installs the latest release, or `FORKBASE_VERSION`), or rebuild the image, then restart.
Read the release's notes first: [releases](https://github.com/2090-labs/forkbase/releases). Migrations run at start, are append-only, and never drop your data. Run
`forkbase migrate` first if several servers share the database.

## Monitoring

- `GET /health`: 200 when the database (and the engine) answer, 503 otherwise. The body has `status`, `version`,
  `mode`, `uptime_s`, `database` (pool) and `engine`.
- `GET /metrics`: Prometheus text, with agent runs' counters and tool durations.
- Each agent run's steps: `GET /agents/v1/runs/{id}/ledger`, and as OpenTelemetry traces with
  `FORKBASE_OTLP_ENDPOINT`. See [Observability](observability.md).
- Logs on stderr; `FORKBASE_LOG=debug` for more.
