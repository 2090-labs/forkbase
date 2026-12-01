-- MCP (OAuth 2.1 for MCP clients): the clients that registered themselves (RFC 7591), the codes a person's consent
-- made, the grants (one per consent: which agent the client works as, with which scopes) and their tokens. Tokens
-- and codes are kept as SHA-256 hashes. Only Chronobase's own connection reads these tables. Times are Unix
-- milliseconds; ids are made in Rust.
create schema if not exists mcp;

create table mcp.clients (
    id text primary key,
    name text not null,
    -- JSON array of the exact redirect URIs it registered
    redirect_uris text not null,
    created_at bigint not null
);

create table mcp.grants (
    id text primary key,
    client_id text not null references mcp.clients (id) on delete cascade,
    -- the agent the client works as
    agent text not null,
    -- space-separated: agent, jobs, offline_access
    scopes text not null,
    created_at bigint not null,
    last_used_at bigint,
    revoked_at bigint
);
create index mcp_grants_client on mcp.grants (client_id);

create table mcp.codes (
    hash text primary key,
    grant_id text not null references mcp.grants (id) on delete cascade,
    redirect_uri text not null,
    challenge text not null,
    expires_at bigint not null,
    used_at bigint
);

create table mcp.tokens (
    hash text primary key,
    grant_id text not null references mcp.grants (id) on delete cascade,
    -- access or refresh
    kind text not null,
    expires_at bigint not null,
    -- a refresh token once it was exchanged: presented again later, it was copied, and its grant ends
    used_at bigint
);
create index mcp_tokens_grant on mcp.tokens (grant_id);
