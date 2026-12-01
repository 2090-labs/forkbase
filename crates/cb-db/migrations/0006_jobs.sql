-- Jobs (cb-jobs): deployed functions and their versions, the jobs that run them (each attempt, its output, the steps it
-- finished), schedules and triggers. Only Chronobase's own connection reads these tables: no request role is granted
-- them. A function's environment is sealed with the instance's secret; job tokens are kept as SHA-256 hashes. Times
-- are Unix milliseconds; ids are made in Rust.
create schema if not exists jobs;

create table jobs.functions (
    id text primary key,
    name text not null unique,
    -- node or python
    runtime text not null,
    -- the deployed version jobs start on
    version integer not null,
    -- the file that is run, among the version's files
    entry text not null,
    -- the agent whose worlds its jobs work in; null: no world
    agent text,
    -- a job that ends well proposes its world's changes
    propose boolean not null default true,
    timeout_s integer not null,
    memory_mb integer not null,
    max_attempts integer not null,
    -- how many of its jobs run at once; 0: no limit but jobs.workers
    concurrency integer not null default 0,
    -- sealed JSON object: the variables its processes get
    env text not null,
    disabled boolean not null default false,
    created_at bigint not null,
    updated_at bigint not null
);

create table jobs.versions (
    function_id text not null references jobs.functions (id) on delete cascade,
    version integer not null,
    -- JSON object: file name to its text
    files text not null,
    entry text not null,
    created_at bigint not null,
    primary key (function_id, version)
);

create table jobs.jobs (
    id text primary key,
    function_id text not null,
    -- the function's name, kept after it is deleted
    function text not null,
    version integer not null,
    -- queued, running, succeeded, failed, canceled
    status text not null,
    -- JSON
    payload text not null,
    result text,
    error text,
    -- attempts used: a durable sleep gives its attempt back
    attempts integer not null default 0,
    -- processes started, the number of the next jobs.attempts row
    runs integer not null default 0,
    max_attempts integer not null,
    -- when it may next start: now, after a delay, after a retry's backoff, after a durable sleep
    run_at bigint not null,
    -- a running job's lease: past it, the server that ran it is taken to be gone
    lease_until bigint,
    worker text,
    -- sha256 of the running attempt's cbj_ token
    token_hash text,
    -- api, schedule:<id>, trigger:<id>, retry:<job id>
    source text not null,
    -- how many triggered jobs led to this one
    depth integer not null default 0,
    -- unique per job: the caller's idempotency key, or the job's id
    dedupe text not null unique,
    -- the agents run it works in, and that run's sealed credentials
    agent_run text,
    world text,
    -- JSON: how proposing its world's changes ended (merged, held, conflict)
    merge text,
    cancel boolean not null default false,
    created_at bigint not null,
    updated_at bigint not null,
    finished_at bigint
);
create index jobs_due on jobs.jobs (status, run_at);
create index jobs_function on jobs.jobs (function_id, created_at);
create index jobs_created on jobs.jobs (created_at, id);
create index jobs_token on jobs.jobs (token_hash);

create table jobs.attempts (
    job_id text not null references jobs.jobs (id) on delete cascade,
    n integer not null,
    -- running, succeeded, failed, timed_out, canceled, slept
    status text not null,
    error text,
    exit_code integer,
    -- the end of its stdout and stderr, interleaved as written
    logs text,
    started_at bigint not null,
    ended_at bigint,
    primary key (job_id, n)
);

create table jobs.steps (
    job_id text not null references jobs.jobs (id) on delete cascade,
    name text not null,
    -- JSON
    result text not null,
    attempt integer not null,
    created_at bigint not null,
    primary key (job_id, name)
);

create table jobs.schedules (
    id text primary key,
    function_id text not null references jobs.functions (id) on delete cascade,
    cron text not null,
    payload text not null,
    enabled boolean not null default true,
    next_at bigint not null,
    last_at bigint,
    created_at bigint not null
);
create index schedules_due on jobs.schedules (enabled, next_at);

create table jobs.triggers (
    id text primary key,
    function_id text not null references jobs.functions (id) on delete cascade,
    -- table: a table's inserts, updates, deletes; event: Chronobase's events (run.merged, job.failed, effect.*)
    kind text not null,
    -- schema.table, or an event filter
    target text not null,
    -- table: JSON array of insert, update, delete
    ops text not null,
    enabled boolean not null default true,
    created_at bigint not null
);

-- where a reader of a stream got to
create table jobs.cursors (
    name text primary key,
    at bigint not null,
    last_id text not null
);

-- a function's concurrency: a running job holds one of its function's slots; the primary key makes taking one atomic
-- across every Chronobase on the database
create table jobs.slots (
    function_id text not null,
    slot integer not null,
    job_id text not null,
    primary key (function_id, slot)
);
create index jobs_slots_job on jobs.slots (job_id);
