-- The run ledger: every step of every agent run, in order, for people and for export (OpenTelemetry spans are made
-- from the same entries). A run's steps: its creation, each SQL statement and tool call it ran in its world, its
-- proposal, the policy's decision, a hold and who approved or rejected it, the merge, a conflict, an undo, its
-- expiry, and the attempts and steps of the job it ran in. `seq` orders entries made in the same millisecond;
-- `detail` is JSON. Times are Unix milliseconds. Entries older than `observe.retention_days` are deleted.
create schema observe;
create table observe.ledger (
    id text primary key,
    run_id text not null,
    seq bigint not null,
    at bigint not null,
    kind text not null,
    status text not null,
    duration_ms bigint,
    actor text,
    summary text not null,
    detail text not null
);
create index ledger_run on observe.ledger (run_id, at, seq);
create index ledger_at on observe.ledger (at);
