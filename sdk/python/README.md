# chronobase

Chronobase for Python (3.9+, standard library only): agents' runs (a world per run, propose, review) and jobs.
Tables, auth, storage and realtime speak Supabase's APIs: `client.supabase()` returns a supabase-py client for them
(`pip install "chronobase[supabase]"`).

```python
from chronobase import create_client

cb = create_client("https://api.example.com", agent_token)
scope = cb.agents.with_run("close stale carts")
with scope as run:
    run.sql("update carts set closed = true where updated_at < now() - interval '30 days'")
print(scope.outcome["status"])  # merged | held | conflict
```

- `cb.agents`: `run(intent)`, `with_run(intent)` (proposes on success, discards on an exception), `get`, `list_runs`;
  with the service key also `create`, `approve`, `reject`, `undo`.
- `run`: `sql(query, params)`, `changes()`, `propose()`, `discard()`, `refresh()`.
- `cb.jobs` (service key): `deploy`, `functions`, `invoke(name, payload, wait=..., delay_s=..., run_at=...,
  idempotency_key=...)`, `get`, `list`, `cancel`, `retry`, `schedule`.
- Inside a job: `step(name, fn)`, `sleep(name, seconds)`, `sql(query, params)`, `context()`. The job runtime ships
  this module, so functions import it without installing it.

Errors are `ChronobaseError` with `status`, `code` and `body`.
