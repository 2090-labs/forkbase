-- The tool gateway: tools of upstream MCP servers (connections of kind `mcp`) that agents call through Forkbase.
-- Each tool's definition is pinned when an admin approves it: agents see the approved copy, and a sync that finds
-- the upstream definition changed disables the tool until it is approved again. Write tools run only after the
-- calling run merges, as actions on the channel `tool.<server>.<tool>`. Times are Unix milliseconds.

-- What the last sync of each MCP connection found.
create table gateway.mcp_servers (
    connection text primary key,
    -- `ok` or `failed`
    status text not null,
    error text,
    -- the server's `serverInfo` and protocol version, as JSON
    info text,
    synced_at bigint not null
);

-- A tool, `<connection>__<tool>`.
create table gateway.tools (
    id text primary key,
    server text not null,
    name text not null,
    -- the definition upstream gave at the last sync (name, title, description, inputSchema, outputSchema,
    -- annotations), as JSON, and its SHA-256 over canonical JSON
    def text not null,
    hash text not null,
    -- the definition an admin approved, and its hash: what agents see
    approved_def text,
    approved_hash text,
    approved_by text,
    -- `read` (called at once) or `write` (staged until the run merges); new tools are `write`
    kind text not null,
    enabled boolean not null,
    -- false once a sync no longer finds it upstream
    present boolean not null,
    first_seen bigint not null,
    updated_at bigint not null
);
create index tools_server on gateway.tools (server);

-- The tools each agent may call.
create table gateway.agent_tools (
    agent_id text not null,
    tool_id text not null,
    added_at bigint not null,
    primary key (agent_id, tool_id)
);
