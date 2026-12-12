<!-- Generated from docs/configuration.md by docs/build-llms.sh: edit that file, not this one. -->

# Configuration

Forkbase reads `forkbase.toml` (made by `forkbase init`; another file with `--config` or `FORKBASE_CONFIG`), then
`FORKBASE_*` variables over it. **A variable always wins**, so a container can be set up with variables alone and no
file. Relative paths in the file are relative to the file's folder. Unknown keys are an error, so a typo never goes
unnoticed.

Keep secrets (database URL with a password, SMTP password, OAuth client secrets, S3 keys, the Slack URL) in
variables, not the file. `forkbase init` writes the file readable by its owner only.

## Top level

| Key | Variable | Default | |
|---|---|---|---|
| `data` | `FORKBASE_DATA` | `.forkbase` | the data folder: secrets, the engine's database, local storage |

## `[server]`

| Key | Variable | Default | |
|---|---|---|---|
| `listen` | `FORKBASE_LISTEN` | `127.0.0.1:8000` | address and port. Use `0.0.0.0:8000` in a container |

## `[database]`

| Key | Variable | Default | |
|---|---|---|---|
| `mode` | `FORKBASE_DB` | `postgres` | `postgres` or `chronos` |
| `url` | `FORKBASE_DATABASE_URL` | | postgres mode only: `postgres://` or `postgresql://`. Required there, refused in chronos mode |
| | `FORKBASE_DATABASE_URL_FILE` | | read the URL from a file (Docker secrets) |
| `pool_size` | `FORKBASE_POOL_SIZE` | `16` | connections to the database |

## The dashboard's first sign-in

Variables only, so a password never sits in `forkbase.toml`. At start, when no team member has this email, Forkbase
makes one (an admin) with this password. A restart never resets a password changed since. `forkbase init` asks for
them in a terminal instead, and the installer asks during setup.

| Variable | |
|---|---|
| `FORKBASE_OWNER_EMAIL` | the email the dashboard signs in with |
| `FORKBASE_OWNER_PASSWORD` | its password, 8 characters or more |
| `FORKBASE_OWNER_PASSWORD_FILE` | read the password from a file (Docker secrets) |

## `[chronos]`

| Key | Variable | Default | |
|---|---|---|---|
| `bin` | `FORKBASE_CHRONOS_BIN` | next to `forkbase`, then `PATH` | the engine program |
| `pg_listen` | `FORKBASE_CHRONOS_PG_LISTEN` | `127.0.0.1:54329` | chronos mode: where apps reach the database |

## `[auth]`

| Key | Variable | Default | |
|---|---|---|---|
| `external_url` | `FORKBASE_EXTERNAL_URL` | `http://<listen>` | where this server is reached from outside; tokens name it, links point at it. **Set it in production** |
| `site_url` | `FORKBASE_SITE_URL` | | your app; where people return after links and social sign-in |
| `redirect_urls` | `FORKBASE_REDIRECT_URLS` (commas) | `[]` | other allowed `redirect_to` targets (a URL allows the paths under it) |
| `origins` | `FORKBASE_ORIGINS` (commas) | `[]` | extra browser origins for CORS; `site_url`'s is always allowed |
| `signups` | `FORKBASE_SIGNUPS` | `true` | anyone may sign up (false: only people an admin makes or invites) |
| `passwords` | `FORKBASE_PASSWORDS` | `true` | email and password sign-in |
| `magic_links` | `FORKBASE_MAGIC_LINKS` | `true` | emailed links and codes |
| `require_verified` | `FORKBASE_REQUIRE_VERIFIED` | `false` | password sign-in waits for a verified address |
| `access_ttl_s` | `FORKBASE_ACCESS_TTL_S` | `3600` | access token (JWT) lifetime in seconds, 60 to 604800 |
| `session_ttl_s` | `FORKBASE_SESSION_TTL_S` | `0` | session lifetime from sign-in, in seconds; `0` or `"never"`: until sign-out (up to ten years) |
| `inactivity_ttl_s` | `FORKBASE_INACTIVITY_TTL_S` | `0` | a session not refreshed for this long ends; `0` or `"never"`: no timeout |
| `anonymous_sign_ins` | `FORKBASE_ANONYMOUS_SIGN_INS` | `false` | `POST /signup` with no email makes an anonymous user (supabase-js `signInAnonymously`) |

### `[auth.email]`

| Key | Variable | Default | |
|---|---|---|---|
| `mode` | `FORKBASE_MAIL` | `log` | `log`, `smtp`, `file` or `off` |
| `from` | `FORKBASE_MAIL_FROM` | `Forkbase <noreply@localhost>` | |
| `smtp_host` | `FORKBASE_SMTP_HOST` | | required for `smtp` |
| `smtp_port` | `FORKBASE_SMTP_PORT` | `587` | |
| `smtp_user` | `FORKBASE_SMTP_USER` | | |
| `smtp_password` | `FORKBASE_SMTP_PASSWORD` | | |
| `smtp_tls` | `FORKBASE_SMTP_TLS` | `starttls` | `starttls`, `tls` (port 465) or `none` (a relay on this machine) |
| `file` | `FORKBASE_MAIL_FILE` | | required for `file`; relative to the data folder |

### `[auth.google]`, `[auth.github]`

| Key | Variable | |
|---|---|---|
| `client_id` | `FORKBASE_GOOGLE_CLIENT_ID`, `FORKBASE_GITHUB_CLIENT_ID` | |
| `client_secret` | `FORKBASE_GOOGLE_CLIENT_SECRET`, `FORKBASE_GITHUB_CLIENT_SECRET` | |
| `auth_url`, `token_url`, `api_url` | | override the provider's endpoints (tests, compatible providers) |

A provider is on when it has both an id and a secret.

### `[auth.<provider>]`: Apple, Azure, GitLab and the rest

`apple`, `azure`, `gitlab`, `bitbucket`, `discord`, `facebook`, `twitter`, `slack`, `spotify`, `twitch`, `linkedin`,
`notion`, `zoom`, `keycloak`, `workos`, `figma`, `kakao`.

| Key | Variable | |
|---|---|---|
| `client_id` | `FORKBASE_<PROVIDER>_CLIENT_ID` | |
| `client_secret` | `FORKBASE_<PROVIDER>_CLIENT_SECRET` | |
| `url` | | the provider's own address: Azure's tenant, a self-hosted GitLab, a Keycloak realm |
| `scopes` | | scopes asked for instead of the provider's default (space separated) |
| `team_id`, `key_id` | | Apple: the team and the key the client secret is made from |
| `private_key` | `FORKBASE_APPLE_PRIVATE_KEY` | Apple: the `.p8` file's text |
| `auth_url`, `token_url`, `api_url`, `jwks_url` | | override the provider's endpoints (tests, compatible providers) |

On when it has an id and a secret (Apple: or a team id, key id and private key).

### `[auth.phone]`

| Key | Variable | Default | |
|---|---|---|---|
| `enabled` | `FORKBASE_PHONE` | `false` | phone sign-in: texted codes, and phone + password |
| `provider` | `FORKBASE_SMS_PROVIDER` | `log` | `twilio`, `twilio_verify`, `messagebird`, `vonage`, or `log` (the server's log: development only) |
| `twilio_account_sid` | `FORKBASE_TWILIO_ACCOUNT_SID` | | |
| `twilio_auth_token` | `FORKBASE_TWILIO_AUTH_TOKEN` | | |
| `twilio_message_service_sid` | `FORKBASE_TWILIO_MESSAGE_SERVICE_SID` | | a Messaging Service SID (`MG...`) or the sending number |
| `twilio_verify_service_sid` | `FORKBASE_TWILIO_VERIFY_SERVICE_SID` | | for `twilio_verify` |
| `messagebird_access_key` | `FORKBASE_MESSAGEBIRD_ACCESS_KEY` | | |
| `messagebird_originator` | `FORKBASE_MESSAGEBIRD_ORIGINATOR` | | |
| `vonage_api_key` | `FORKBASE_VONAGE_API_KEY` | | |
| `vonage_api_secret` | `FORKBASE_VONAGE_API_SECRET` | | |
| `vonage_from` | `FORKBASE_VONAGE_FROM` | | |
| `template` | | `Your code is {{ .Code }}` | the text |
| `otp_ttl_s` | | `300` | how long a code lasts, 30 to 86400 |
| `max_frequency_s` | | `60` | the least time between two codes to a number, up to 3600 |
| `test_otp` | `FORKBASE_SMS_TEST_OTP` | | `number=code` pairs (commas): these numbers get that code, never texted |
| `api_url` | | | the provider's API address, for a stand-in in tests |

SSO providers are not configuration: add them in the dashboard (**Auth, SSO**) or at `/auth/v1/admin/sso/providers`.
### `[auth.mfa]`

| Key | Variable | Default | |
|---|---|---|---|
| `totp` | `FORKBASE_MFA_TOTP` | `true` | people may add an authenticator app (`/auth/v1/factors`) and verify its codes |
| `max_factors` | | `10` | most factors one person may have, 1 to 50 |

### `[auth.captcha]`

| Key | Variable | Default | |
|---|---|---|---|
| `provider` | `FORKBASE_CAPTCHA_PROVIDER` | | `hcaptcha` or `turnstile`; empty: no captcha |
| `secret` | `FORKBASE_CAPTCHA_SECRET` | | the provider's secret key; required with a provider |
| `verify_url` | | the provider's | its verify endpoint (tests, proxies) |

### `[auth.hooks.custom_access_token]`, `[auth.hooks.send_email]`, `[auth.hooks.send_sms]`, `[auth.hooks.before_user_created]`

| Key | Variable | Default | |
|---|---|---|---|
| `url` | `FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_URL`, `FORKBASE_HOOK_SEND_EMAIL_URL`, `FORKBASE_HOOK_SEND_SMS_URL`, `FORKBASE_HOOK_BEFORE_USER_CREATED_URL` | | your endpoint; empty: the hook is off |
| `secret` | `FORKBASE_HOOK_CUSTOM_ACCESS_TOKEN_SECRET`, `FORKBASE_HOOK_SEND_EMAIL_SECRET`, `FORKBASE_HOOK_SEND_SMS_SECRET`, `FORKBASE_HOOK_BEFORE_USER_CREATED_SECRET` | | `v1,whsec_<base64>`, signs each call; required with a URL |
| `timeout_ms` | | `5000` | how long to wait for the answer, 100 to 30000 |

Every setting in these sections can also be changed in the dashboard (**Authentication, Settings**); secrets are
sealed with the instance's key there. See [Auth](auth.md#multi-factor-sign-in).

## `[rest]`

| Key | Variable | Default | |
|---|---|---|---|
| `schemas` | `FORKBASE_REST_SCHEMAS` (commas) | `["public"]` | schemas served; the first is the default. Forkbase's own and system schemas are refused |
| `max_rows` | `FORKBASE_MAX_ROWS` | `1000` | most rows one read returns |

## `[realtime]`

| Key | Variable | Default | |
|---|---|---|---|
| `tables` | `FORKBASE_REALTIME_TABLES` (commas) | `[]` | tables whose changes are sent: `schema.table` or `table`; one not made yet sends changes once it is |
| `private_only` | `FORKBASE_REALTIME_PRIVATE_ONLY` | `false` | only private channels may be joined (the dashboard's choice, if set, wins) |
| `presence_limit` | `FORKBASE_REALTIME_PRESENCE_LIMIT` | `1000` | most clients tracked in one channel's presence (1 to 100000) |

## `[storage]`

| Key | Variable | Default | |
|---|---|---|---|
| `backend` | `FORKBASE_STORAGE_BACKEND` | `local` | `local` or `s3` |
| `path` | `FORKBASE_STORAGE_PATH` | `storage` (in the data folder) | local backend's folder |
| `file_size_limit` | `FORKBASE_FILE_SIZE_LIMIT` | `52428800` (50 MiB) | bytes |
| `s3_bucket` | `FORKBASE_S3_BUCKET` | | required for `s3` |
| `s3_region` | `FORKBASE_S3_REGION` | `AWS_REGION`, then `us-east-1` | |
| `s3_endpoint` | `FORKBASE_S3_ENDPOINT` | | for S3-compatible services (path-style requests) |
| `s3_access_key_id` | `FORKBASE_S3_ACCESS_KEY_ID` | `AWS_ACCESS_KEY_ID` or the machine's role | |
| `s3_secret_access_key` | `FORKBASE_S3_SECRET_ACCESS_KEY` | `AWS_SECRET_ACCESS_KEY` | |
| `image_transformation` | `FORKBASE_IMAGE_TRANSFORMATION` | `true` | `/storage/v1/render/image` |
| `image_max_input_bytes` | `FORKBASE_IMAGE_MAX_INPUT_BYTES` | `26214400` (25 MiB) | the largest stored image a transformation reads |
| `image_max_dimension` | `FORKBASE_IMAGE_MAX_DIMENSION` | `2500` | the largest width or height made (16 to 16384) |
| `upload_expiry_s` | `FORKBASE_UPLOAD_EXPIRY_S` | `86400` | unfinished resumable and S3 multipart uploads are removed after this |
| `s3_protocol` | `FORKBASE_S3_PROTOCOL` | `true` | the S3-compatible endpoint at `/storage/v1/s3` |

## `[agents]`

| Key | Variable | Default | |
|---|---|---|---|
| `policies` | `FORKBASE_POLICIES` | `policies` (beside the file) | folder of `<name>.toml` merge policies |
| `default_policy` | `FORKBASE_DEFAULT_POLICY` | `forkbase_default` | policy for agents that name none |
| `run_ttl_s` | `FORKBASE_RUN_TTL_S` | `3600` | how long a run may work (at least 10) |
| `hold_ttl_s` | `FORKBASE_HOLD_TTL_S` | `604800` | how long a held run waits for a person (at least 60) |
| `refresh_every_s` | `FORKBASE_REFRESH_EVERY_S` | `60` | postgres mode: how often the engine's copy takes Postgres's rows |
| `undo_window` | `FORKBASE_UNDO_WINDOW` | `7 days` | chronos mode: how far back merges can be undone |
| `slack_webhook_url` | `FORKBASE_SLACK_WEBHOOK_URL` | | `https://` Slack incoming webhook for held runs |
| `approver_emails` | `FORKBASE_APPROVER_EMAILS` (commas) | `[]` | who is emailed an approval link |
| `snapshots` | | `true` | keep what each live run changed when it is proposed (trials' are always kept) |
| `snapshot_rows` | | `500` | the most changed rows a snapshot keeps (the rest are counted) |
| `snapshot_days` | `FORKBASE_SNAPSHOT_DAYS` | `30` | snapshots are deleted after this (0: kept) |
| `snapshot_mask` | | `[]` | columns a snapshot never keeps the values of: `["users.email"]` |

## `[jobs]`

| Key | Variable | Default | |
|---|---|---|---|
| `enabled` | `FORKBASE_JOBS` | `true` | this server runs jobs |
| `workers` | `FORKBASE_JOB_WORKERS` | `4` | jobs at once (1 to 256) |
| `trial_workers` | `FORKBASE_TRIAL_WORKERS` | `2` | trial jobs (dry runs, eval cases, replays) at once, apart from `workers` |
| `node_bin` | `FORKBASE_NODE_BIN` | `node` on `PATH` | `.ts` needs Node 22.6+ |
| `python_bin` | `FORKBASE_PYTHON_BIN` | `python3` on `PATH` | |
| `timeout_s` | | `300` | a function's default time limit |
| `max_timeout_s` | | `3600` | the most a function may ask for |
| `memory_mb` | | `512` | default memory (at least 64) |
| `max_memory_mb` | | `4096` | the most a function may ask for |
| `max_attempts` | | `3` | default attempts (1 to 100) |
| `log_bytes` | | `65536` | output kept per attempt (at least 1024) |
| `keep_days` | | `30` | finished jobs are deleted after this (0: kept) |

## `[gateway]`

[Connections and actions](gateway.md).

| Key | Variable | Default | |
|---|---|---|---|
| `account_calls_per_minute` | | `60` | requests one person's [account](gateway.md#peoples-own-accounts) at one provider makes in a minute, across runs: past it a read is refused (429) and a write waits. `0`: no limit |
| `account_max_read_bytes` | | `65536` | the most of a provider's answer a read with a person's account gives the run |
| `actions` | `FORKBASE_GATEWAY_ACTIONS` | `auto` | Forkbase sends `slack.post`, `email.send` and `http.request` effects after a merge: `auto` (unless a webhook listens for them), `on`, `off` |
| `allow_private_urls` | `FORKBASE_ALLOW_PRIVATE_URLS` | `false` | connections may reach private, loopback and link-local addresses (one connection can allow it alone: `allow_private`) |
| `assistant_model` | `FORKBASE_ASSISTANT_MODEL` | | the [SQL assistant](dashboard.md#sql-assistant)'s model: `connection/model` (or a model name when one model connection exists). Unset: the only model connection, `claude-sonnet-5-5` on Anthropic |
| `retry_waits_s` | | `[60, 300, 1800, 7200, 21600]` | seconds before each try again of an action that may go through later; one try more than the list is long |

## `[backups]`

[Backups](self-hosting.md#backups), in both modes. Log drains are set in the dashboard or the API, not here.

| Key | Variable | Default | |
|---|---|---|---|
| `schedule` | `FORKBASE_BACKUP_SCHEDULE` | | cron (5 fields, UTC) for scheduled backups; unset: none |
| `retain` | `FORKBASE_BACKUP_RETAIN` | `7` | scheduled backups kept (at least 1); manual and pre-restore ones are never deleted by it |
| `destination` | `FORKBASE_BACKUP_DESTINATION` | `local` | `local` (`<data>/backups/`) or `s3` |
| `s3_bucket` | `FORKBASE_BACKUP_S3_BUCKET` | `storage.s3_bucket` | the bucket, with `[storage]`'s S3 region, endpoint and credentials |
| `s3_prefix` | `FORKBASE_BACKUP_S3_PREFIX` | `forkbase-backups/` | the folder in the bucket |

## `[upgrades]`

[Upgrades](self-hosting.md#upgrades): looking for newer releases, and installing them without a person. Only the main
server does either; a project's or a branch's own server doesn't.

| Key | Variable | Default | |
|---|---|---|---|
| `check` | `FORKBASE_UPGRADES_CHECK` | `true` | look for a newer release about once a day (the first look 5 minutes after start); the server logs one it finds, and `forkbase status` and the dashboard say so. Off: nothing is asked of the network |
| `auto` | `FORKBASE_UPGRADES_AUTO` | `off` | the largest step the server takes by itself: `off`, `patch`, `minor` or `major` (it acts on what `check` finds, so needs it on). A newer release past it is only reported |
| `window` | `FORKBASE_UPGRADES_WINDOW` | `03:00-05:00` | when an automatic upgrade may start, `HH:MM-HH:MM` in UTC (it may cross midnight) |
| `backup` | `FORKBASE_UPGRADES_BACKUP` | `true` | back up the database (a `pre-upgrade` backup, see `[backups]`) before an upgrade; an upgrade whose backup fails doesn't happen |
| `releases_url` | `FORKBASE_RELEASES_URL` | `https://github.com/2090-labs/forkbase/releases` | where releases are read from: a mirror holding `latest/download/install.sh` and `download/<tag>/<file>` |
| `engine_releases_url` | `FORKBASE_ENGINE_RELEASES_URL` | `https://github.com/2090-labs/Chronos-DB/releases` | the same for the engine |

## `[observe]`

The [run ledger and OpenTelemetry export](observability.md).

| Key | Variable | Default | |
|---|---|---|---|
| `retention_days` | `FORKBASE_LEDGER_DAYS` | `30` | ledger entries older than this are deleted, daily (0: kept) |
| `sql_text_bytes` | | `4000` | SQL text kept per entry; longer is cut and marked |
| `otlp_endpoint` | `FORKBASE_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_ENDPOINT` | | OTLP/HTTP base URL (`/v1/traces`, `/v1/metrics` are added); unset: nothing is exported |
| `otlp_headers` | `OTEL_EXPORTER_OTLP_HEADERS` (commas) | `[]` | `name=value` headers sent with every export |
| `service_name` | `OTEL_SERVICE_NAME` | `forkbase` | the exported `service.name` |
| `metrics_every_s` | | `60` | how often metrics are exported (at least 1) |

## Other variables

| Variable | |
|---|---|
| `FORKBASE_CONFIG` | the configuration file |
| `FORKBASE_OWNER_EMAIL`, `FORKBASE_OWNER_PASSWORD` (or `FORKBASE_OWNER_PASSWORD_FILE`) | the dashboard's first admin, made at start when no member has that email (a restart never changes a password); variables only |
| `FORKBASE_PROJECTS` | `off` stops this server making or running other projects (default on; set off inside a project's own server) |
| `FORKBASE_BIN` | the forkbase program projects run (default: the one running) |
| `FORKBASE_LOG` | log filter, as `RUST_LOG`: `info` (default), `debug`, `forkbase=debug,fb_agents=trace` |
| `FORKBASE_PG_DUMP`, `FORKBASE_PG_RESTORE` | the `pg_dump` and `pg_restore` backups, restores and branch copies run (postgres mode); default: the newest of the server's major version or later on `PATH` or in the usual install folders |
| `FORKBASE_URL`, `FORKBASE_SERVICE_KEY` | the CLI's `status`, `deploy` and `invoke`: which server, with which key |

## A production file

```toml
data = "/var/lib/forkbase"

[server]
listen = "127.0.0.1:8000"          # behind a TLS proxy

[database]
mode = "postgres"                   # url from FORKBASE_DATABASE_URL_FILE
pool_size = 32

[auth]
external_url = "https://api.myapp.com"
site_url = "https://myapp.com"
redirect_urls = ["https://myapp.com/auth/callback"]
require_verified = true

[auth.email]
mode = "smtp"
from = "My App <noreply@myapp.com>"
smtp_host = "smtp.postmarkapp.com"  # password from FORKBASE_SMTP_PASSWORD

[storage]
backend = "s3"
s3_bucket = "myapp-files"
s3_region = "eu-west-1"

[agents]
approver_emails = ["ops@myapp.com"] # Slack URL from FORKBASE_SLACK_WEBHOOK_URL

[jobs]
workers = 8
```
