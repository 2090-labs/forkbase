# TODOs

Findings left for later, each with where it came from.

## REST (Codex on PR #3, P2)

- **Column grants on writes:** `insert`/`update`/`delete` with `return=representation` use `returning *`
  (`crates/fb-rest/src/sql.rs`), so a role that may write a table but select only some of its columns gets 42501 even
  when `select=` names only those. Fix: return only the selected columns (and what embeds need).
- **Types in other schemas:** casts use the bare type name (`crates/fb-rest/src/schema.rs`, `type_of`), so an enum
  `app.status` in a served schema other than the search path's fails as `type "status" does not exist`. Fix: load
  `udt_schema` and qualify user-defined types (and array element types).

## Storage (Codex on PR #4, P2)

- **Listings over 10,000 files:** `list` reads at most `LIST_SCAN` rows under the prefix, then makes folders, sorts
  and pages in Rust, so a prefix with more files can't page past them and sorts only those. Fix: make the folders,
  order and page in SQL (`split_part` on the name after the prefix, `distinct`), or keyset paging.

## Agents (M4, from Codex on #5)

- P2: `GET /agents/v1/events?after=` pages by time alone; events in the same millisecond past a page break are skipped.
  Use an `(created_at, id)` cursor.

## Dashboard (M5, from Codex on #6)

- Approvals: the held tab reads up to 500 held runs (`status=held`); the merged, rejected and undone counts come from
  the newest 500 runs of any status. Past that, page with a cursor (`GET /runs?before=`) and take counts from
  `/platform/v1/project`.
- Table editor: an array or JSON value holding integers past 2^53 shows rounded (only a row's top-level values are
  kept exact); editing that one field writes the rounded value. Fix: a lossless parse for nested values, or edit such
  fields as raw text sent back with a cast.
- Table editor: generated columns are left out of a write only when untouched; mark them read-only (needs
  `is_generated` / `attgenerated` in the table metadata, checked on the engine's catalog too).
- P2: Logs, agent events: polls `GET /agents/v1/events?limit=1000` from the start, so past 1,000 events new ones stop
  showing. Advance an `after` cursor and keep the newest, or add a newest-first query on the server.
- P2: Storage: a folder listing that answers after the user moved to another folder replaces the new folder's list
  (`BucketView` is keyed by bucket, not prefix), so an action could target a same-named file in the wrong folder.
  Key the view by prefix, or drop responses whose prefix is no longer current.

## Jobs (M6, from Codex on #7, P2)

- **Deploy body limit:** `POST /jobs/v1/functions` reads the body with axum's default 2 MiB limit, so deploys between
  2 MiB and the 5 MiB file limit get 413 before validation. Fix: `DefaultBodyLimit::max(8 MiB)` on that route.

## MCP (M7, from Codex on #8, P2)

- **A retried `propose_run` reads as a conflict:** the tool (and the SDKs' `propose()`) turns every 409 into
  `{"status": "conflict"}`, but a run already merged or held also answers 409 (`not_open`). A client that lost the
  first response and retries is told to start over. Fix: map only the conflict code, and answer the run's own status
  for `not_open`.
