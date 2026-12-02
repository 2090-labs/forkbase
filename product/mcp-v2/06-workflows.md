# Workflows

## W1 — Connect (any client)
1. Person copies the server's MCP URL (`https://<host>/mcp`) from Dashboard, Settings, MCP (with per-client
   snippets: Claude Code `claude mcp add --transport http forkbase <url>`, Cursor/VS Code JSON, Codex TOML,
   claude.ai and ChatGPT "add custom connector").
2. Client gets 401 with resource metadata, registers itself (RFC 7591), opens `/oauth/authorize`.
3. Browser lands on the dashboard consent page. **New:** if not signed in, the email + password sign-in first.
4. Consent page asks **who the client acts as**: *Me (`admin`)* or *an agent* (today's choice). For "me", the
   person may lower it: role (≤ their own), read-only, feature groups. Shows the client's name and redirect.
5. Approve: code, token, tools listed according to the grant. Deny: `access_denied`.
State machine of a grant: `requested → (approved | denied)`, `approved → active → (expired → refreshed) | revoked`.
A member grant is also revoked when the member is turned off, removed, or drops below the granted role
(the effective role is `min(granted, current)` at every call).

## W2 — Ask (viewer and up)
`list_tables`, `execute_sql` (read-only transaction for viewers), `list_users`, `get_logs`, `get_stats` … Results
carry an untrusted-data wrapper.

## W3 — Change data or schema safely (admin)
1. `apply_migration {name, sql}` or `execute_sql` with writes.
2. **Forkbase twist:** in chronos mode the default is to do it in a run: the server starts a run for the member,
   applies the SQL in its world, returns the diff (`rows`, `summary`) and a `run` id; `merge_run` asks to merge.
   The merge goes through a policy named for people (`mcp-member`, default: merge when the person who asked is an
   admin and the change is under limits; else hold). In postgres mode it runs directly, in a transaction, after an
   elicitation confirm when it writes.
3. Audit entry names the member and the client.

## W4 — Decide held runs (operator and up)
1. `list_runs {status: held}` → `get_run` with diff and the policy's reasons.
2. `approve_run` / `reject_run` / `undo_run`: the server does **not** act. It returns a one-time approval link
   (the existing signed `/agents/v1/approvals/{token}` page) and, for clients that support elicitation, asks the
   person to confirm in the client. Either the click or the elicited "yes" decides; the tool reports the result.
   Server config `mcp.direct_decisions = true` lets an admin's grant act without the click (off by default).

## W5 — Set rules (admin)
"Hold any run that deletes more than 50 rows or touches payments" → `check_policy {policy, run?|recent}` shows what
it would have done on recent runs → `put_policy` (elicitation confirm) → audit. Agents never get these tools.

## W6 — Agent work (agent grant, unchanged)
`start_run → run_sql → run_changes → propose_run`; held means stop and tell the user.
