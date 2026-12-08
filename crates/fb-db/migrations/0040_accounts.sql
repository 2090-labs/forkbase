-- People's own accounts at a provider (Google, Microsoft, GitHub, Slack, any OAuth 2 server), linked through an OAuth
-- connection (`provider` is its name). `sealed` holds the access and refresh tokens as JSON, sealed like a
-- connection's secret; nothing else here is secret. `subject` is the provider's id for the account, so linking the
-- same account again replaces its tokens. `status` is ok or needs_relink (the provider refused a refresh).
-- `refreshing_until` is the refresh lock: one caller refreshes, the others wait for its tokens. Times are Unix ms.
create table gateway.accounts (
    id text primary key,
    user_id text not null,
    provider text not null,
    subject text not null,
    account text not null,
    -- JSON: the scopes the provider granted
    scopes text not null,
    sealed text not null,
    expires_at bigint,
    status text not null,
    refreshing_until bigint,
    linked_at bigint not null,
    updated_at bigint not null,
    last_used_at bigint
);
create unique index accounts_one on gateway.accounts (user_id, provider, subject);
create index accounts_provider on gateway.accounts (provider);

-- Link states already used at the callback, until they would have expired anyway: a state works once.
create table gateway.account_states (
    nonce text primary key,
    expires_at bigint not null
);
