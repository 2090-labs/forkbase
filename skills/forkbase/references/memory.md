<!-- Generated from docs/memory.md by docs/build-llms.sh: edit that file, not this one. -->

# Memory

Memory holds the facts an agent learns about the people and work it deals with ("Alice is vegetarian", "the
refund limit for this customer is 200 EUR"), finds them again in later sessions, corrects them and forgets them.
Every change is kept as a version with who made it, so you can read a memory's history, read memory as it was at
a time, and restore an older version.

```bash
# remember a fact about a person, within a thread
curl -X POST $FORKBASE/memory/v1/memories -H "apikey: $SERVICE_KEY" -H "Authorization: Bearer $SERVICE_KEY" \
  -d '{"content": "Alice is vegetarian", "scope": {"user_id": "alice", "thread": "t1"}, "kind": "preference", "tags": ["food"]}'

# the best memories for a question, among Alice's
curl -X POST $FORKBASE/memory/v1/search -H "apikey: $SERVICE_KEY" -H "Authorization: Bearer $SERVICE_KEY" \
  -d '{"query": "what does she eat?", "scope": {"user_id": "alice"}, "k": 5}'

# what we know about Alice, most important first: put it in the prompt at the start of a session
curl "$FORKBASE/memory/v1/profile?user_id=alice" -H "apikey: $SERVICE_KEY" -H "Authorization: Bearer $SERVICE_KEY"
```

## Scopes

Every memory has a scope of up to four keys: `user_id` (the person it is about), `thread` (a conversation or
session), `agent` and `app`. A memory needs at least one. A search, list or profile sees the memories whose scope
holds every key it gives: `{"user_id": "alice"}` finds Alice's memories in every thread, `{"user_id": "alice",
"thread": "t1"}` only that thread's.

## Settings: the embedding model

Memory finds facts by their words (full-text search) and, with an embedding model, by their meaning. Name the model
once, a `connection/model` of an OpenAI or OpenAI-compatible connection (Settings, Connections):

```bash
curl -X PUT $FORKBASE/memory/v1/settings -H "apikey: $SERVICE_KEY" -H "Authorization: Bearer $SERVICE_KEY" \
  -d '{"model": "openai/text-embedding-3-small"}'
```

Then every memory's text and every search's `query` is embedded through it. You can also send your own `embedding`
with a memory or a search. The first embedding the service key sends (or the model's first answer) sets the length
(`dimension`); every later one must have the same. Until it is set, embeddings from a person or a run are refused.
The length can't change while memories hold embeddings. Without a model and without embeddings, memory searches by
words only.

## Adding

`POST /memory/v1/memories` with:

- `content`: one fact, at most 2,000 characters.
- `scope`: as above.
- `kind`, `source` (optional): what sort of fact (`preference`, `fact`, `instruction`, ...) and where it came from.
- `tags` (at most 20) and `entities` (at most 50, the people and things it names): words, kept lowercased.
- `importance` (optional, 0 to 1, default 0.5): profiles list the most important first, and searches lean on it.
- `embedding` (optional): your own, instead of the model's.
- `dedup`: `add` (the default) writes it; `skip` writes it only if it isn't the same as a near memory; `check`
  writes nothing and only says what it would do.

The answer has the memory (`memory`, `version`), whether it was written (`written`), the nearest memories of the same
scope (`near`), and a `suggestion`: `add`, `update:<id>` (a near memory says much the same: change that one instead,
with `PATCH`) or `duplicate:<id>` (the same words).

## Searching

`POST /memory/v1/search` with `scope`, and `query` (words) and/or `embedding`, plus optional `k` (default 10, at most
50), `tags` (every one), `entities`, `kind`, `since` and `until` (milliseconds, on when it was made) and
`min_importance`. Forgotten memories are left out unless `include_forgotten` (service key only). With `as_of` (ms),
the search reads the memories as they were then, from their history, ranked by the words they share with `query`
(history keeps no embeddings).

Each memory comes back with a `score` and its `signals`: `text_rank` and `vector_rank` (its place among the word and
meaning matches), `similarity`, `recency`, `importance` and `entities_matched`. The score fuses the two ranks
(reciprocal rank fusion, k = 60) with small boosts for recency (half-life 30 days), importance and the entities the
search names.

## Reading, correcting, forgetting

| | |
|---|---|
| `GET /memories?user_id=&thread=&agent=&app=&kind=&limit=&before=&include_forgotten=` | a scope's memories, newest first; `next` is the `before` of the next page |
| `GET /profile?user_id=...&kind=&limit=` | a scope's active memories, most important first |
| `GET /memories/{id}` | one memory |
| `PATCH /memories/{id}` | change `content`, `embedding`, `tags`, `entities`, `importance`, `kind` or `source` (the scope stays) |
| `POST /memories/{id}/forget` | `{"reason": "...", "hard": false}`: hidden from searches, lists and profiles, kept in history and restorable; `hard: true` deletes it |
| `POST /memories/{id}/restore` | `{"version": n}` brings back that version's content and fields; with no version, only makes a forgotten memory active again. A deleted memory can't be restored (409) |
| `GET /memories/{id}/history` | every version, newest first: `op` (`added`, `updated`, `forgotten`, `restored`, `deleted`), the memory then, who and when |
| `GET /runs/{run}` | a run's memory changes, in order: `op`, the memory `before` and `after`, `applied_at` once merged |
| `DELETE /users/{user_id}` | erases everything remembered about a person: their memories, their history, changes runs have staged for them (so no merge brings them back) and the text of those changes in run ledgers |

Forgetting with `hard: true` deletes the memory for good: its history keeps when and who, not what it said.

`GET /memories`, `GET /memories/{id}` and `GET /profile` take `as_of` (milliseconds since 1970) to read memory as it was
then, from its history. Search doesn't take `as_of` yet.

New content without a new embedding is embedded again through the model; with no model, its old embedding is
dropped (`vector_dropped: true`), so it is found by its words only until you send one.

## Who may do what

- The `service_role` key (and dashboard members) do everything. Members: viewers read and search, operators also
  forget and restore, admins change and erase. Erasing a person and changing settings go in the audit log.
- A signed-in person (their access token, with the anon key) may search, list, read, profile and forget **their own**
  memories: those whose scope's `user_id` is them. Their `user_id` is filled in for them; another person's memories
  are 403 to ask for and 404 to read. A person can't add or change memories, or read history or settings.
- A run's token (`fbr_`) searches, lists, reads, adds, changes and forgets; its writes are staged until the run merges
  (below). A run that acts for a person (`act_as` with their token) reaches only that person's memories and shared
  ones (no `user_id`): its `user_id` is filled in for it, like a person's. An agent's token (`fba_`) reads main's memories; it writes only inside a run. Both see another agent's
  memories (scope `agent`) only when their policy names that agent in `read_agents`.
- The anon key alone reaches nothing.

## Memory in runs

An agent's writes inside a run don't touch the memories everyone reads. Each add, change and forget is **staged** in
`memory.pending` (at most 100 per run), and:

1. **The run sees its own changes**: its searches, lists, profiles and reads are main's memories with its adds found
   (a staged hit has `signals.staged: true`), its changes applied and its forgets hidden. Main and other runs don't
   see them.
2. **Propose** reads them against the `[forkbase.memory]` rules of the run's policy and the policy's guardrails. Any
   that wants a person holds the whole run, with the reason beside the rows' reasons.
3. **Merged**, the changes are applied in order, each once, and each is a version in the memory's history with the
   run's id (`run`) and `actor: run:<id>`. A failed apply is tried again every 30 seconds. A change or forget of a
   memory that someone changed on main since the run read it is skipped, not applied over theirs (`conflicts` in the
   event). Event `memory.applied`. A run stages nothing once it is proposed.
4. **Rejected, discarded or expired**: the staged changes are dropped.
5. **Undo** (`POST /agents/v1/runs/{id}/undo`) puts each memory the run changed back as it was before the run (a
   memory it added is deleted), along with its rows. A memory someone changed since stops the undo (409
   `changed_since`, with the memories) unless `skip_changed`, which leaves those. The undo's answer has
   `memory: {reverted, skipped}`.

Every staged change is a `memory.add`, `memory.update` or `memory.forget` entry in the run's ledger.

```toml
# policies/support.toml
[forkbase.memory]
max_writes = 20                 # more memories added or changed than this in one run: hold
max_forgets = 5                 # more forgotten than this: hold
review_shared = true            # memories with no user_id (an agent's or an app's, read by every person's runs): hold
review_kinds = ["policy"]       # memories of these kinds: hold
allow_apps = ["support"]        # app scopes its runs may write; any other is refused when written (403)
read_agents = []                # other agents whose own memories its runs may read
guardrails = true               # the policy's [forkbase.guardrails] read memory text
```

Without the table: memories about a person or a thread merge with the run, shared ones are held, and the guardrails
read memory text. A run writes only its own agent's `agent` scope. With `guardrails = true`, a guardrail that
**blocks** refuses the write at once (422 `guardrail_blocked`); one that **holds** (for example `injection = "hold"`,
an instruction stored as a fact) holds the run at propose.

## Memory for agents

**Declared agents.** `memory:` in an agent's file gives it memory tools and recall:

```yaml
memory:
  scopes: [user, thread]   # what it reads and writes; also agent, app:<name> (default user and thread)
  recall: 8                # memories put after its prompt at the start of each run (0: none)
  write: true              # memory_add, memory_update, memory_forget beside memory_search (false: search only)
```

The scope is filled in for it, never chosen by the model: in chat, `user` is the person and `thread` the thread; in a
job, `user_id` and `thread` from its input. Its writes are staged in its run and merge with it. Recall searches the
scope with the person's last message, then fills up with the scope's most important memories, and puts them after the
prompt under "What you remember" (data, not instructions).

**MCP.** An agent's client gets `memory_search`, `memory_profile`, `memory_add`, `memory_update` and
`memory_forget`. Each takes `scope`; reads take `run` to see that run's staged memories, and writes need `run` (one of
its runs): they are staged there.

**Extract.** `POST /memory/v1/extract` with `messages` (`[{role, content}]`), a `scope` and `model`
(`connection/model`) asks the model for the durable facts in the conversation and adds each one (`dedup: skip` by
default, `source: extract`). With the service key the call is made by the server; with a run's token it goes through
`/llm/v1`, under the run's policy and budget and metered to it, and the memories are staged in the run. The answer
lists each fact with `written`, `suggestion` and the memory.

## In the dashboard

**Agents, Memory** lists memories by scope (person, thread, agent, app) and kind, newest first, or the best matches for
words within a scope, with forgotten ones on request. A memory opens with its fields and its history: each version,
who made it and in which run, with **Restore this version**. Operators forget and restore; admins delete for good,
erase a person (typing their id to confirm), and set the embedding model. **Export** downloads what is listed as JSON.

A held run's review has a **Memory** tab beside its rows: each memory it adds, changes (old and new text) and forgets,
waiting for the merge. A decided run lists the memory it changed, with when each change was applied.

## From the SDKs

Every SDK has `memory` on the client and on a run ([SDKs](sdks.md#fbmemory-and-runmemory)):

```ts
const fb = createClient(url, serviceKey);
await fb.memory.add("Alice is vegetarian", { scope: { user_id: "alice" }, kind: "preference" });
const { memories } = await fb.memory.profile({ user_id: "alice" });

const run = await fb.agents.run("support chat", { agent: "support" });
await run.memory.add("Alice moved to Lyon", { scope: { user_id: "alice" } }); // staged
await run.propose();                                                           // merged with the run
```

## Where memories are kept

The memories are a table, `memory.items`, in both database modes; their versions are `memory.versions` and the
settings `memory.settings`. Forkbase searches with a stored `tsvector` (GIN index) and embeddings as `real[]`, the same
in both modes. Agents never read these tables with SQL: in Chronos mode every column of the `memory` schema is masked
from runs, as Forkbase's other schemas are, and a run's change to them is always held; in Postgres mode only `public`
is attached to the engine. Agents reach memory through `/memory/v1`. The `memory` schema isn't served by `/rest/v1`
(unless you add it to `rest.schemas`).

## Metrics

`/metrics` has `forkbase_memory_ops_total{op, result}` for `add`, `search`, `update`, `forget`, `restore`, `erase`
and `profile`.
