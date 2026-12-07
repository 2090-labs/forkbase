-- Agent memory (`/memory/v1`). The memories themselves are `memory.items`: in postgres mode Forkbase makes that table
-- at start (`memory::prepare`, with a full-text column Postgres indexes); in chronos mode the engine's own memory
-- layer makes and indexes it on the first write. What both modes share lives here.
create schema if not exists memory;

-- Every change to a memory, its row as it was after the change (`memory`), by whom and in which run. History,
-- `as_of` reads and restoring a version come from here, in both modes: the engine's own history only reaches back
-- as far as its retention.
create table memory.versions (
    memory_id text not null,
    version integer not null,
    op text not null,
    memory jsonb,
    run_id text,
    actor text,
    at bigint not null,
    primary key (memory_id, version)
);
create index versions_at_idx on memory.versions (at);

-- Memory changes a run made, waiting for its merge (A2 applies them).
create table memory.pending (
    run_id text not null,
    seq integer not null,
    op text not null,
    memory_id text,
    payload jsonb not null,
    created_at bigint not null,
    primary key (run_id, seq)
);

-- One row: the model that embeds memory text, and the length of every embedding.
create table memory.settings (
    id text primary key,
    model text,
    dimension integer,
    updated_at bigint not null,
    updated_by text
);
