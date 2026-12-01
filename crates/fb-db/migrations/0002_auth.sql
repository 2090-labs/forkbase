-- Sign-in for the app's people (fb-auth). Times are Unix seconds (bigint) and JSON is text, made in Rust, so the
-- same SQL runs on Postgres and on the Chronos engine. Rows that belong to a user are removed with it by fb-auth.
create schema if not exists auth;

-- The keys tokens are signed with (Ed25519). state: signing (one), verifying (old, still accepted), retired.
create table auth.keys (
    kid text primary key,
    private_key text not null,
    public_key text not null,
    state text not null,
    created bigint not null
);

create table auth.users (
    id text primary key,
    email text not null,
    password_hash text,
    name text,
    -- set by the app's server (service key) or an admin; the user cannot change it
    app_metadata text not null,
    -- the user's own
    user_metadata text not null,
    disabled boolean not null,
    email_verified bigint,
    created bigint not null,
    updated bigint not null,
    last_sign_in bigint
);
create unique index auth_users_email on auth.users (email);

-- Accounts at Google or GitHub, linked to a user.
create table auth.identities (
    provider text not null,
    subject text not null,
    user_id text not null,
    email text,
    created bigint not null,
    last_use bigint not null,
    primary key (provider, subject)
);
create index auth_identities_user on auth.identities (user_id);

create table auth.sessions (
    id text primary key,
    user_id text not null,
    method text not null,
    ip text,
    user_agent text,
    created bigint not null,
    last_use bigint not null,
    ended bigint
);
create index auth_sessions_user on auth.sessions (user_id);

-- Kept as SHA-256 hashes. A spent token presented again ends its session.
create table auth.refresh_tokens (
    token_hash text primary key,
    session_id text not null,
    created bigint not null,
    expires bigint not null,
    spent boolean not null
);
create index auth_refresh_session on auth.refresh_tokens (session_id);

-- One-time tokens: verify, magic (link + six-digit code), reset, code (handed to the app's page, PKCE-bound).
create table auth.one_time (
    token_hash text primary key,
    kind text not null,
    email text not null,
    user_id text,
    code_hash text,
    tries integer not null,
    detail text not null,
    created bigint not null,
    expires bigint not null,
    used bigint
);
create index auth_one_time_email on auth.one_time (email, kind, created);

-- Failed sign-ins, by email and by address, for throttling.
create table auth.failures (
    key text not null,
    at bigint not null
);
create index auth_failures_key on auth.failures (key, at);

-- Social sign-ins under way.
create table auth.oauth_states (
    state text primary key,
    provider text not null,
    redirect_to text not null,
    verifier text not null,
    app_challenge text not null,
    expires bigint not null
);

-- What happened: sign-ups, sign-ins, failures, resets, admin changes. Kept 90 days.
create table auth.events (
    id text primary key,
    at bigint not null,
    kind text not null,
    user_id text,
    email text,
    ip text,
    user_agent text,
    detail text not null
);
create index auth_events_at on auth.events (at);
