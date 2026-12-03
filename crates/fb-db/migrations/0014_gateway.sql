-- The gateway: credentials agents use through Forkbase, and the actions Forkbase performs after a run merges.

-- Connections: one per credential, by name. `sealed` is the secret fields as JSON, sealed with a key made from the
-- instance's secret; `meta` is the fields that aren't secret (base URL, team id, header name), as JSON. Times are Unix
-- milliseconds; `last_used_at` is updated at most once a minute.
create schema gateway;
create table gateway.connections (
    id text primary key,
    name text not null unique,
    kind text not null,
    sealed text not null,
    meta text not null,
    created_at bigint not null,
    updated_at bigint not null,
    last_used_at bigint
);

-- Which functions see which connections (as FORKBASE_CONNECTION_<NAME> in their environment).
create table gateway.bindings (
    function_name text not null,
    connection text not null,
    primary key (function_name, connection)
);

-- Actions: an effect a merge released on one of the built-in channels (slack.post, email.send, http.request), done by
-- Forkbase. `effect_id` is the engine's outbox id, so an effect claimed twice is one action. `status` is pending,
-- running, done, failed, dismissed or cancelled (its run was undone before it was sent). `payload` and `result` are
-- JSON.
create table gateway.actions (
    effect_id text primary key,
    run_id text,
    channel text not null,
    payload text not null,
    status text not null,
    attempts integer not null,
    next_at bigint not null,
    lease_until bigint,
    last_error text,
    result text,
    created_at bigint not null,
    updated_at bigint not null
);
create index actions_due on gateway.actions (status, next_at);
create index actions_run on gateway.actions (run_id);

-- Settings the gateway keeps for itself, such as `actions_since`: effects queued before it are never performed.
create table gateway.settings (
    key text primary key,
    value text not null
);
