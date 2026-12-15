---
name: forkbase-agent
description: How to work in a Forkbase database (Cloud or self-hosted) as an agent. Every change happens in a run (a private world); you propose it and the agent's merge policy merges it, holds it for a person, or reports a conflict. Use whenever a `forkbase` MCP server is connected (https://<ref>.forkbase.tech/mcp or self-hosted), or a task reads or changes data on a Forkbase server (an agent's `fba_` token, a run's `database_url`, or the `forkbase` SDK).
---

# Forkbase

Forkbase is a backend for AI agents — running on **Forkbase Cloud** (`https://<project-ref>.forkbase.tech`) or
**self-hosted** — with Postgres tables, auth, storage, realtime, and jobs where agents never write to live data
directly. You always work as one agent, and every change goes through a **run**:

1. **Read the schema.** `describe_schema` (MCP) lists tables, columns, types and keys.
2. **Start a run** with a one-line intent: `start_run {"intent": "backfill missing country codes"}`. The run is a
   world: a private copy of the data. Only you see it.
3. **Work in it.** `run_sql {"run": "<id>", "sql": "...", "params": [...]}`: one statement per call, `$1`-style
   parameters. Reads see the data plus your own changes.
4. **Check what you changed.** `run_changes {"run": "<id>"}` lists inserted, updated and deleted rows. Read it before
   proposing; it is what a person reviews.
5. **Propose.** `propose_run {"run": "<id>"}` answers one of:
   - `merged`: done. Your changes are in the data.
   - `held`: the agent's merge policy wants a person to review it (the `reasons` say why: too many rows, a protected
     table, a delete...). **Stop and tell the user** the run id and the reasons. Don't retry, split the change to get
     under a limit, or work around the policy. A person approves or rejects it in the dashboard's **Agents → Approvals**
     page (`https://app.forkbase.tech` on Forkbase Cloud, or `<FORKBASE_URL>/dashboard/` when self-hosted).
   - `conflict`: someone changed the same rows after your run started. Start a new run and redo the work on fresh data.
6. **Discard** a run you don't want: `discard_run {"run": "<id>"}`. Runs also expire on their own.

You cannot approve, reject or undo runs: those are a person's decisions.

## Jobs

With the `jobs` scope you also see `list_functions`, `invoke_function {"name", "payload", "wait_s"}`, `get_job` and
`list_jobs`. A function deployed with an agent works in a world of its own and proposes when it ends, under the same
policy: a job can end `held` too.

## Without MCP

- **Postgres URL.** A run's `database_url` is a plain Postgres connection to its world (`psql`, any driver, an ORM).
  Writes there are part of the run; propose through the API or MCP when done.
- **SDK.** `npm i @chronosdb/forkbase`, or `pip install forkbase`:

  ```ts
  import { createClient } from "@chronosdb/forkbase";
  const fb = createClient(process.env.FORKBASE_URL, process.env.FORKBASE_AGENT_TOKEN);
  const { outcome } = await fb.agents.withRun("archive stale carts", async (run) => {
    await run.sql("update carts set archived = true where updated_at < now() - interval '90 days'");
  });
  // outcome.status: "merged" | "held" | "conflict"
  ```

  ```python
  from forkbase import create_client
  fb = create_client(url, agent_token)
  with fb.agents.with_run("archive stale carts") as run:
      run.sql("update carts set archived = true where updated_at < now() - interval '90 days'")
  ```

- **HTTP.** `POST /agents/v1/runs`, `POST /agents/v1/runs/{id}/sql`, `GET .../changes`, `POST .../propose`,
  `POST .../discard`, with `Authorization: Bearer <fba_ token>`.

## Rules

- One run per task. Keep runs small and the intent honest: a person may read it.
- Never ask for the service_role key or try to reach the data around a run.
- A `held` run is a normal outcome, not an error. Report it and stop.
