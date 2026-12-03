-- The model gateway (/llm/v1): what each model costs, and what each run and agent spent on models.

-- Prices in micro-dollars per million tokens (so $0.10 is 100000). `source` is default (shipped with Forkbase, updated
-- by a new version) or admin (set by an admin, kept). `cached_input` is the price of input read from the provider's
-- cache; null: the input price.
create table gateway.prices (
    model text primary key,
    input_micros bigint not null,
    output_micros bigint not null,
    cached_input_micros bigint,
    source text not null,
    updated_at bigint not null
);

-- Running totals for budgets, per run (or `agent:<id>` for calls made with an agent's token) and UTC day
-- (YYYY-MM-DD). Cost is in micro-dollars; `unmetered` counts calls whose usage the provider didn't report, and
-- `unpriced` those whose model has no price. The ledger's `llm` entries hold each call.
create table gateway.usage (
    scope text not null,
    day text not null,
    run_id text,
    agent_id text,
    calls bigint not null,
    input_tokens bigint not null,
    output_tokens bigint not null,
    cost_micros bigint not null,
    unmetered bigint not null,
    unpriced bigint not null,
    updated_at bigint not null,
    primary key (scope, day)
);
create index usage_agent_day on gateway.usage (agent_id, day);
create index usage_run on gateway.usage (run_id);
