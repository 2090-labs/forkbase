# E4 Confirmations
- Confirm rows create `mcp.pending`, return {status:"needs_confirmation", url, summary}; elicitation when client supports it.
- `/mcp/confirm/{id}` page; executes once; expires 15 min; `mcp.direct_decisions` setting (default off).
AC: approve_run via MCP never merges without a click; replayed confirm is no-op; expired shows expired state.
