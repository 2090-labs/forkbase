-- Multi-factor sign-in, anonymous users, and how each session was signed in (fb-auth).
--
-- auth.mfa_factors: a person's authenticator apps (TOTP). The secret is sealed with the instance's key; last_step is
-- the last 30-second step whose code was accepted, so a code works once. status: unverified (enrolled, no code
-- verified yet) or verified.
create table auth.mfa_factors (
    id text primary key,
    user_id text not null,
    friendly_name text,
    factor_type text not null,
    status text not null,
    secret text not null,
    last_step bigint,
    created bigint not null,
    updated bigint not null
);
create index auth_mfa_factors_user on auth.mfa_factors (user_id);

-- A challenge is answered once, within its time, by a code of its factor.
create table auth.mfa_challenges (
    id text primary key,
    factor_id text not null,
    ip text,
    created bigint not null,
    expires bigint not null,
    verified bigint
);
create index auth_mfa_challenges_factor on auth.mfa_challenges (factor_id);

-- A session's assurance level (aal1, or aal2 once a factor's code was verified in it), the ways it was signed in
-- (JSON: [{"method", "timestamp"}], newest first: the `amr` claim), and the factor that raised it.
alter table auth.sessions add column aal text;
alter table auth.sessions add column amr text;
alter table auth.sessions add column factor_id text;

-- Anonymous users have no email until they add one.
alter table auth.users add column is_anonymous boolean;
alter table auth.users alter column email drop not null;
