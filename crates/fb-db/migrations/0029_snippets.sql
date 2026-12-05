-- SQL snippets saved from the dashboard's SQL editor (`/platform/v1/snippets`). owner: the member's id who saved it, or
-- `service` (the service key, the install's owner). A snippet is its owner's own unless `shared`, when every member
-- of the team reads it (only its owner changes or deletes it). folder: a free label the editor groups by, or null.
-- Times are Unix milliseconds; ids are made in Rust.
create table forkbase.snippets (
    id text primary key,
    name text not null,
    sql text not null,
    folder text,
    owner text not null,
    -- the owner's email when a member saved it, as the team sees it
    owner_email text,
    shared boolean not null default false,
    created_at bigint not null,
    updated_at bigint not null
);
create index snippets_owner on forkbase.snippets (owner, updated_at);
create index snippets_shared on forkbase.snippets (shared, updated_at);
