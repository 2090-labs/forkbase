# E2 Catalog dispatcher + read tools
- `crates/forkbase/src/mcp/catalog.rs`: rows {name, group, min_role, writes, confirm, method, path, args→request}.
- Dispatcher: oneshot through `http::router(app)` with grant's internal session; result wrapped untrusted.
- All read rows from 05 for every group. `?read_only=&features=` narrow only.
AC: each read tool returns same body as its route; audit row per call with actor member + `via=mcp`; both DB modes.
