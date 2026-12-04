-- Chat: threads between a signed-in person and a declared agent, and their messages. Each turn of the person's is a
-- job of the agent's, in a run that acts as that person and sees only their rows.

create schema if not exists chat;

create table chat.threads (
    id text primary key,
    agent text not null,
    user_id text not null,
    title text,
    created_at bigint not null,
    updated_at bigint not null
);
create index threads_user on chat.threads (user_id, updated_at);

-- role: user or assistant. An assistant message's status: working (its job runs), done (its run merged, or changed
-- nothing), held (its run waits for a person's review), rejected (not approved), failed (the job failed; see error),
-- expired (its run ended undecided).
create table chat.messages (
    id text primary key,
    thread_id text not null,
    seq bigint not null,
    role text not null,
    content text not null,
    status text not null,
    job_id text,
    run_id text,
    error text,
    created_at bigint not null,
    updated_at bigint not null
);
create index messages_thread on chat.messages (thread_id, seq);
create index messages_status on chat.messages (status);

-- What a job's run is opened with, beyond its agent: act_as and tenant (a chat turn's person).
create table jobs.run_with (
    job_id text primary key,
    spec text not null
);
