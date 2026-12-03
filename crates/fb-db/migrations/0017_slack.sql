-- The Slack app: held runs posted to a channel with Approve and Reject, answered over Socket Mode.

-- A Slack account linked to a team member, by a one-time code the member made in the dashboard. Approve and Reject
-- act as that member.
create table gateway.slack_users (
    slack_user text primary key,
    team_id text not null,
    member_id text not null,
    linked_at bigint not null
);

-- One-time link codes (stored as SHA-256), good for 15 minutes.
create table gateway.slack_codes (
    code_hash text primary key,
    member_id text not null,
    expires_at bigint not null
);

-- The message each held run was posted as. status: posting, posted (buttons on), updating, final (decided), failed.
create table gateway.slack_messages (
    run_id text primary key,
    connection text not null,
    channel text not null,
    ts text,
    status text not null,
    error text,
    created_at bigint not null,
    updated_at bigint not null
);

create index slack_messages_status on gateway.slack_messages (status);

-- Socket Mode envelopes already handled (Slack sends one again when an answer is late), kept 10 minutes.
create table gateway.slack_seen (
    envelope_id text primary key,
    at bigint not null
);
