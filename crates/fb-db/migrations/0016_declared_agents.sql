-- Declared agents (functions whose runtime is `agent`): a function a declared agent calls as a tool runs as a job of
-- its own in the caller's world. `parent_job` is the caller's job; such a job neither proposes nor ends that world.
alter table jobs.jobs add column parent_job text;
