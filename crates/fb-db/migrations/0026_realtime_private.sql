-- Realtime authorization, as in Supabase: row-level security policies on realtime.messages decide who may join a
-- private channel and what they may do there. When a person joins a private channel (or sends to one), Forkbase asks
-- the database as that person (their role, their claims, realtime.topic() set to the channel's name):
--   select on a row of extension 'broadcast' or 'presence'  = may join and receive that kind of message;
--   insert of such a row                                     = may send broadcasts, or track presence.
--   create policy "members read room" on realtime.messages for select to authenticated
--     using (realtime.topic() = 'room:' || auth.uid() and extension in ('broadcast', 'presence'));
-- With no policy, private channels admit only the service key. Rows are also how the database broadcasts:
-- realtime.send(...) (or an insert of extension 'broadcast') reaches the channel's subscribers through
-- forkbase.notify_broadcast. Forkbase removes rows older than three days. Times are Unix milliseconds.
create schema if not exists realtime;

create table realtime.messages (
    id text primary key,
    topic text not null,
    -- 'broadcast' or 'presence'
    extension text not null,
    event text,
    payload jsonb,
    private boolean not null default false,
    inserted_at bigint not null,
    updated_at bigint not null
);
create index messages_inserted_at on realtime.messages (inserted_at);

alter table realtime.messages enable row level security;

-- Settings changed from the dashboard, over the file's (`realtime.private_only`): one row a setting, its value JSON.
create table realtime.settings (
    name text primary key,
    value text not null,
    updated_at bigint not null
);

-- The channel being authorized (its name, as supabase.channel(name) gives it), for policies.
create or replace function realtime.topic() returns text language sql stable as $$
    select nullif(current_setting('realtime.topic', true), '')
$$;

-- Sends `payload` as a broadcast `event` to the subscribers of channel `topic` (private: only to those joined with
-- config.private and allowed by the select policies). Runs as its caller: realtime.messages' insert policies apply
-- to anyone but its owner. A failure is a warning, never the caller's transaction's end.
create or replace function realtime.send(payload jsonb, event text, topic text, private boolean default true)
returns void language plpgsql as $$
declare
    at bigint := floor(extract(epoch from clock_timestamp()) * 1000);
begin
    insert into realtime.messages (id, topic, extension, event, payload, private, inserted_at, updated_at)
    values ('rtm_' || md5(random()::text || clock_timestamp()::text || topic), topic, 'broadcast', event, payload,
            private, at, at);
exception when others then
    raise warning 'realtime.send to %: %', topic, sqlerrm;
end
$$;

-- A broadcast row reaches every Forkbase on the database on channel forkbase_changes; one too big for a
-- notification is sent as its id, and read back.
create or replace function forkbase.notify_broadcast() returns trigger language plpgsql as $$
declare
    body text;
begin
    if NEW.extension <> 'broadcast' then
        return null;
    end if;
    body := json_build_object('kind', 'broadcast', 'id', NEW.id, 'topic', NEW.topic, 'event', NEW.event,
                              'private', NEW.private, 'payload', NEW.payload)::text;
    if octet_length(body) > 7900 then
        body := json_build_object('kind', 'broadcast', 'id', NEW.id, 'too_big', true)::text;
    end if;
    perform pg_notify('forkbase_changes', body);
    return null;
end
$$;

create trigger forkbase_broadcast after insert on realtime.messages
    for each row execute function forkbase.notify_broadcast();
