-- The instance row is one: two processes starting together on a fresh database each inserted one. A database where
-- that happened keeps the first id; the column `one` (always true) with a unique index refuses a second row.
delete from forkbase.instance where id <> (select min(id) from forkbase.instance);
alter table forkbase.instance add column one boolean not null default true;
create unique index instance_one on forkbase.instance (one);
