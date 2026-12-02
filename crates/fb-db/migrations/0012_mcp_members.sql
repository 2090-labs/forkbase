-- MCP grants a person makes for themself ("as me"), instead of for an agent: the client then works with that team
-- member's role, capped at `role` and, with `read_only`, to reads. `member_id` '' is the owner (the service key).
-- The member's current role is checked on every call, so taking a role down or turning a member off reaches the
-- grant at once. The grant's own `agent` is '' for these.
create table mcp.grant_members (
    grant_id text primary key references mcp.grants (id) on delete cascade,
    member_id text not null,
    role text not null,
    read_only boolean not null default false
);
