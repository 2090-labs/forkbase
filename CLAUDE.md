# Chronobase — working here

- Builds and tests go through `ctest` (see `~/Code/chronos/CLAUDE.md`): `ctest check` while coding, `ctest` to build
  and test. Never plain `cargo build`/`cargo test`.
- Every feature works in **both database modes** (`postgres`, `chronos`), and its tests run on both. The e2e tests skip
  without a server unless `CHRONOBASE_E2E_REQUIRED=1`.
- Migrations in `crates/cb-db/migrations/` are append-only and must run on Postgres 16 and on the Chronos engine:
  plain DDL, no extensions, ids made in Rust.
- The engine is driven as a program (`cb-engine`), never linked. Secrets never go to its process but its own tokens.
- One PR per milestone (`docs/ROADMAP.md`).
