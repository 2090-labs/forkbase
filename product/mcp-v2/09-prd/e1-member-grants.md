# E1 Member grants + role gating
- Migration `crates/fb-db/migrations/0012_mcp_members.sql`: `mcp.grant_members`, `mcp.pending`.
- `oauth.rs`: consent accepts `as=member`, `role`, `read_only`, `features`; reject role > member role (400).
- Token resolve: member grant returns Principal::Member{member_id, cap, read_only, features}; effective role = min(cap, current); disabled member → 401.
AC: viewer grant never lists W tools; demoted admin's grant drops to new role on next call; agent grant unchanged (existing tests pass).
