-- The instance: one row, made on first start, naming this Chronobase and the database mode it was set up in.
create table chronobase.instance (
    id text primary key,
    mode text not null check (mode in ('postgres', 'chronos')),
    created_at timestamptz not null default now()
);
