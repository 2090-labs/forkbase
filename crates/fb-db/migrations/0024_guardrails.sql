-- Guardrails: what a policy's `[forkbase.guardrails]` found in what agents said, sent and changed. One row per finding;
-- never the value itself for personal data or keys (`sample` is masked). Times are Unix milliseconds.

create table agents.guardrail_hits (
    id text primary key,
    -- the run it happened in; null for a call made with an agent's own token
    run_id text,
    agent_id text,
    agent text,
    policy text,
    -- pii, secret, term, injection, tool_args, check or limit
    kind text not null,
    -- the kind of personal data or key, the word, the pattern, the tool, the check or the limit
    what text not null,
    -- input, output, tool, merge or run
    dir text not null,
    -- redact, block, hold, flag or reject
    action text not null,
    sample text,
    at bigint not null
);
create index guardrail_hits_run on agents.guardrail_hits (run_id);
create index guardrail_hits_at on agents.guardrail_hits (at);
