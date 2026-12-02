# Recipes

End-to-end tasks, each one complete. Variables used throughout:

```bash
FORKBASE_URL=http://127.0.0.1:8000      # or https://api.myapp.com
FORKBASE_ANON_KEY=...                   # browsers
FORKBASE_SERVICE_KEY=...                # servers only
FORKBASE_AGENT_TOKEN=fba_...            # one agent's process
```

Run SQL with the dashboard's SQL editor, `psql` on the database URL, or:

```bash
curl -X POST $FORKBASE_URL/platform/v1/sql -H "authorization: Bearer $FORKBASE_SERVICE_KEY" \
  -H "content-type: application/json" -d '{"query": "select 1"}'
```

Keep schema changes as numbered SQL files in the app (`db/001_init.sql`, `db/002_...sql`) so they can be run again on
another server.

---

## 1. A table each person owns

```sql
create table todos (
  id bigint generated always as identity primary key,
  owner text not null default auth.uid(),       -- auth.uid() is text
  title text not null,
  done boolean not null default false,
  created_at timestamptz not null default now()
);
grant select, insert, update, delete on todos to authenticated;
grant usage on all sequences in schema public to authenticated;
alter table todos enable row level security;
create policy own_rows on todos for all to authenticated
  using (owner = auth.uid()) with check (owner = auth.uid());
```

Readable by everyone, writable by the owner:

```sql
grant select on posts to anon, authenticated;
create policy read_all on posts for select using (true);
create policy write_own on posts for insert to authenticated with check (author = auth.uid());
create policy edit_own on posts for update to authenticated using (author = auth.uid());
```

## 2. Next.js sign-in (App Router)

```bash
npm i @supabase/supabase-js
```

```ts
// lib/forkbase.ts (browser)
import { createClient } from "@supabase/supabase-js";
export const db = createClient(process.env.NEXT_PUBLIC_FORKBASE_URL!, process.env.NEXT_PUBLIC_FORKBASE_ANON_KEY!, {
  auth: { flowType: "pkce" },
});
```

```ts
// sign up / in / out
await db.auth.signUp({ email, password });
await db.auth.signInWithPassword({ email, password });
await db.auth.signInWithOtp({ email, options: { emailRedirectTo: `${location.origin}/auth/callback` } });
await db.auth.signInWithOAuth({ provider: "github", options: { redirectTo: `${location.origin}/auth/callback` } });
await db.auth.signOut();
```

```tsx
// app/auth/callback/page.tsx: links and social sign-in come back here with ?code=
"use client";
import { useEffect } from "react";
import { useRouter, useSearchParams } from "next/navigation";
import { db } from "@/lib/forkbase";
export default function Callback() {
  const code = useSearchParams().get("code");
  const router = useRouter();
  useEffect(() => {
    if (code) db.auth.exchangeCodeForSession(code).then(() => router.replace("/"));
  }, [code, router]);
  return null;
}
```

`forkbase.toml`:

```toml
[auth]
site_url = "http://localhost:3000"
redirect_urls = ["http://localhost:3000/auth/callback"]
```

Restart Forkbase. Emails go to Forkbase's log until `[auth.email] mode = "smtp"`.

Only `NEXT_PUBLIC_FORKBASE_URL` and `NEXT_PUBLIC_FORKBASE_ANON_KEY` may be public. The service key goes in a
server-only variable (`FORKBASE_SERVICE_KEY`) used from route handlers or server actions.

## 3. Server code that acts as the signed-in person

Pass the person's access token, so RLS applies to them:

```ts
import { createClient } from "@supabase/supabase-js";
export function dbFor(accessToken: string) {
  return createClient(process.env.FORKBASE_URL!, process.env.FORKBASE_ANON_KEY!, {
    global: { headers: { Authorization: `Bearer ${accessToken}` } },
    auth: { persistSession: false },
  });
}
```

Admin work (bypassing RLS) uses the service key: `createClient(url, serviceKey, { auth: { persistSession: false } })`.

## 4. Uploads to each person's own folder

```bash
curl -X POST $FORKBASE_URL/storage/v1/bucket -H "apikey: $FORKBASE_SERVICE_KEY" \
  -H "authorization: Bearer $FORKBASE_SERVICE_KEY" -H "content-type: application/json" \
  -d '{"id": "avatars", "public": true, "file_size_limit": "2MB", "allowed_mime_types": ["image/*"]}'
```

```sql
create policy avatars_own on storage.objects for all to authenticated
  using (bucket_id = 'avatars' and (storage.foldername(name))[1] = auth.uid())
  with check (bucket_id = 'avatars' and (storage.foldername(name))[1] = auth.uid());
```

```ts
const { data: { user } } = await db.auth.getUser();
await db.storage.from("avatars").upload(`${user!.id}/me.png`, file, { upsert: true });
const url = db.storage.from("avatars").getPublicUrl(`${user!.id}/me.png`).data.publicUrl;
```

Private bucket: leave `public` off and hand out `createSignedUrl(path, 60)`.

## 5. Live updates

```toml
[realtime]
tables = ["public.todos"]
```

```ts
db.channel("todos")
  .on("postgres_changes", { event: "*", schema: "public", table: "todos" }, (p) => refresh(p))
  .subscribe();
```

Each person gets only rows their RLS lets them select. Re-read the table when the channel reconnects.

## 6. An AI agent that changes data safely

1. A policy, `policies/triage.toml` beside `forkbase.toml` (restart after):

   ```toml
   tables = ["tickets"]      # may change only tickets
   max_rows = 25
   max_deletes = 0
   review_columns = ["tickets.assignee"]
   ```

2. The agent, once, with the service key; store the token as `FORKBASE_AGENT_TOKEN`:

   ```bash
   curl -X POST $FORKBASE_URL/agents/v1/agents -H "authorization: Bearer $FORKBASE_SERVICE_KEY" \
     -H "content-type: application/json" -d '{"name": "triage", "policy": "triage"}'
   ```

3. The agent's code:

   ```ts
   import { createClient } from "@chronosdb/forkbase";
   const fb = createClient(process.env.FORKBASE_URL!, process.env.FORKBASE_AGENT_TOKEN!);

   const { outcome } = await fb.agents.withRun("label new tickets by topic", async (run) => {
     const { rows } = await run.sql("select id, body from tickets where topic is null limit 25");
     for (const [id, body] of rows as [number, string][]) {
       const topic = await classify(body);                     // your LLM call
       await run.sql("update tickets set topic = $1 where id = $2", [topic, id]);
     }
     const changes = await run.changes();                      // what a reviewer will see
     console.log(JSON.stringify(changes).slice(0, 2000));
   });

   switch (outcome.status) {
     case "merged": break;                                     // in the data
     case "held": notify(`Needs review: ${outcome.reasons}`); break;  // a person decides; don't retry
     case "conflict": /* rows changed meanwhile: run again later on fresh data */ break;
   }
   ```

With an LLM agent framework, give the model tools that call `run.sql` and `run.changes`, and call `propose` yourself
at the end, or connect it to `/mcp` (recipe 11).

## 7. An agent working for one person

The run sees and writes only what that person may (their RLS):

```ts
const run = await fb.agents.run("tidy my notes", { actAs: userAccessToken });
```

## 8. A background job with retries and a delay

```ts
// functions/onboarding/index.ts
import { step, sleep } from "@chronosdb/forkbase";
export default async function (payload: { userId: string; email: string }) {
  await step("welcome", () => send(payload.email, "welcome"));
  await sleep("wait-3-days", 3 * 86_400);
  await step("check-in", () => send(payload.email, "how is it going?"));
}
async function send(to: string, template: string) {
  const r = await fetch("https://api.resend.com/emails", {
    method: "POST",
    headers: { Authorization: `Bearer ${process.env.RESEND_KEY}`, "content-type": "application/json" },
    body: JSON.stringify({ from: "hi@myapp.com", to, subject: template, text: template }),
  });
  if (!r.ok) throw new Error(`resend ${r.status}`);         // throwing retries the job
}
```

```bash
forkbase deploy functions/onboarding --env RESEND_KEY=$RESEND_KEY --max-attempts 5
```

Start it on sign-up, from a table trigger:

```bash
curl -X POST $FORKBASE_URL/jobs/v1/triggers -H "authorization: Bearer $FORKBASE_SERVICE_KEY" \
  -H "content-type: application/json" \
  -d '{"function": "onboarding", "table": "public.profiles", "ops": ["insert"]}'
```

The payload is then `{type, schema, table, record, old_record, ...}`: read `payload.record`.

Or from your server: `await fb.jobs.invoke("onboarding", { userId, email })` with the service key.

## 9. A nightly agent job

```ts
// functions/close-carts/index.ts
import { sql } from "@chronosdb/forkbase";
export default async function () {
  const r = await sql("update carts set closed = true where closed = false and updated_at < now() - interval '30 days'");
  return { rows: r.rows.length };
}
```

```bash
forkbase deploy functions/close-carts --agent cleanup --cron "0 3 * * *"
```

The job works in a world of `cleanup` and proposes at the end, so `cleanup`'s policy decides.

## 10. Tell your team when a run is held

Simplest: `FORKBASE_SLACK_WEBHOOK_URL=https://hooks.slack.com/...` and/or `[agents] approver_emails = [...]`. Each
message has an approve/reject link.

Your own endpoint:

```bash
curl -X POST $FORKBASE_URL/agents/v1/webhooks -H "authorization: Bearer $FORKBASE_SERVICE_KEY" \
  -H "content-type: application/json" -d '{"url": "https://myapp.com/api/forkbase", "events": ["run.held"]}'
# keep the returned whsec_ secret as FORKBASE_WEBHOOK_SECRET
```

```ts
// app/api/forkbase/route.ts
import { createHmac, timingSafeEqual } from "node:crypto";
export async function POST(req: Request) {
  const body = await req.text();
  const sig = Object.fromEntries((req.headers.get("forkbase-signature") ?? "").split(",").map((p) => p.split("=")));
  const want = createHmac("sha256", process.env.FORKBASE_WEBHOOK_SECRET!).update(`${sig.t}.${body}`).digest("hex");
  const ok = sig.v1 && want.length === sig.v1.length && timingSafeEqual(Buffer.from(want), Buffer.from(sig.v1))
    && Math.abs(Date.now() / 1000 - Number(sig.t)) < 300;
  if (!ok) return new Response("bad signature", { status: 401 });
  const event = JSON.parse(body);
  // event.type === "run.held": show it in your app, page someone...
  return new Response("ok");
}
```

## 11. Connect an AI client over MCP

```bash
claude mcp add --transport http forkbase $FORKBASE_URL/mcp
```

A browser opens Forkbase's consent page; pick the agent the client works as. Its tools: `describe_schema`,
`start_run`, `run_sql`, `run_changes`, `propose_run`, `discard_run`, `list_runs`, `get_run` (and job tools with the
`jobs` scope). Install the **forkbase-agent** skill alongside so the client follows the run loop.

## 12. Review held runs from your own admin page

Server side, service key:

```ts
const fb = createClient(process.env.FORKBASE_URL!, process.env.FORKBASE_SERVICE_KEY!);
const { runs } = await fb.agents.listRuns({ status: "held" });
const run = await fb.agents.get(runs[0].id);
const changes = await fb.request("GET", `/agents/v1/runs/${run.id}/changes`);
await fb.agents.approve(run.id);            // or reject(run.id, "why"); later undo(run.id)
```

Put this behind your own admin check: these calls are a person's decision.

## 13. Move an app from Supabase

1. Start Forkbase over a copy of the database (`postgres` mode, `FORKBASE_DATABASE_URL`), or `pg_dump` the `public`
   schema into it.
2. Swap `SUPABASE_URL` / `SUPABASE_ANON_KEY` / `SUPABASE_SERVICE_ROLE_KEY` for Forkbase's URL and keys. Client code
   stays the same.
3. Move users with `POST /auth/v1/admin/users` (service key) or ask them to sign in by emailed link; passwords
   can't be carried over.
4. Copy files bucket by bucket (download from Supabase, upload with the service key); recreate storage policies.
5. Port `rpc` calls to SQL views (served over REST) or jobs; port edge functions to [jobs](jobs.md).
6. RLS policies that use `auth.uid()` keep working: it returns the user's id as text, so compare with text (cast a
   `uuid` column: `owner::text = auth.uid()`).

## 14. Put it on a server

See [self-hosting.md](self-hosting.md). Short version: Docker image or the binary under systemd, Caddy in front for
HTTPS, `auth.external_url = "https://api.myapp.com"`, SMTP for email, secrets in variables, back up the data folder.
