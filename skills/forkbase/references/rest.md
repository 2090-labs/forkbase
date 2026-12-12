<!-- Generated from docs/rest.md by docs/build-llms.sh: edit that file, not this one. -->

# Database and REST

Your data is Postgres. Connect with any Postgres driver, ORM or `psql`:

- postgres mode: your own database URL;
- chronos mode: `postgres://app:<engine_token>@127.0.0.1:54329/main?sslmode=require` (`chronos.pg_listen`). The password is
  `engine_token` from the data folder's `secrets.json`; any login name works except `forkbase`, the engine's own.

On top of it, `/rest/v1/<table>` serves the tables and views of `rest.schemas` over HTTP, the way PostgREST does. So
supabase-js works as is:

```ts
import { createClient } from "@supabase/supabase-js";
const supabase = createClient("http://127.0.0.1:8000", ANON_KEY);
const { data } = await supabase.from("notes").select("id, body, tags(name)").gt("n", 1).order("n", { ascending: false });
```

## Reads

```http
GET /rest/v1/notes?select=id,body,tags(name)&n=gt.1&order=n.desc&limit=20&offset=40
apikey: <anon key>
Authorization: Bearer <access token>     (when someone is signed in)
```

- `select`: columns, `*`, renames (`title:body`), and embedded tables (see below).
- `order=col.asc|desc[.nullsfirst|.nullslast]`, several separated by commas.
- `limit`, `offset`. A read returns at most `rest.max_rows` (1000).
- `Prefer: count=exact` adds the total to `Content-Range`.
- `Accept: application/vnd.pgrst.object+json` asks for exactly one row (406 otherwise).

## Embedded tables

Foreign keys join tables in one read, to any depth (eight levels), as PostgREST does. One SQL statement answers it.

```http
GET /rest/v1/books?select=title,author:authors(name,orgs(name,countries(name))),tags(name)
```

- Either way along a foreign key: `books?select=authors(name)` (to one: an object, or `null`) and
  `authors?select=books(title)` (to many: an array, `[]` when none).
- Many to many through a junction table whose primary key holds both keys: `books?select=tags(name)` through
  `book_tags (book_id, tag_id)`.
- When two keys join the same tables, name one: `authors!books_editor_id_fkey(name)` (the key's name),
  `authors!editor_id(name)` (its column), or the junction table's name. Without it the answer is `300` `PGRST201`
  listing them.
- `!inner` keeps only the rows with a match (`books!inner(title)`), at any level; `!left` is the default.
- Filters, order and paging inside an embed, by its name or alias: `books.year=gte.2002`, `books.order=year.desc`,
  `books.limit=2`, `books.offset=2`, `books.or=(year.eq.2001,year.eq.2003)`, `author.orgs.name=eq.Acme`. A filter on
  an embed without `!inner` trims the embed, not the parent rows.
- `embed=is.null` / `embed=not.is.null` keeps the rows without / with a match.
- Order the parent by a to-one embed's column: `order=author(name).desc,id`.
- Spread a to-one embed's columns into the parent: `select=title,...authors(author:name)` gives
  `{"title": ..., "author": ...}`.
- Embeds work the same on what a write returns (`Prefer: return=representation`) and on a function's rows when it
  returns a table's type (`rpc/books_since?select=title,authors(name)`).
- An embed path the select doesn't have is a `400`, never ignored.

## Filters

`column=operator.value`:

| Operator | SQL |
|---|---|
| `eq`, `neq` | `=`, `<>` |
| `gt`, `gte`, `lt`, `lte` | `>`, `>=`, `<`, `<=` |
| `like`, `ilike` | `LIKE`, `ILIKE` (`*` is `%`) |
| `is` | `IS NULL`, `IS TRUE`, `IS FALSE` |
| `in` | `IN (...)`: `id=in.(1,2,3)` |
| `cs`, `cd` | contains, contained by (arrays, JSON) |

`not.` before any operator negates it (`status=not.eq.closed`). Combine with
`or=(a.eq.1,and(b.gt.2,c.is.null))`.

## Writes

| | |
|---|---|
| `POST /rest/v1/notes` | insert one object or an array |
| `POST` with `Prefer: resolution=merge-duplicates` | upsert; `on_conflict=cols` (default: the primary key) |
| `PATCH /rest/v1/notes?id=eq.5` | update the rows the filters match |
| `DELETE /rest/v1/notes?id=eq.5` | delete them |

`PATCH` and `DELETE` need at least one filter, and refuse `limit` and `offset`: a mistake never touches every row.
`Prefer: return=representation` returns the written rows.

Other schemas in `rest.schemas`: `Accept-Profile: <schema>` for reads, `Content-Profile: <schema>` for writes.

## Functions (RPC)

`/rest/v1/rpc/<function>` calls a function of a served schema, as PostgREST does, so `supabase.rpc()` works:

```sql
create function match_notes(q text, max integer default 10) returns setof notes
  language sql stable as $$ select * from notes where body ilike '%' || q || '%' limit max $$;
```

```ts
const { data } = await supabase.rpc("match_notes", { q: "plan" }).select("id, body").order("id");
```

- **POST** with the arguments as a JSON object by name (`{"q": "plan"}`); an empty body calls it with none.
  `Prefer: params=single-object` passes the whole body as its one argument.
- **GET** with the arguments in the query (`/rest/v1/rpc/match_notes?q=plan`), for `stable` and `immutable`
  functions only: one that may change data answers 405 (`PGRST101`).
- **Arguments** are cast to their types: a JSON array goes to an array argument as an array (`[1,2]` to `integer[]`),
  and to `json`, `jsonb` or `vector` as it is; leave out one with a default. An overloaded function is picked by the
  argument names given; none fits: 404 (`PGRST202`), with what each takes in `hint`; two fit: 300 (`PGRST203`).
- **What comes back:** one value as JSON (`11`, `"text"`, an object); `void`: 204. Rows (`returns setof <table>` or
  `returns table(...)`) come back as an array, and take `select`, filters, `order`, `limit`, `offset`, `Range` and
  `Prefer: count=exact` like the table's. A column of values (`returns setof text`) takes paging only.
- **Who:** it runs as the caller's role with their claims, like a table's request, so row-level security applies inside
  a `security invoker` function (the default). Postgres lets anyone execute a new function: `revoke execute on
  function f from public` and grant it to the roles that may call it.

## Schema

`GET /rest/v1/` lists the served tables, their columns and keys, and the served functions, their arguments and what
they return. A table or function you make or change is served at once.

The same tables, views and functions are served as GraphQL at `/graphql/v1`, as the caller in the same way: see
[GraphQL](graphql.md).

## Who sees what

Every request runs as a role (`anon`, `authenticated` or `service_role`) with the caller's token claims in
`request.jwt.claims`. A new table is closed to `anon` and `authenticated` until you `grant` it, and row-level
security decides which rows. See [Auth, row-level security](auth.md#row-level-security).

Forkbase's own schemas (`auth`, `storage`, `forkbase`, `agents`, `jobs`, `mcp`) are never served.

## The schema cache

Forkbase keeps what the served schemas hold (tables, columns, keys, functions) and reads it again every 30 seconds,
in the background: requests keep being answered from what it has meanwhile, and one read serves every request, however
many arrive. A table made through the dashboard's SQL editor, `forkbase migration push` or a restore is served as soon
as that returns; one made another way (`psql`, your app's own migrations) is found on its first request.

## Errors

```json
{"code": "42501", "message": "permission denied for table notes", "details": null, "hint": null}
```

Postgres errors keep their SQLSTATE `code`. Request mistakes use PostgREST's `PGRST...` codes.
