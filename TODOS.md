# TODOs

Findings left for later, each with where it came from.

## Startup races (Codex on PR #1, P2)

- **Instance row:** two Postgres-mode processes starting together on a fresh database can each insert a
  `chronobase.instance` row (`crates/chronobase/src/lib.rs`, `instance`). Fix: a singleton key (`one boolean primary
  key default true check (one)`) in a new migration, and read back the winning row after a unique violation.
- **secrets.json:** two first-time `init`/`start` runs on one data folder can each write their own secrets, and the
  second replaces the first (`crates/cb-core/src/secrets.rs`). Fix: create the file with `create_new` (O_EXCL) and,
  when it already exists, load it.
