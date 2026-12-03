# Claims desk

An insurance claims app on Forkbase, where AI agents decide claims and a merge policy decides what reaches the data.

- A customer files a claim. The app hands it to an agent job.
- Claims under $1,000 go to `settle-small`, run by the agent `claims_bot` under policy
  [`small_claims`](policies/small_claims.toml): one claim per run, only the claims table. Its decisions land on their
  own.
- Larger claims go to `review-large`, run by `claims_senior` under [`large_claims`](policies/large_claims.toml): every
  decision is **held** until an adjuster approves or rejects it on the desk.
- Both run the same [function](functions/triage.mjs) in their own fork of the data: plain rules decide (covered
  causes, exclusions, a $250 deductible). With `ANTHROPIC_API_KEY` set, Claude writes the note the customer reads.
  Better: add an `anthropic` connection in Forkbase (Settings, Connections) and deploy with `CLAIMS_LLM=gateway` in
  the function's `env`: it calls Claude through Forkbase's [model gateway](../../docs/gateway.md#models) with its
  run's token, so the key stays in Forkbase and each run shows what its note cost.
- Every run's **ledger** is a click away: the SQL the agent ran, its proposal, the hold, who approved it.

## Run it

```bash
docker compose up
```

Then open <http://127.0.0.1:3000> and file a claim. Forkbase's dashboard is at <http://127.0.0.1:8000> (its service
key: `docker compose exec forkbase forkbase keys`).

```bash
ANTHROPIC_API_KEY=sk-ant-... docker compose up      # Claude writes each decision's note
FORKBASE_IMAGE=forkbase:dev docker compose up       # an image you built yourself
```

Without a published image to pull, Compose builds one from this checkout (`deploy/Dockerfile`).

## Check it

With the desk running:

```bash
node test.mjs
```

It files a $400 burst-pipe claim (approved and merged on its own), an $8,200 kitchen fire (held, approved by the test,
then merged), and a mold claim (denied), and reads a run's ledger.

## Without Docker

With a Forkbase server running (`forkbase start`, Node 22 on the machine for jobs):

```bash
export FORKBASE_SERVICE_KEY=$(forkbase keys | node -pe 'JSON.parse(require("fs").readFileSync(0)).service_role')
FORKBASE_URL=http://127.0.0.1:8000 node app/server.mjs
```

On a server in postgres mode, agents' worlds start from the engine's copy of your tables, refreshed every
`agents.refresh_every_s` (60 s). Set `CLAIMS_DELAY_S` to at least that, so a job starts once its claim is in the copy.

## The same agent as a file

[agents/triage.md](agents/triage.md) is the triage agent written as a [declared agent](../../docs/agents.md#declared-agents):
its model, its tables, its email action, its limits and its prompt, with no code. Forkbase runs the loop. Deploy it
and give it a claim:

```bash
forkbase deploy examples/claims/agents/triage.md
forkbase invoke claims_triage --payload '{"claim": 1}' --wait 120
```

It needs a model: an `anthropic` connection in Forkbase (Settings, Connections). Its update is proposed under the
`small_claims` policy like the function's; its email goes out only after the merge.

## What's where

| File | |
|---|---|
| [app/server.mjs](app/server.mjs) | the desk: sets Forkbase up, files claims, routes them to a job, approves and rejects |
| [functions/triage.mjs](functions/triage.mjs) | the agents' function, deployed twice |
| [agents/triage.md](agents/triage.md) | the same triage as a declared agent, and its answer's [schema](agents/triage.schema.json) |
| [policies/](policies) | the two merge policies |
| [compose.yml](compose.yml) | Forkbase (Chronos engine inside) and the desk |
| [test.mjs](test.mjs) | the end-to-end check |
