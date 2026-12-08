# AI SDK support chat

A support chat on the [Vercel AI SDK](https://ai-sdk.dev) where each answer works in a Forkbase run:

- `server.mjs` answers `POST /api/chat` with `forkbaseChatResponse`: `streamText` with the run's tools (`sql_query`,
  `sql_execute`, memory, the queued actions) and the model through Forkbase's model gateway with the run's token.
- A refund is an `update` in the run's own world. When the model is done the run is proposed; the `support` policy
  (only `orders`, one row) merges it.
- The page reads the UI message stream and shows the run's outcome from its `data-forkbase` parts: `merged`, or
  `held` with the reasons when the policy wants a person.

In Next.js the route is the same call inside `export async function POST(req)`, with `useChat` reading
`data-forkbase` parts. See [docs/frameworks/ai-sdk.md](../../docs/frameworks/ai-sdk.md).

## Run it

Copy `policies/support.toml` into the `policies/` folder beside your `forkbase.toml`, start Forkbase
(`forkbase start`), add an OpenAI connection (Settings, Connections in the dashboard), and put the service key
(`forkbase keys`) in `SERVICE`:

```bash
curl -s localhost:8000/platform/v1/sql -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d "{\"query\": $(jq -Rs . < setup.sql)}"
curl -s localhost:8000/agents/v1/agents -H "apikey: $SERVICE" -H "authorization: Bearer $SERVICE" \
  -H 'content-type: application/json' -d '{"name": "support-chat", "policy": "support"}'   # prints its fba_ token

npm install
FORKBASE_AGENT=fba_... npm start      # http://127.0.0.1:3000
```

`CHAT_MODEL` picks another of the connection's models (default `openai/gpt-5-mini`; `anthropic/...` models need an
Anthropic connection).
