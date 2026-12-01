-- The REST API runs each request as the caller's role (anon, authenticated, service_role) with their token's claims
-- in request.jwt.claims; these read them, as in Supabase, for row-level security policies:
--   create policy own on notes using (owner = auth.uid());
create or replace function auth.jwt() returns json language sql stable as $$
    select coalesce(nullif(current_setting('request.jwt.claims', true), ''), '{}')::json
$$;
create or replace function auth.uid() returns text language sql stable as $$
    select nullif(current_setting('request.jwt.claims', true), '')::json->>'sub'
$$;
create or replace function auth.role() returns text language sql stable as $$
    select nullif(current_setting('request.jwt.claims', true), '')::json->>'role'
$$;

-- Realtime: a table sends its changes when this trigger is on it (Chronobase adds it: realtime.tables, or
-- POST /realtime/v1/tables). One notification per row, on channel chronobase_changes; a row too big for a
-- notification is sent without its values.
create or replace function chronobase.notify_change() returns trigger language plpgsql as $$
declare
    body text;
    at bigint := floor(extract(epoch from clock_timestamp()) * 1000);
begin
    body := json_build_object(
        'schema', TG_TABLE_SCHEMA, 'table', TG_TABLE_NAME, 'op', TG_OP, 'at', at,
        'new', case when TG_OP <> 'DELETE' then row_to_json(NEW) end,
        'old', case when TG_OP <> 'INSERT' then row_to_json(OLD) end
    )::text;
    if octet_length(body) > 7900 then
        body := json_build_object('schema', TG_TABLE_SCHEMA, 'table', TG_TABLE_NAME, 'op', TG_OP, 'at', at,
                                  'too_big', true)::text;
    end if;
    perform pg_notify('chronobase_changes', body);
    return null;
end
$$;
