<!-- Generated from docs/realtime.md by docs/build-llms.sh: edit that file, not this one. -->

# Realtime

`/realtime/v1/websocket?apikey=<key>&vsn=2.0.0` speaks the protocol supabase-js uses, version 2.0.0 (supabase-js
2.120 and later, by default) and 1.0.0 (older clients; also what a socket without `vsn` gets). Three things travel
over it:
**table changes**, **broadcast** messages and **presence**, on public channels or on private ones that row-level
security policies guard.

```ts
const channel = supabase
  .channel("notes")
  .on("postgres_changes", { event: "*", schema: "public", table: "notes", filter: "owner=eq.42" }, (p) => console.log(p))
  .subscribe();
```

## Which tables send changes

None, until you say. Either list them in `forkbase.toml`:

```toml
[realtime]
tables = ["public.notes", "messages"]   # schema.table, or a table in the first REST schema
```

A table listed there that doesn't exist yet (a fresh install, before your migrations) doesn't stop Forkbase from
starting: it sends changes once it is made, from the first subscription to it or within a few seconds. A setting that
can't work does stop the start: a schema `rest.schemas` doesn't serve, or a view (changes come from tables).
`GET /realtime/v1/tables` lists the tables still waiting under `pending`.

or add them while running, with the service key:

```bash
curl -X POST $URL/realtime/v1/tables -H "authorization: Bearer $SERVICE" -d '{"table": "public.notes"}'
curl $URL/realtime/v1/tables -H "authorization: Bearer $SERVICE"
curl -X DELETE $URL/realtime/v1/tables/public.notes -H "authorization: Bearer $SERVICE"
```

Filters on a subscription: `col=eq.value`, with `eq neq lt lte gt gte in`.

## Who sees what

- The service key gets every change as written.
- Everyone else gets an insert or update only if they may `select` that row, checked by primary key under their own
  role and policies at that moment, with only the columns they may select. A delete arrives as the row's primary key
  alone.
- A table without a primary key sends changes to the service key only.
- When a person's token expires, their channel stops getting changes. Send a fresh token (`access_token`) and join
  again. supabase-js does this on refresh.

## Broadcast

Messages between the sockets joined to one topic, with `self` (receive your own) and `ack` (confirm delivery) as in
supabase-js:

```ts
const room = supabase.channel("room-1", { config: { broadcast: { self: true } } });
room.on("broadcast", { event: "cursor" }, ({ payload }) => draw(payload)).subscribe();
room.send({ type: "broadcast", event: "cursor", payload: { x: 10, y: 20 } });
```

A broadcast's payload can be bytes (an `ArrayBuffer` or `Uint8Array`) on protocol 2.0.0, which sends broadcasts as
binary frames: the others on the channel get the same bytes back as an `ArrayBuffer`. A client on 1.0.0 doesn't
receive a broadcast of bytes (JSON can't carry it), as with Supabase.

```ts
room.send({ type: "broadcast", event: "frame", payload: new Uint8Array([1, 2, 3]) });
room.on("broadcast", { event: "frame" }, ({ payload }) => new Uint8Array(payload));
```

A broadcast can also come from the database, or over HTTP (supabase-js does this when it sends on a channel it
has not joined):

```sql
select realtime.send('{"text": "hi"}'::jsonb, 'message', 'room-1', false);   -- payload, event, topic, private
```

```bash
curl -X POST $URL/realtime/v1/api/broadcast -H "apikey: $ANON" -H "content-type: application/json" \
  -d '{"messages": [{"topic": "room-1", "event": "message", "payload": {"text": "hi"}, "private": false}]}'
```

`realtime.send` writes a row to `realtime.messages`, which every Forkbase on the database sends on. Its `private`
defaults to `true`. It runs as its caller, so for anyone but the database owner the insert policies below apply; a
refused send is a warning, not an error. The HTTP endpoint answers `202`; it takes up to 100 messages, and a private
one needs the service key or a person (`Authorization: Bearer <access token>`) whose insert policies allow it.
Forkbase removes rows from `realtime.messages` after three days.

## Presence

Who is on a channel, as supabase-js tracks it:

```ts
const room = supabase.channel("room-1", { config: { presence: { key: user.id } } });
room
  .on("presence", { event: "sync" }, () => console.log(room.presenceState()))
  .on("presence", { event: "join" }, ({ key, newPresences }) => console.log(key, newPresences))
  .on("presence", { event: "leave" }, ({ key, leftPresences }) => console.log(key, leftPresences))
  .subscribe(async (status) => {
    if (status === "SUBSCRIBED") await room.track({ online_at: new Date().toISOString() });
  });
```

- After joining, a client gets the channel's state (`presence_state`), then every change (`presence_diff`).
- Each client has one entry a channel, under its presence key (made up when empty). Tracking again replaces it.
- An entry ends when its client calls `untrack()`, leaves the channel, or its socket closes or is silent for 60 s.
- A channel holds at most `realtime.presence_limit` clients (default 1000); a state is at most 16 KB of JSON.

## Private channels

A channel joined with `private: true` is guarded by row-level security policies on `realtime.messages`, as in
Supabase. Joining one takes a signed-in person's access token (supabase-js sends it) or the service key.

```ts
const room = supabase.channel("room:1", { config: { private: true } });
```

When someone joins, Forkbase asks the database as that person (their role and claims, with `realtime.topic()` set to
the channel's name) and rolls everything back afterwards:

- **select** on a row with `extension = 'broadcast'` or `'presence'`: they may join and receive that kind of
  message. With neither, the join is refused.
- **insert** of such a row: they may send broadcasts, or track presence.

```sql
create policy "members receive" on realtime.messages for select to authenticated
  using (realtime.topic() = 'room:1' and extension in ('broadcast', 'presence'));

create policy "members send" on realtime.messages for insert to authenticated
  with check (realtime.topic() = 'room:1' and extension in ('broadcast', 'presence'));

-- a channel per person: user:<their id>
create policy "own channel" on realtime.messages for all to authenticated
  using (realtime.topic() = 'user:' || auth.uid())
  with check (realtime.topic() = 'user:' || auth.uid());
```

With no policy, a private channel admits only the service key. The policies are asked again when supabase-js sends a
fresh access token. A public and a private channel with the same name are separate channels: messages to one never
reach the other. The dashboard's Policies page edits these policies too (`realtime.messages`).

### Only private channels

Set `realtime.private_only = true` (or `FORKBASE_REALTIME_PRIVATE_ONLY=true`), or turn on **Only private channels**
on the dashboard's Realtime page (Access). Then joining a public channel, or sending a public broadcast over HTTP, is
refused for everyone but the service key. The dashboard's choice is kept in the database, reaches every server
within seconds, and wins over the file's until you go back to it. With the service key:

```bash
curl $URL/realtime/v1/settings -H "authorization: Bearer $SERVICE"
curl -X PATCH $URL/realtime/v1/settings -H "authorization: Bearer $SERVICE" -d '{"private_only": true}'   # null: the file's
```

## Limits

- Changes travel by Postgres `LISTEN`/`NOTIFY`, so every Forkbase server on the same database sends them.
- A row over about 8 KB arrives without its values (`too_big`); read it over REST.
- Changes made while Forkbase reconnects to the database are not sent. Read the table again when a channel reconnects.
- In chronos mode, rows an agent's merge wrote are not sent (the engine merges without running triggers).
- Presence, and broadcasts between sockets, stay on the server the sockets are connected to. With several servers
  on one database, put a channel's clients on one server (sticky sessions); broadcasts from the database and over
  HTTP reach every server.
