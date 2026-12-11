<!-- Generated from docs/cli.md by docs/build-llms.sh: edit that file, not this one. -->

# CLI

```
forkbase [--config forkbase.toml] <command>
```

`--config` (or `FORKBASE_CONFIG`) names the configuration file for every command. Logs go to stderr; `FORKBASE_LOG`
sets their level.

## `forkbase init`

Writes a new `forkbase.toml` and makes the data folder's secrets. In a terminal it also asks for your dashboard
sign-in (an email, and a password typed twice without showing it); the first `forkbase start` makes that admin.

| Flag | |
|---|---|
| `--db postgres\|chronos` | the database mode (default `postgres`) |
| `--database-url <url>` | postgres mode: your database (or set `FORKBASE_DATABASE_URL` later) |
| `--force` | overwrite an existing file |

## `forkbase start`

Runs the migrations, starts the engine when needed, applies the merge policies, writes the API keys to the data
folder and serves. Stops cleanly on Ctrl-C or `SIGTERM`.

## `forkbase migrate`

Sets up or updates Forkbase's schemas in the database, then exits. `start` does this too; use `migrate` in a deploy
step that runs before the servers.

## `forkbase keys`

Prints the API keys written at the last start, as JSON: `{"anon": "...", "service_role": "..."}`.

## `forkbase start --background`, `forkbase stop`

`forkbase start --background` (`-b`) starts the server as a process of its own: it keeps running after the command
returns and after the terminal closes, writes its output to `<data>/forkbase.log` and its process id to
`<data>/forkbase.pid`, and returns once `/health` answers. `forkbase stop` stops the one started in this folder
(SIGTERM, then up to 30 seconds for it to stop the engine). A second `start` in the same folder says it is running
already.

## `forkbase uninstall`

Stops the Forkbase started in this folder, then deletes the `forkbase` binary and the `chronos` engine beside it,
after asking (`--yes` doesn't ask). Projects stay; `--purge` also deletes this folder's data folder (database, files,
keys) and `forkbase.toml`.

## `forkbase owner --email <address>`

Lets someone sign in to the dashboard with an email and a password. The password is read from standard input (one
line), so it stays out of the shell's history: `printf '%s\n' "$PASSWORD" | forkbase owner --email you@company.com`.
A new address becomes a team member (`--role admin` by default; `viewer` or `operator` otherwise); an existing one
gets the new password, and its other sign-ins end. Needs a running Forkbase (`--url`, `--service-key` as for
`deploy`).

## `forkbase project`

This install's projects (see [Dashboard, Projects](dashboard.md#projects)). Each has its own database, keys, users and
storage, and is reached at `<server>/p/<name>`. Against a running server (`--url`, `--service-key` as for `deploy`).

| | |
|---|---|
| `forkbase project list` | every project, its database, state and URL |
| `forkbase project create <name> [--db chronos\|postgres]` | make one (default: this server's mode) and wait until it runs; prints where its keys are |
| `forkbase project delete <name> [--yes]` | stop it and delete its folder, keys and database; asks you to type the name unless `--yes` |
| `forkbase project set <name> [--domain <host> \| --no-domain] [--listen <port> \| --no-listen]` | a domain the main server sends to the project, and a port it also answers on directly; restarts it |
| `forkbase project export <name> [-o <file>]` | write it as a `.tar.gz` (default `forkbase-<name>.tar.gz`): its folder and, on Postgres, a `pg_dump` of its database. It holds the project's keys and secrets |
| `forkbase project import <file> [--name <name>]` | make a project from an export, here or on another install, and start it |

A project's own keys are in `<data>/projects/<name>/api-keys.json`, and `forkbase --config <data>/projects/<name>/forkbase.toml keys`
prints them.

## `forkbase branch list|create|delete|reset|merge`

Dev branches of this project (see [Branches](branches.md)): each its own database, keys and URL `<server>/b/<name>`.
Against a running server (`--url`, `--service-key`).

| | |
|---|---|
| `forkbase branch list` | every branch, how it started, its state and URL |
| `forkbase branch create <name> [--from copy\|migrations]` | make one from a copy of main's data (default) or from main's migrations on an empty database, and wait until it runs |
| `forkbase branch delete <name> [--yes]` | stop it and delete its database, folder and keys |
| `forkbase branch reset <name> [--yes]` | make its database again from main, the way it was made; its data, users and keys are replaced |
| `forkbase branch merge <name> [--dry-run]` | apply the branch's migrations main doesn't have to main, in order; `--dry-run` runs each and rolls it back |

## `forkbase status`

`GET /health` on a running server; exits non-zero unless it's healthy. Run in a project's folder, it also says what the
server's last look for releases found (a newer release, a newer one installed than the server runs, a failed
upgrade), from the data folder, without asking the network.

| Flag | |
|---|---|
| `--url` | the server (`FORKBASE_URL`; default `http://127.0.0.1:8000`) |

## `forkbase upgrade`

Moves this install to the newest release (see [Upgrades](self-hosting.md#upgrades)): downloads and checks it, backs up
the database through the server here, puts the new `forkbase` (and the engine beside it) in place with the old ones
kept, and restarts the server here on them, then waits for it to answer as the new version. A new version that doesn't
start goes back to the old one by itself. Asks first; with nothing newer out, a server running an older version than
the one installed is restarted on it.

| Flag | |
|---|---|
| `--check` | only say what is installed, what runs and what is out |
| `--version <v>` | that release (`1.2.0` or `v1.2.0`) instead of the newest; not an older one |
| `--yes`, `-y` | don't ask |
| `--no-backup` | don't back up the database first |
| `--max-step patch\|minor\|major` | the largest step taken (default `major`); a newer release past it is only reported. For a scheduled `upgrade --yes` |
| `--rollback` | put back the binaries the last upgrade replaced (`.forkbase.prev`, `.chronos.prev`) and restart the server here on them |
| `--url`, `--service-key` | another server: it upgrades itself (`POST /platform/v1/upgrade`), and this follows it |

## `forkbase migration new|list|push`

Your app's schema as SQL files in `migrations/` (see [Migrations and types](migrations.md)).

| Command | |
|---|---|
| `migration new <name>` | writes an empty `migrations/<UTC timestamp>_<name>.sql` and prints its path |
| `migration list` | each migration: applied (when), pending, changed since it was applied, or on the server only |
| `migration push` | applies the pending ones in order, each in a transaction; stops at the first that fails |
| `migration push --dry-run` | runs each pending one and rolls it back |

Flags: `--dir` (default: `migrations` beside the configuration file), `--url`, `--service-key`.

## `forkbase gen types`

Prints the served schemas as TypeScript types for supabase-js (`createClient<Database>(...)`).

| Flag | |
|---|---|
| `--schema a,b` | these schemas (default: every one the REST API serves) |
| `--out <file>`, `-o` | write the file instead of printing it |
| `--lang` | `typescript` (the only one, for now) |
| `--url`, `--service-key` | the server and key |

## `forkbase deploy <path>`

Deploys a function to a running server: one `.ts`, `.js`, `.mjs` or `.py` file, or a folder (text files only;
`node_modules`, `.git`, `__pycache__`, `target`, `dist`, `venv` and dotfiles are left out). Each deploy is a new
version.

| Flag | |
|---|---|
| `--name` | the function's name (default: the file's or folder's name) |
| `--entry` | the file that's run, in a folder |
| `--agent` | each job works in a world of this agent and proposes when it ends well |
| `--cron "<expr>"` | also schedule it (UTC): `"*/5 * * * *"`, `@daily`, `@every 10m` |
| `--timeout-s`, `--memory-mb`, `--max-attempts` | limits |
| `--env NAME=value` | a variable for its processes (repeat it) |
| `--url`, `--service-key` | the server and key (`FORKBASE_URL`, `FORKBASE_SERVICE_KEY`; default: `server.listen` and the keys file in the data folder) |

## `forkbase invoke <name>`

Starts a job and prints it. Exits non-zero if the job failed.

| Flag | |
|---|---|
| `--payload '<json>'` | the job's input (default `null`) |
| `--wait <s>` | wait up to this long for it to end (default 30, at most 60) |
| `--url`, `--service-key` | as for `deploy` |

## `forkbase try <name>`

Runs an agent function once as a dry run, in a world that never merges, and prints what it changed, the effects it
would send and what its merge policy would decide. Exits non-zero if the job failed.

| Flag | |
|---|---|
| `--payload '<json>'` | the job's input (default `null`) |
| `--setup-sql '<sql>'` | written first, in a world the dry run's is forked from (repeat it) |
| `--version <n>` | run this version of the code (default: the deployed one) |
| `--wait <s>` | wait up to this long for it to end (default 120) |
| `--url`, `--service-key` | as for `deploy` |

## `forkbase eval [paths]`

Runs eval suites (default: `evals/*.toml`), each case a trial with expectations, and prints which pass. Exits 1 when
one fails. The file format is in [Dry runs, evals and replay](evals.md#evals).

| Flag | |
|---|---|
| `--junit <file>` | also write JUnit XML, for CI |
| `--timeout <s>` | the longest one run of a case may take (default 300) |
| `--push` | save the suites on the server instead of running them here: the dashboard's **Agents, Evals** runs them there |
| `--url`, `--service-key` | as for `deploy` |

## `forkbase replay <run>`

Runs a past run's job again as a trial, its changed rows put back as they were before it, and prints how the two
differ. Exits 0 when they are the same.

| Flag | |
|---|---|
| `--version <n>` | run this version of the function (default: the deployed one) |
| `--ignore <col,...>` | columns left out of the comparison (`updated_at`, `claims.decided_at`) |
| `--timeout <s>` | default 300 |
| `--url`, `--service-key` | as for `deploy` |

## `forkbase --version`, `forkbase help`
