# chronobase

Chronobase for TypeScript and JavaScript: agents' runs (a world per run, propose, review) and jobs, with no
dependencies (Node 18+, browsers, Deno, Bun). Tables, auth, storage and realtime speak Supabase's APIs:
`client.supabase()` returns a supabase-js client for them (install `@supabase/supabase-js`).

```ts
import { createClient } from "chronobase";

const cb = createClient("https://api.example.com", process.env.CHRONOBASE_AGENT_TOKEN!);
const { outcome } = await cb.agents.withRun("close stale carts", async (run) => {
  await run.sql("update carts set closed = true where updated_at < now() - interval '30 days'");
});
if (outcome.status === "held") console.log("a person reviews it:", outcome.reasons);
```

- `cb.agents`: `run(intent)`, `withRun(intent, fn)` (proposes on success, discards on a throw), `get`, `listRuns`;
  with the service key also `create`, `approve`, `reject`, `undo`.
- `run`: `sql(query, params)`, `changes()`, `propose()` (`merged`, `held` or `conflict`; never throws for those),
  `discard()`, `refresh()`.
- `cb.jobs` (service key): `deploy`, `functions`, `invoke(name, payload, { wait, delayS, runAt, idempotencyKey })`,
  `get`, `list`, `cancel`, `retry`, `schedule`.
- Inside a job: `step(name, fn)`, `sleep(name, seconds)`, `sql(query, params)`, `context()`. The job runtime ships
  this module, so functions import it without installing it.

Errors are `ChronobaseError` with `status`, `code` and `body`.
