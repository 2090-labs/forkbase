-- Trials: agent runs that try, test or replay work and never merge. A trial's engine agent has no right to merge or
-- to write main, its world is discarded when it ends, and it sends nothing and records no events (no webhooks, no
-- triggers). `mode` is dry (tried by hand), eval (a test case) or replay (a past run again). `setup_world` is the
-- world its setup was written in (the run's world is forked from it, so its changes are only the agent's).
-- `checks` is JSON: [{name, sql}], queries run in its world before it is discarded. Times are Unix milliseconds.
create table agents.trials (
    run_id text primary key,
    mode text not null,
    setup_world text,
    checks text,
    replay_of text,
    created_at bigint not null
);

-- What a run's world changed, kept when it is proposed (or, for a trial, when it ends): the rows with their before
-- and after, the effects it queued, and the policy's verdict, as JSON. Deleted after `agents.snapshot_days`.
create table agents.snapshots (
    run_id text primary key,
    snapshot text not null,
    created_at bigint not null
);
create index snapshots_at on agents.snapshots (created_at);

-- A job that runs as a trial, and its spec as JSON: {setup: {sql, rows}, checks, replay_of}.
create table jobs.trials (
    job_id text primary key,
    mode text not null,
    spec text not null
);
