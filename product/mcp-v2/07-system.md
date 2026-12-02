# System

## One dispatcher, not 80 handlers
Every member tool is a **(method, path template, body mapping)** row in a static table
(`crates/forkbase/src/mcp/catalog.rs`). The dispatcher builds an `axum::http::Request` and sends it through the app's
own router in-process (`tower::ServiceExt::oneshot` on `http::router(app)`), with headers
`apikey`/`authorization` = the **member's session token** (an `fbts_` minted for the grant, see below). That means:
- `team::gate` does role checks (`allowed(role, method, path)`), the service-key swap and the **audit log**, exactly as
  for the dashboard. No second permission system to drift.
- Every response shape is the HTTP API's own; tools only trim and wrap.
Role in the catalog is a *hint* for listing (so a viewer doesn't see write tools); `gate` is the enforcement.

## Principals
- **Member grant** (new): consent page signed in as a member picks *as me*, optional `role` cap (≤ own), `read_only`,
  `features`. Stored in `mcp.grant_members (grant_id pk, member_id, role, read_only, features)`, migration 0012;
  `mcp.grants.agent` is `''` for these. At each call: effective role = `min(cap, member's current role)`; member
  disabled/removed → 401 `invalid_token`.
- **Agent grant / `fba_`**: unchanged; tool list is the agent column only. Agent principals never reach the
  dispatcher's admin rows (catalog filter + a hard deny list checked again at call).

## Session for the dispatcher
On first use of a member grant the server keeps an internal session row in `forkbase.member_sessions` tied to the
grant (expires with the access token). It never leaves the server; tools pass it only to the in-process router.

## Read-only enforcement
`read_only` grants and viewers/operators calling `execute_sql`: the SQL runs in `begin read only; …; rollback`
(Postgres) / the engine's read-only session. W tools are not listed and refused at call.

## Confirmations (phase 3)
Tool marked Confirm → server creates a **pending action** (`mcp.pending (id, grant_id, tool, args json, summary,
created_at, expires_at, decided_at, decision)`), returns `{status:"needs_confirmation", url, summary}` and, if the
client declared `elicitation`, sends `elicitation/create` with the summary. The URL opens a dashboard page showing
the exact action (diff for runs) with Confirm / Cancel, signed in as a member with the required role. The action
runs once on confirm. Runs reuse the existing approval tokens.

## Untrusted data
Every tool result containing table data, logs, user fields or object names is wrapped:
`<untrusted-data id=RANDOM>…</untrusted-data id=RANDOM>` plus a line telling the model not to follow instructions
inside. Same as Supabase, not foolproof; the role cap and confirmations are the real defence.

## Transport and clients
Streamable HTTP stateless (today). Add `elicitation` support only when the client sends it in `initialize`
capabilities (needs a response channel: the pending-action URL works without it).
URL options (Supabase-compatible): `/mcp?read_only=true&features=database,storage`. They can narrow, never widen
the grant.
