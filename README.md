# bnx — npx for crates

Run a crate's binary without installing it globally. bnx fetches prebuilt
binaries using the crate's [cargo-binstall](https://github.com/cargo-bins/cargo-binstall)
metadata, caches them per version, and execs — typically ~10 ms on a warm
cache, ~1–2 s cold. If no prebuilt exists it falls back to `cargo install`.

```sh
bnx ripgrep --version                 # bin defaults to the crate name
bnx roger-wilco@0.1.7 roger mcp       # multi-bin crate: name the bin
bnx cargo-nextest@0.9 nextest run
```

## Why

MCP server configs, CI steps, and one-off tooling all want `npx`-style
"run this without a project". The Rust ecosystem had installers
(cargo-install, cargo-binstall) and project-scoped runners
(cargo-run-bin) but nothing ephemeral. bnx fills that gap.

## Install

```sh
cargo binstall bnx    # prebuilt, once releases exist
# or
cargo install bnx --locked
```

## How it works

1. Resolves `crate@version` against crates.io (`@latest` default, cached for
   1 h so warm runs never touch the network).
2. Downloads the crate's published manifest and reads
   `[package.metadata.binstall]` to find GitHub release assets for your
   target triple (glibc hosts also accept musl static builds).
3. Downloads the archive, verifies `SHA256SUMS` when the release publishes
   one, extracts the binaries into
   `$XDG_CACHE_HOME/bnx/<crate>/<version>/<target>/bin/`.
4. Falls back to `cargo install --locked --root <cache>` when no prebuilt
   matches (set `BNX_NO_BUILD=1` to forbid this).
5. `exec`s the binary, forwarding args, stdio, and the exit code.

Concurrent runs are serialized with a lock file; a second process waits
for the first to finish installing and then uses the cache.

## Commands

```sh
bnx list                    # show cached binaries
bnx gc [--max-age-days N]   # drop entries unused for N days (default 30)
```

## Environment

| Variable        | Effect                                        |
| --------------- | --------------------------------------------- |
| `BNX_CACHE_DIR` | override the cache directory                  |
| `BNX_OFFLINE`   | cache only; no network                        |
| `BNX_NO_BUILD`  | never fall back to building from source       |

## MCP server configs

Point your MCP client at bnx to run a server on machines without the
project checked out:

```json
{
  "mcpServers": {
    "roger": {
      "command": "bnx",
      "args": ["roger-wilco@0.1.7", "roger", "mcp"]
    }
  }
}
```

## Scope

Supported archive formats: `.tar.gz` and `.zip` (plus raw `.bin` assets).
Template variables: `{ name }` `{ version }` `{ repo }` `{ target }`
`{ archive-format }` `{ bin }` `{ binary-ext }` `{ target-family }`,
with per-target `overrides`. This covers the conventions used by
cargo-binstall, cargo-dist, and most hand-rolled release workflows.
