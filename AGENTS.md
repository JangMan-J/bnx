# bnx

- Design: `design/kernel.md` (product), `design/protocol.md` (behavior), `design/implementation.md` (construction). Don't edit `kernel.md` or `protocol.md` while building; raise a conflict instead.
- Gate: `./scripts/check` (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`).
- Releases: bumping `version` in `crates/bnx/Cargo.toml` on `main` publishes a GitHub release and the crates.io package. Release only for code changes, with `scripts/release X.Y.Z`, which also refreshes `crates/bnx/listing.json.xz` from the weekly listing package. The weekly listing package never changes the version. Don't edit `listing.json.xz` by hand.
- Hygiene: `target/`, `design/research/` and `design/prototypes/` stay out of Git. Only the worker writes `automation/backfill`: its workflows on CI runners for maintenance, and the one-time `bnx-worker backfill --merge` run by hand locally. Never commit to it by hand.
- Boundaries: `listing` and `archive` depend on nothing else in the crate; `resolve` does no I/O; only `fetch` creates cache entries; only `exec` replaces the process. The worker uses the `bnx` library, never the runner's I/O modules.
- The `test-endpoints` feature (local test URLs, plain-HTTP archives) is for tests only. Release builds never enable it.
- Tests: fixture executables keep coreutils names (`echo`, `false`); Ubuntu's Rust coreutils rejects a symlink named anything else. Prove a check red with a fresh `CARGO_TARGET_DIR`; a shared target dir can hide a stale binary.
