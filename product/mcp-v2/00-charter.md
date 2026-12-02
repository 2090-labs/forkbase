# Forkbase MCP v2 — Charter

## The bet
Today Forkbase's MCP lets an AI client work **as one agent**: it forks the data, changes it, and proposes a merge.
That is the safe half. The other half, running the whole backend by talking to it ("hold any run that deletes more
than 50 rows", "add a `plan` column and backfill it", "who signed up today?", "make the avatars bucket public"),
still needs the dashboard or the service key. MCP v2 makes **every Forkbase feature reachable from any MCP client**
(Claude Code, Cursor, Codex, ChatGPT, claude.ai, VS Code), **as a person with a role**, so the same role-based
access, audit log and approval rules that guard the dashboard guard the AI. Supabase's MCP proved developers want
this; it gives the AI the whole project behind one personal token. Forkbase's edge is that it doesn't have to: an AI
acting for a viewer can only read, an operator's can decide runs only through a person, and an agent can never edit
its own rules or approve its own work.

## Scope (v1 of the v2)
- Two kinds of MCP caller: a **member** (signs in with email + password, gets their team role: viewer, operator,
  admin) and an **agent** (today's mode, unchanged).
- Tools for every feature group: database, schema changes, auth users, storage, realtime, agents and runs, merge
  policies, approvals, jobs/functions/schedules/triggers, webhooks, team and audit, backups, logs and stats, keys,
  docs.
- Role gating by the same rule table the dashboard uses (`team::allowed`), audited the same way.
- Per-connection narrowing, as Supabase does: `read_only`, `features=` groups, chosen at consent and in the URL.
- Dangerous decisions (approve/reject/undo a run, delete users, restore a backup, rotate keys, remove members) need a
  human click: the tool returns a link (or an MCP elicitation) instead of acting.
- One-click connect instructions per client on the dashboard.

## Non-goals
- No hosted multi-project "account" MCP (Supabase's `list_projects`, `create_project`, costs). Forkbase is
  self-hosted, one server = one project.
- No billing tools. No branching beyond what worlds/runs already are.
- No MCP for app end users (anon/user keys). MCP is for the people and agents who run the backend.
- No new auth system: members, roles and sessions from 0.2.1 are reused.

## Success metrics
- Every `/platform`, `/agents`, `/jobs`, `/storage`, `/auth/v1/admin`, `/realtime` admin route has an MCP tool or a
  written reason it doesn't (coverage table in 05-features).
- A viewer's MCP connection cannot change anything (test proves every write tool refuses).
- An agent connection cannot call any policy, approval, member or key tool (test).
- Connect-to-first-answer under 2 minutes in Claude Code and claude.ai.

## Hard constraints
- Works in both database modes (postgres, chronos). Migrations append-only, plain DDL.
- Stateless Streamable HTTP (today's transport) keeps working; no sessions required.
- The service key never leaves the server; MCP callers never see it.
- Never say "open source" (FSL).
