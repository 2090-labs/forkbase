-- The SQL of each app migration, so a dev branch can be set up from main's migrations and a branch's new ones
-- merged back (`forkbase branch merge`). Null for migrations applied before this column existed.
alter table forkbase.app_migrations add column sql text;

-- Log drains (`/platform/v1/log-drains`): where the server's logs are sent. `config` is JSON with no secret in it
-- (url, site, tls, gzip, batch_size); `secret` is sealed JSON (headers, Datadog's API key, a password); `sources` is
-- a JSON array of what it takes (api, auth, functions, database, agents).
create table forkbase.log_drains (
    id text primary key,
    name text not null unique,
    kind text not null,
    config text not null,
    secret text,
    sources text not null,
    paused boolean not null default false,
    created_at bigint not null,
    updated_at bigint not null,
    created_by text
);
