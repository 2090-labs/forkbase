# Contributing to Forkbase

Thanks for helping. Issues, docs fixes, examples and code are all welcome.

## Ways to help

- **Try it and tell us what broke.** A [bug report](https://github.com/2090-labs/forkbase/issues/new?template=bug.yml)
  with the version and the steps is the most useful thing you can send.
- **Ask and share in [Discussions](https://github.com/2090-labs/forkbase/discussions)**: questions, what you built,
  what you wish Forkbase did.
- **Fix the docs.** Every page is Markdown in [`docs/`](docs). After editing, run `sh docs/build-llms.sh` so the
  agent skills and `llms-full.txt` match.
- **Write code.** For anything bigger than a small fix, open an issue first so we can agree on the shape.

## Building

Rust (stable) and Node 20+.

```bash
cd dashboard && npm ci && npm run build && cd ..   # the dashboard, embedded at build time
cargo build --release                              # target/release/forkbase
cargo test
```

The end-to-end tests need a Postgres 16+ (`FORKBASE_TEST_PG`) and the Chronos engine (`FORKBASE_CHRONOS_BIN`).
Without them they print SKIPPED.

## Rules the code follows

- Every feature works in **both database modes**, your own Postgres and the bundled Chronos engine, and its tests run
  on both.
- Migrations in `crates/fb-db/migrations/` are append-only and run on Postgres 16 and on Chronos: plain DDL, no
  extensions.
- Agents never write to `main` directly. Anything new that changes data goes through a run, a policy and the ledger.
- User-facing changes get a line in [`CHANGELOG.md`](CHANGELOG.md) under Unreleased.

## Licence

Forkbase is under [FSL-1.1-ALv2](LICENSE). By contributing you agree your contribution is released under the same
licence.

Please follow the [code of conduct](CODE_OF_CONDUCT.md).
