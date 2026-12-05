-- What the version graph needs that wasn't kept.
--
-- Dev branches as main remembers them, one row per branch made (a name can be used again once its branch is
-- deleted): when it was made and by whom, when it was last merged into main, and when it was deleted and by whom.
-- The branches themselves are still listed in `<data>/branches/projects.json`; this row outlives the branch.
create table forkbase.branch_log (
    id text primary key,
    name text not null,
    origin text,
    created_at bigint not null,
    created_by text,
    merged_at bigint,
    merges integer not null default 0,
    deleted_at bigint,
    deleted_by text
);
create index branch_log_name on forkbase.branch_log (name);

-- An app migration applied to main by a branch merge: the branch it came from.
alter table forkbase.app_migrations add column merged_from text;

-- A run's held, merged and undone times are read from its events.
create index events_run on agents.events (run_id);
