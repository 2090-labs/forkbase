-- When each staged memory change of a merged run was applied to `memory.items` (null: waiting). Applying again after
-- a crash skips the ones done.
alter table memory.pending add column applied_at bigint;
