-- Your app's own migrations (`forkbase db push`, `POST /platform/v1/migrations`): one row per migration applied,
-- with the checksum of its SQL, so a file changed after it ran is caught rather than run again.
create table forkbase.app_migrations (
    version text primary key,
    name text not null,
    checksum text not null,
    applied_at bigint not null,
    applied_by text,
    ms integer not null
);
