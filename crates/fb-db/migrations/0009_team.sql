-- Team access to the dashboard: named people, each with a personal key (stored as its SHA-256, shown once) and a
-- role: `viewer` reads, `operator` also decides agents' runs and jobs, `admin` does everything the service key does.
-- The audit log records who changed what through the dashboard's APIs. Times are Unix milliseconds.
create table forkbase.members (
    id text primary key,
    email text not null unique,
    name text,
    role text not null,
    key_hash text not null unique,
    disabled boolean not null default false,
    created_by text not null,
    created_at bigint not null,
    last_seen_at bigint
);

create table forkbase.audit (
    id text primary key,
    at bigint not null,
    -- a member's email, or `service key`
    actor text not null,
    role text not null,
    method text not null,
    path text not null,
    status integer not null,
    -- the request's target when the path names one (a run, a member, a policy)
    target text
);

create index audit_at on forkbase.audit (at);
