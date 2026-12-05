-- Sign-in by phone, single sign-on (SAML 2.0 and OIDC) and more social providers (fb-auth). Times are Unix seconds,
-- JSON is text, ids are made in Rust.

-- A person may have a phone number instead of (or beside) an email address. Stored as digits, without the "+".
alter table auth.users alter column email drop not null;
alter table auth.users add column phone text;
alter table auth.users add column phone_verified bigint;
create unique index auth_users_phone on auth.users (phone);

-- Six-digit codes sent by text message. kind: sms (sign-in), signup (a phone + password sign-up), phone_change.
-- code_hash is null when the SMS provider keeps the code (Twilio Verify).
create table auth.sms_codes (
    id text primary key,
    phone text not null,
    kind text not null,
    user_id text,
    code_hash text,
    tries integer not null,
    detail text not null,
    created bigint not null,
    expires bigint not null,
    used bigint
);
create index auth_sms_codes_phone on auth.sms_codes (phone, kind, created);

-- Single sign-on providers: kind saml or oidc. config is JSON: SAML's entity id, metadata and attribute mapping;
-- OIDC's issuer, client id and client secret (sealed with the instance's key).
create table auth.sso_providers (
    id text primary key,
    kind text not null,
    resource_id text,
    config text not null,
    disabled boolean not null,
    created bigint not null,
    updated bigint not null
);
create unique index auth_sso_providers_resource on auth.sso_providers (resource_id);

-- The email domains each provider signs in (signInWithSSO({domain})).
create table auth.sso_domains (
    id text primary key,
    domain text not null,
    provider_id text not null,
    created bigint not null,
    updated bigint not null
);
create unique index auth_sso_domains_domain on auth.sso_domains (domain);
create index auth_sso_domains_provider on auth.sso_domains (provider_id);

-- Single sign-ons under way: the request sent to the identity provider, and the app's PKCE challenge.
create table auth.sso_states (
    state text primary key,
    provider_id text not null,
    request_id text not null,
    redirect_to text not null,
    app_challenge text not null,
    verifier text not null,
    nonce text not null,
    expires bigint not null
);

-- SAML assertions already used, kept until they expire, so one can't be played again.
create table auth.saml_assertions (
    id text primary key,
    provider_id text not null,
    expires bigint not null
);
