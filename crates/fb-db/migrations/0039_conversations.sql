-- A framework's conversation history (Mastra's threads and messages), kept on main per agent so it outlives the
-- runs. `owner` is the agent id that wrote it ('' for the service key); each owner sees only its own.
create table agents.conv_threads (
    owner text not null,
    id text not null,
    resource_id text not null,
    title text,
    -- JSON
    metadata text,
    created_at bigint not null,
    updated_at bigint not null,
    primary key (owner, id)
);
create index conv_threads_resource on agents.conv_threads (owner, resource_id, updated_at);

create table agents.conv_messages (
    owner text not null,
    id text not null,
    thread_id text not null,
    resource_id text,
    role text not null,
    kind text,
    -- JSON: the message as the client encoded it
    content text not null,
    created_at bigint not null,
    primary key (owner, id)
);
create index conv_messages_thread on agents.conv_messages (owner, thread_id, created_at);
create index conv_messages_resource on agents.conv_messages (owner, resource_id, created_at);
