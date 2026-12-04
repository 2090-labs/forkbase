# Forkbase: what's missing in features and settings (2026-12-05)

Checked against the dashboard on `design/dashboard-v2` (34 pages), the server's routes, `docs/configuration.md`,
`docs/ROADMAP.md` and `TODOS.md`. Compared with Supabase (backend) and LangSmith (agent operations).

Labels: **UI** = the server can already do it, the dashboard can't. **Server** = needs Rust work, then UI.
Size: S under a day, M a few days, L a week or more.

## 1. Settings that only live in `forkbase.toml`

The dashboard edits auth settings (sign-in, sessions, redirect URLs, CORS, email, Google and GitHub) and nothing
else. All of these need a config edit and a restart:

| Area | Keys | Kind | Size |
|---|---|---|---|
| Agents | `run_ttl_s`, `hold_ttl_s`, `undo_window`, `default_policy`, `approver_emails`, snapshots (`snapshots`, `snapshot_rows`, `snapshot_days`, `snapshot_mask`) | Server (live settings store, like auth's) + UI | M |
| Jobs | `workers`, `trial_workers`, default and max timeout, memory, attempts, `log_bytes`, `keep_days` | Server + UI | M |
| Gateway | `actions` (auto/on/off), `allow_private_urls`, `retry_waits_s` | Server + UI | S |
| Storage | `file_size_limit`; backend and S3 shown read-only | Server + UI | S |
| REST | `schemas` served, `max_rows` | Server + UI | S |
| Observability | `retention_days`, OTLP endpoint, headers, service name | Server + UI | S |

The fastest version: one **Settings > Server** page that shows every effective value and where it came from (file,
variable, default), read-only. That is UI-only work over a new read endpoint (S), and it removes guessing. Editing
can follow per area.

## 2. Features the server has but the dashboard doesn't show

| Gap | Where it would go | Size |
|---|---|---|
| Replay a run (`/jobs/v1/replay`) | Runs pane: "Replay" beside Undo | S |
| Compare two runs (`/agents/v1/compare`) for agent runs, not just eval runs | Runs: select two, Compare | S |
| A run's snapshot (`/runs/{id}/snapshot`) | Run pane tab | S |
| Policy check outside the policy editor (`/policies/check`) | Approvals pane: "which rule held this" | S |

## 3. Missing features, backend side (vs Supabase)

| Gap | Why it matters | Kind | Size |
|---|---|---|---|
| **Security advisor**: tables without RLS, public buckets, policies that allow delete, missing FK indexes | Supabase's top production check; already planned as `get_advisors` in `product/mcp-v2` | Server + UI page | M |
| **Auth rate limits** (sign-in, sign-up, emails per hour) and IP forwarding | No brute-force protection today | Server + UI | M |
| **MFA (TOTP) for users** | Expected by any app with accounts | Server + UI | L |
| **MFA for team members** | Members hold admin keys; no second factor | Server + UI | M |
| **More sign-in providers** (Apple, Microsoft, generic OIDC) | Only Google and GitHub | Server + UI | M |
| **User sessions list and per-session sign-out** | Only "sign out everywhere" | Server + UI | S |
| **Migrations history** | SQL changes leave no record; `mcp_migrations` ledger is planned | Server + UI | M |
| **Extensions** list and enable | Postgres mode users expect it | Server + UI | S |
| **Scheduled backups** (Backups page makes them on demand only) | Self-hosters forget | Server + UI | M |
| **Service key rotation** (signing keys rotate, the service key doesn't) | A leaked service key means a redeploy | Server + UI | M |
| **Storage image transforms** (resize on read) | Common for app avatars | Server | M |

## 4. Missing features, agent side (vs LangSmith)

| Gap | Why it matters | Kind | Size |
|---|---|---|---|
| **Alerts**: run failure rate, held runs waiting over N hours, spend over budget, action failures, sent to Slack or a webhook | Nobody watches the dashboard; LangSmith alerts on error count and rate | Server + UI | M |
| **Spend and budget view per agent** (budgets exist in policies, spend exists on runs; no page joins them) | Cost is the first question an operator asks | UI | S |
| **Production runs to eval cases**: "Add to suite" from a run | Closes the loop from a bad run to a test; LangSmith's datasets from traces | Server + UI | M |
| **Review notes on a run** (a person's verdict and comment, beyond approve/reject) | Feedback for evals; LangSmith annotation queues | Server + UI | M |
| **Prompt and version history for declared agents** (diff between versions, roll back) | Versions exist on functions; no diff or rollback button | UI | S |

## 5. Known defects that hit the pages (from `TODOS.md`)

- Approvals counts come from the newest 500 runs; past that they're wrong.
- Agent events log stops showing new events after 1,000.
- Storage folder view can show a stale folder after a fast move.
- Table editor rounds integers past 2^53 inside JSON.

## Recommended order

1. **Settings > Server** read-only page (S). Every effective setting in one place.
2. **Spend and budget per agent** (S) and **Replay / Compare / Snapshot on runs** (S each). The server already has them.
3. **Security advisor** (M). Biggest trust win for production users.
4. **Alerts** (M). Makes held runs and failures reach people.
5. **Auth rate limits** and **member MFA** (M each). Production blockers.
6. Live-editable agents and jobs settings (M), then the rest by demand.

Sources: [Supabase security controls](https://supabase.com/blog/improved-security-controls),
[Supabase production checklist](https://supabase.com/docs/guides/deployment/going-into-prod),
[Supabase auth rate limits](https://supabase.com/docs/guides/auth/rate-limits),
[Supabase auth general configuration](https://supabase.com/docs/guides/auth/general-configuration),
[LangSmith alerts](https://blog.langchain.com/langsmith-alerts),
[LangSmith production monitoring and automations](https://blog.langchain.com/langsmith-production-logging-automations).
