-- The instance: one row, made on first start, naming this Forkbase and the database mode it was set up in.
create table forkbase.instance (
    id text primary key,
    mode text not null check (mode in ('postgres', 'chronos')),
    created_at timestamptz not null default now()
);
