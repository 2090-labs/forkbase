# Multiple projects in one install

One Forkbase install hosts many projects, the way one Supabase organisation holds many projects. Each project has its
own database, keys, auth users, storage, agents and jobs. Sign-in and the team are the install's: one login sees every
project.

## Decisions

**D1. The server the operator starts is the host and the `main` project.** No new `forkbase host` command: every
existing install (the installer, Docker, `forkbase start -b`, systemd units) becomes a host without a change. A
separate host process would need a second port, a second service file and a migration of the existing project.

**D2. Every other project is a Forkbase server of its own, a child process.** Its folder is
`<data>/projects/<name>/` (its `forkbase.toml`, secrets, keys, log and, in chronos mode, its engine's data). One
process per project keeps today's code unchanged (one `App` is one database) and isolates a crash or a migration to
one project. Children are started again when they end (1 s, doubling to 60 s), and stopped with the host.

**D3. Databases.** A chronos project runs its own engine (its own folder and port). A postgres project gets
`create database fb_<name>` on the host's Postgres server, with the host's URL and credentials; deleting the project
drops it (`with (force)`). A postgres host can make chronos projects when the engine is installed; a chronos host
can't make postgres ones (it has no Postgres server).

**D4. Children listen on 127.0.0.1 on a port picked at each start; they are reached through the host at
`/p/<name>/...`.** One public port for the whole install, no port allocator to keep, no firewall change. The host
forwards HTTP; WebSockets (realtime) are not forwarded in this version: apps that need realtime connect to the
child directly (its port is in `forkbase project list`). A project's public URL (`auth.external_url`) is
`<host>/p/<name>`.

**D5. Credentials across the boundary.** A dashboard member's key, or the host's service key, is checked by the
host's team gate against the path *inside* the project (so a viewer can't run SQL in any project) and is forwarded
as the child's service key. Any other credential (an app's anon key, a user's JWT, the project's own keys) goes
through untouched for the child to check. The host's member header is stripped: a child trusts nothing from it.
Members below admin never see a child's service key (`/platform/v1/project` is filtered by the same gate).

**D6. Sign-in and team stay on the host.** `/platform/v1/login`, `logout`, `me`, `members`, `audit` and `projects`
are the install's; everything else the dashboard calls goes to the selected project. The audit log records the full
path (`/p/shop/platform/v1/sql`), so it says which project.

**D7. The registry is a file:** `<data>/projects/projects.json` (name, database, created at, by). A project's name
is 2 to 32 lowercase letters, digits and dashes; `main` is taken. At most 50 projects. Creating and deleting are
admin-only and one at a time.

**D8. Children get none of the host's `FORKBASE_*` variables** (they could carry the host's secrets, database URL or
owner password); each reads only its own file. `FORKBASE_PROJECTS=off` inside a child, so projects aren't nested.

## Surfaces

- API: `GET /platform/v1/projects` (main, each project's status, size, URL; which databases can be made),
  `POST /platform/v1/projects {name, database}`, `POST /platform/v1/projects/{name}/restart`,
  `DELETE /platform/v1/projects/{name}`. Admin only.
- CLI: `forkbase project list|create <name> [--db]|delete <name> [--yes]`, against the running host (`--url`,
  `--service-key` as for `deploy`).
- Dashboard: a project switcher in the top bar (main, each project, All projects, New project); a Projects page
  (status, database, size, URL, created; open, restart, delete); New project dialog (name, database).

## Not in this version

WebSocket forwarding through the host; per-project member roles (a member's role applies to every project); moving a
project between installs; a separate port or domain per project.
