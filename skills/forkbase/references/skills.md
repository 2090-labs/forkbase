<!-- Generated from docs/skills.md by docs/build-llms.sh: edit that file, not this one. -->

# Skills for coding agents

Forkbase ships its whole manual as **skills**: folders of Markdown a coding agent (Claude Code, Codex, Cursor, any
agent that reads files) loads when a task needs it. With them installed, an agent knows every API, rule and recipe
in these docs without searching the web or guessing.

## Install

From the folder of your app:

```bash
curl -fsSL https://api.myapp.com/skills/install.sh | sh
```

Use your own Forkbase's address. Every server serves the pack of its own version, so the docs match what runs.
Another folder: `curl -fsSL <forkbase>/skills/install.sh | sh -s -- ~/.claude/skills` (all your projects in Claude
Code).

The [setup prompt](agent-setup.md) does this for you, right after Forkbase is reachable.

### Claude Code plugin

The repository is also a Claude Code plugin marketplace:

```bash
claude plugin marketplace add 2090-labs/forkbase
claude plugin install forkbase@forkbase
```

### Codex, Cursor and others

They read `AGENTS.md`. Add this to it after installing:

```markdown
## Forkbase
This app's backend is Forkbase. Before changing anything that touches it (tables, auth, storage, realtime, agents,
jobs), read `.claude/skills/forkbase/SKILL.md` and the reference it points to. Agents that change data follow
`.claude/skills/forkbase-agent/SKILL.md`.
```

## What's in the pack

| Skill | For | Files |
|---|---|---|
| `forkbase` | building apps on Forkbase | `SKILL.md` (routes each task to a reference, the rules to get right, fast facts) and `references/`: every docs page plus `recipes.md` |
| `forkbase-agent` | an agent working in the data | `SKILL.md`: run, check, propose, stop when held |
| `forkbase-setup` | installing Forkbase or connecting an app | `SKILL.md`: one question at a time, keys never in the chat |

`recipes.md` has worked examples: a table with row-level security, Next.js sign-in with PKCE, a server acting as the
user, uploads to the user's own folder, realtime, an agent with a policy, `actAs`, background jobs with steps and
sleeps, a nightly agent job, a held-run webhook, MCP, admin review from code, moving from Supabase, deploying to a
server.

## Routes

| Route | |
|---|---|
| `GET /skills/install.sh` | the install script (POSIX `sh` and `curl`) |
| `GET /skills/index.json` | `{version, base, install, skills: [{name, files}]}` |
| `GET /skills/{skill}/{path}` | one file, for example `/skills/forkbase/references/auth.md` |
| `GET /skill/SKILL.md`, `GET /skill/setup.md` | the `forkbase-agent` and `forkbase-setup` skills |
| `GET /llms.txt`, `GET /llms-full.txt` | a map of the docs, and every page in one file |

None need a key: they're the docs.

## In the repository

`skills/` holds the pack. `skills/forkbase/references/*.md` (all but `recipes.md`) are generated from `docs/` by
`docs/build-llms.sh`, which also rebuilds `docs/llms-full.txt`; run it after changing a page. The server embeds the
files when it's built.
