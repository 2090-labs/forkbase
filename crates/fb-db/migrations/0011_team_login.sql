-- Members sign in to the dashboard with an email and a password, as well as with a member key. A password is kept as
-- an Argon2id hash. Each sign-in is a session: a random token (`fbts_...`) kept as its SHA-256, ending at `expires_at`
-- (Unix milliseconds) or when the member signs out, is turned off or removed.
create table forkbase.member_passwords (
    member_id text primary key,
    hash text not null,
    updated_at bigint not null
);
create table forkbase.member_sessions (
    id text primary key,
    token_hash text not null unique,
    member_id text not null,
    created_at bigint not null,
    expires_at bigint not null
);
create index member_sessions_member on forkbase.member_sessions (member_id);
