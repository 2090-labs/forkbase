-- Agents (cb-agents): who may start runs, the runs themselves (each a world of the engine, merged by policy), what
-- happened (events), and where it is sent (webhooks). Only Chronobase's own connection reads these tables: no request
-- role is granted them. Engine tokens and webhook secrets are sealed with the instance's secret; Chronobase's own
-- tokens are kept as SHA-256 hashes. Times are Unix milliseconds; ids are made in Rust.
create schema if not exists agents;

create table agents.agents (
    id text primary key,
    name text not null unique,
    -- sha256 of its cba_ token
    token_hash text not null unique,
    -- the merge policy its runs keep to; null: agents.default_policy
    policy text,
    disabled boolean not null default false,
    created_at bigint not null
);

create table agents.runs (
    id text primary key,
    agent_id text references agents.agents (id),
    -- open, held, merged, rejected, discarded, expired, undone
    status text not null,
    -- the engine's agent (named as the run) and its world
    world text not null,
    engine_token text not null,
    -- sha256 of its cbr_ token
    token_hash text not null unique,
    policy text,
    intent text,
    -- JSON: whom its writes reach Postgres as, what the caller attached, and how it ended
    act_as text,
    meta text,
    outcome text,
    -- the world's version when its merge was held: an approval merges no more than that
    held_version bigint,
    -- postgres mode: the attach its world was forked from (a re-attach can't undo older merges)
    epoch text,
    decided_by text,
    created_at bigint not null,
    updated_at bigint not null,
    expires_at bigint not null
);
create index runs_status on agents.runs (status, updated_at);
create index runs_agent on agents.runs (agent_id, created_at);

create table agents.events (
    id text primary key,
    type text not null,
    run_id text,
    payload text not null,
    created_at bigint not null
);
create index events_at on agents.events (created_at, id);

create table agents.webhooks (
    id text primary key,
    url text not null,
    -- sealed
    secret text not null,
    -- JSON array of event types; "*" or "effect.*" style prefixes allowed
    events text not null,
    created_at bigint not null
);

create table agents.deliveries (
    webhook_id text not null references agents.webhooks (id) on delete cascade,
    event_id text not null references agents.events (id) on delete cascade,
    attempts integer not null default 0,
    next_at bigint not null,
    done boolean not null default false,
    last_error text,
    primary key (webhook_id, event_id)
);
create index deliveries_due on agents.deliveries (done, next_at);
