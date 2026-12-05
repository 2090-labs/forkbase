# TODOs

Findings left for later, each with where it came from.

## Realtime (from PR #71)

- **Realtime protocol 2.0.0:** supabase-js 2.120 and later ask for realtime protocol `vsn=2.0.0` by default, which
  Forkbase refuses ("use vsn=1.0.0"), so apps must pass `realtime: { vsn: "1.0.0" }` to `createClient` (the
  CHANGELOG and the projects tests say so). Fix: speak 2.0.0 (its array-framed messages and binary broadcast) beside
  1.0.0.
