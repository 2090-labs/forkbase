# Feature set: the tool map

Roles: **V** viewer, **O** operator, **A** admin, **Ag** agent. "Confirm" = needs a human click/elicitation (W4).
Every tool belongs to one feature group; `features=` and the consent page turn groups on/off; `read_only` drops all
tools marked W.

| Group | Tool | Route it wraps | V | O | A | Ag | W | Confirm |
|---|---|---|---|---|---|---|---|---|
| project | `get_project` | GET /platform/v1/project (no service key) | ✓ | ✓ | ✓ | | | |
| project | `get_connection` | GET /platform/v1/connection | ✓ | ✓ | ✓ | | | |
| project | `get_api_keys` | anon key + URL only, never service | ✓ | ✓ | ✓ | | | |
| project | `get_stats` | GET /platform/v1/stats | ✓ | ✓ | ✓ | | | |
| project | `search_docs` | built-in llms-full.txt search | ✓ | ✓ | ✓ | ✓ | | |
| database | `list_tables` / `describe_schema` | GET /platform/v1/tables, /database | ✓ | ✓ | ✓ | ✓ | | |
| database | `list_extensions`, `list_db_objects` (functions, triggers, indexes) | GET /platform/v1/database | ✓ | ✓ | ✓ | | | |
| database | `execute_sql` | POST /platform/v1/sql (read-only txn below admin) | ✓ ro | ✓ ro | ✓ | | A | writes: yes in postgres mode |
| database | `apply_migration` | chronos: in a run (diff); postgres: txn | | | ✓ | | ✓ | postgres mode |
| database | `list_migrations` | forkbase.mcp_migrations ledger | ✓ | ✓ | ✓ | | | |
| database | `generate_typescript_types` | from /database | ✓ | ✓ | ✓ | ✓ | | |
| database | `get_advisors` | new: tables without RLS, missing FK indexes, open buckets, policies allowing deletes | ✓ | ✓ | ✓ | | | |
| database | `list_rls_policies`, `explain_sql` | /database, EXPLAIN | ✓ | ✓ | ✓ | | | |
| auth | `list_users`, `get_user`, `list_user_sessions`, `list_auth_events` | /auth/v1/admin/... | ✓ | ✓ | ✓ | | | |
| auth | `create_user`, `invite_user`, `update_user`, `sign_out_user` | /auth/v1/admin/... | | | ✓ | | ✓ | |
| auth | `delete_user` | DELETE /auth/v1/admin/users/{id} | | | ✓ | | ✓ | yes |
| auth | `get_auth_settings` / `update_auth_settings` | /auth/v1/admin/settings | ✓ | | ✓ | | ✓ | |
| storage | `list_buckets`, `list_objects`, `get_object_info`, `sign_url` | /storage/v1 | ✓ | ✓ | ✓ | | | |
| storage | `create_bucket`, `update_bucket`, `upload_text_object`, `move_object` | /storage/v1 | | | ✓ | | ✓ | |
| storage | `delete_bucket`, `empty_bucket`, `delete_objects` | /storage/v1 | | | ✓ | | ✓ | yes |
| realtime | `list_realtime_tables`, `inspect_realtime` / `enable_realtime`, `disable_realtime` | /realtime/v1/tables | ✓ / | / | ✓ | | ✓ | |
| agents | `list_agents` / `create_agent`, `delete_agent` | /agents/v1/agents | ✓ / | / | ✓ | | ✓ | delete: yes |
| runs | `list_runs`, `get_run`, `run_changes`, `run_ledger` | /agents/v1/runs | ✓ | ✓ | ✓ | own | | |
| runs | `start_run`, `run_sql`, `propose_run`, `discard_run` | /agents/v1/runs (member runs as `member:<email>`) | | | ✓ | ✓ | ✓ | |
| runs | `approve_run`, `reject_run`, `undo_run` | /agents/v1/runs/{id}/approve… | | ✓ | ✓ | **never** | ✓ | **yes, always** (unless `mcp.direct_decisions`) |
| policies | `list_policies`, `get_policy`, `check_policy` | /agents/v1/policies | ✓ | ✓ | ✓ | **never** | | |
| policies | `put_policy`, `delete_policy` | /agents/v1/policies/{name} | | | ✓ | **never** | ✓ | yes |
| webhooks | `list_webhooks` / `create_webhook`, `delete_webhook` | /agents/v1/webhooks | ✓ / | / | ✓ | | ✓ | |
| jobs | `list_functions`, `get_function`, `list_jobs`, `get_job`, `list_schedules`, `list_triggers`, `list_runtimes` | /jobs/v1 | ✓ | ✓ | ✓ | own | | |
| jobs | `invoke_function`, `cancel_job`, `retry_job`, `run_schedule` | /jobs/v1 | | ✓ | ✓ | own | ✓ | |
| jobs | `deploy_function`, `update_function`, `create_schedule`, `update_schedule`, `create_trigger`, `update_trigger` | /jobs/v1 | | | ✓ | | ✓ | |
| jobs | `delete_function`, `delete_schedule`, `delete_trigger` | /jobs/v1 | | | ✓ | | ✓ | yes |
| observe | `get_logs`, `get_audit_log` | /platform/v1/logs, /audit | ✓ | ✓ | ✓ | | | |
| team | `whoami` | /platform/v1/me | ✓ | ✓ | ✓ | ✓ | | |
| team | `list_members` / `add_member`, `set_member_role`, `turn_off_member` | /platform/v1/members | | | ✓ | **never** | ✓ | role up / remove: yes |
| backups | `list_backups` / `create_backup`, `create_checkpoint` | /platform/v1/backups | ✓ / | / | ✓ | | ✓ | |
| backups | `restore_backup` | POST /platform/v1/backups/restore | | | ✓ | **never** | ✓ | yes |
| keys | `list_signing_keys` / `rotate_signing_key`, `retire_signing_key` | /auth/v1/admin/keys | | | ✓ | **never** | ✓ | yes |

## Deliberately left out (and why)
- Reading the **service key**, member keys, agent tokens: secrets never go through a chat.
- `GET /backups/dump`: a full dump into a chat context is a leak; the tool returns a signed download link instead
  (phase 3).
- MCP grants management (`/oauth/grants`): a connection should not manage connections; dashboard only.
- Approval-link pages, end-user auth (`signup`, `token`): not operator tasks.

## Scope cuts for the first release
Phase 1 ships read tools for every group + role gating + flags. Writes come in phase 2, confirmations and
advisors/types in phase 3. See 10-buildplan.
