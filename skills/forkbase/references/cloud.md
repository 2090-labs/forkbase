<!-- Generated from docs/cloud.md by docs/build-llms.sh: edit that file, not this one. -->

# Forkbase Cloud

Forkbase Cloud runs Forkbase for you at [app.forkbase.tech](https://app.forkbase.tech). There is nothing to install:
a project is a whole Forkbase of its own, with its own database, sign-in, storage, jobs and agents. Everything in
these docs works the same there, except the pages about installing and running a server.

Running Forkbase yourself instead? Start at [Getting started](getting-started.md).

## From sign-up to your first reviewed change

About five minutes, all in the browser.

1. **Sign up** at [app.forkbase.tech/signup](https://app.forkbase.tech/signup) and confirm your email.
2. **Create a project.** Name it and pick what to start from (below). Your workspace is made with it. The dashboard
   opens when the project is ready.
3. **Run the sample agent.** The project opens on **Get started**. Choose **Run the sample agent**. It makes a
   small `sample_tickets` table and an agent that closes two tickets. The agent works in its own copy of your data, and
   its merge policy says a person reviews that table, so the change is held.
4. **Approve it.** The same page shows each row before and after. Choose **Approve and merge** and the change reaches
   your data, or **Reject** and nothing does. **Undo merge** puts the rows back.
5. **Connect your own.** Beside the sample, copy the prompt under **Connect your agent** into Claude Code, Codex or
   Cursor, or the URL and anon key under **Connect your app**.

When you're done with the sample, **Remove the sample** deletes its table, agent and policy.

## What a project can start with

| Start from | What it makes |
|---|---|
| Blank | An empty database |
| Agent backend | `tasks` and `task_notes`, with three sample tasks |
| Support desk | `customers`, `tickets` and `ticket_messages`, with two sample tickets |
| Knowledge base | `documents` and `document_chunks` with an embedding column, a vector index and a `match_chunks` function |
| SaaS app | `teams`, `team_members` and `projects`, with row-level security so people see only their own teams |

The tables are one migration, `0001`, in the project's [migration history](migrations.md). Change or drop them as you
like. Row-level security is on for every one. Where a starting point adds no policies, only your service key and your
agents read the tables until you [add a policy](auth.md).

## Addresses and keys

Each project gets an id of 20 letters when it is made, and its address is `https://<project id>.<Cloud domain>`.
Find both, with the keys, on the project's page in the console (**Keys and settings** in its menu on Projects) or **Connect** in the project's dashboard. Renaming
a project doesn't change its address.

| Part | Address |
|---|---|
| REST | `https://<project address>/rest/v1` |
| Auth | `https://<project address>/auth/v1` |
| MCP for agents | `https://<project address>/mcp` |

The **anon key** is for browsers and phones: row-level security decides what it sees. The **service key** skips
row-level security, so keep it on your servers. See [Concepts](concepts.md).

## Work with teammates

Open **Organizations** in the console and invite people by email:

- **Viewer**: sees the organization's projects and their status.
- **Database admin**: also opens the dashboards, uses the keys and approves agents' changes.

Someone with a Forkbase Cloud account is in at once. Anyone else gets a sign-up link and joins when they confirm that
email address. An invite works for 14 days; send it again or cancel it from the same page. Removing an admin ends their
dashboard sessions and their agents' connections at once.

## How long projects are kept

The console's **Help** page says what applies to your plan. Where it says projects are always awake, nothing is paused
or deleted for being idle: a project goes away only when its owner deletes it.

## What Cloud does for you

- Runs the server and the Chronos engine, and installs new versions. There is no `forkbase.toml` and no restart to do:
  settings in the dashboard take effect when you save.
- Keeps projects apart: each has its own process and its own data.

Some settings belong to whoever runs the server, so pages such as [Configuration](configuration.md), [CLI](cli.md) and
[Self-hosting](self-hosting.md) don't apply to a Cloud project.

## Help

The console's **Help** page has your endpoints, answers to common questions and the support address,
support@forkbase.tech.
