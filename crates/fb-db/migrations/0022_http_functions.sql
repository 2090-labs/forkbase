-- Functions called over HTTP (`/functions/v1/<name>`), like Supabase's Edge Functions. `http` says who may call one:
-- null (only the service key, through /jobs/v1), 'public' (any API key, the anon key included) or 'user' (a
-- signed-in person's token).
alter table jobs.functions add column http text;

-- The request behind a job started over HTTP: sealed JSON (method, path, query, headers, the caller's claims and
-- token). Deleted once the job ends; the token never outlives the call.
create table jobs.requests (
    job_id text primary key,
    sealed text not null
);
