-- Eval suites kept on the server, their runs and each case's result, for the dashboard's Evals pages.

create schema if not exists evals;

-- A suite as its TOML file (the same format `forkbase eval` reads), checked when it is saved.
create table evals.suites (
    name text primary key,
    function text not null,
    body text not null,
    cases integer not null,
    updated_by text,
    created_at bigint not null,
    updated_at bigint not null
);

-- One run of a suite. status: running, passed, failed, stopped (its budget), error. alive_at moves while a server
-- works on it; a running run whose alive_at is old was cut short (the server stopped).
create table evals.runs (
    id text primary key,
    suite text not null,
    function text not null,
    version integer,
    body text not null,
    status text not null,
    total integer not null,
    passed integer not null,
    failed integer not null,
    skipped integer not null,
    cost_micros bigint not null,
    error text,
    started_by text,
    started_at bigint not null,
    alive_at bigint not null,
    ended_at bigint
);
create index runs_suite on evals.runs (suite, started_at);

-- One case of a run. status: pending, running, passed, failed, skipped. runs: the agent runs (trials) it made, by
-- repeat, whose snapshots a comparison reads.
create table evals.results (
    eval_run text not null,
    idx integer not null,
    name text not null,
    status text not null,
    passed integer not null,
    repeats integer not null,
    failures text not null,
    jobs text not null,
    runs text not null,
    cost_micros bigint not null,
    millis bigint not null,
    primary key (eval_run, idx)
);
