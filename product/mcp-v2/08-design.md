# Design (dashboard register: dense operator, Ledger tokens, existing primitives)
## Consent page (/oauth/authorize)
- Sign in (member email+password) if no session. Primary choice: **As me (role: <your role>)** vs **As an agent** (existing picker).
- As me: role cap select (only roles ≤ own), toggle Read-only, feature checkboxes (groups from 05). One primary button "Allow <client>".
- States: signed out, viewer (cap fixed), member disabled (error, no button), client unknown (error).
## Settings › MCP (new tab)
- Connection URL with copy; per-client snippet tabs (Claude Code, Cursor, Codex, VS Code, claude.ai, ChatGPT).
- Grants table: client, who, role cap, read-only, features, last used, Revoke (confirm). Empty state: snippet + "No connections yet".
## Confirm page (/mcp/confirm/{id})
- Summary sentence, exact args / run diff, who asked (client + member), expiry countdown. Confirm (primary) / Cancel. Expired and already-decided states.
