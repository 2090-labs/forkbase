-- The conversation thread a run belongs to, and the run it was started from (a framework's sub-run or a retry).
alter table agents.runs add column thread text;
alter table agents.runs add column parent text;
create index runs_thread on agents.runs (thread, created_at);

-- A framework's checkpointer (LangGraph's saver): its checkpoints per thread and namespace, stored as the client sent
-- them. `owner` is the agent id that wrote them ('' for the service key); each owner sees only its own threads.
create table agents.checkpoints (
    owner text not null,
    thread text not null,
    ns text not null,
    id text not null,
    parent_id text,
    run_id text,
    -- JSON: the checkpoint and its metadata, as the client encoded them
    checkpoint text not null,
    metadata text,
    created_at bigint not null,
    primary key (owner, thread, ns, id)
);

-- The writes a checkpoint's tasks made before the next checkpoint (LangGraph's pending writes).
create table agents.checkpoint_writes (
    owner text not null,
    thread text not null,
    ns text not null,
    checkpoint_id text not null,
    task_id text not null,
    idx bigint not null,
    channel text not null,
    kind text,
    value text,
    task_path text,
    created_at bigint not null,
    primary key (owner, thread, ns, checkpoint_id, task_id, idx)
);

-- A run's named points in its world (the engine's checkpoints), which `restore` puts its data back to.
create table agents.run_checkpoints (
    run_id text not null,
    name text not null,
    at bigint not null,
    created_at bigint not null,
    primary key (run_id, name)
);
