# bnx — npx for crates

Run a tool by crate or executable name without installing it globally.
bnx finds a prebuilt binary for your platform, caches it, and runs it.

```sh
bnx just --version                    # runs just
bnx links ripgrep                     # print indexed URLs for all targets
bnx rg --version                      # runs rg from ripgrep
bnx fd Cargo.toml                     # runs fd from fd-find
bnx roger-wilco@0.1.7 roger mcp       # multi-bin crate: name the bin
```

## Why

MCP server configs, CI steps, and one-off tooling all want `npx`-style
"run this without a project". The Rust ecosystem had installers
(cargo-install, cargo-binstall) and project-scoped runners
(cargo-run-bin) but nothing ephemeral. bnx fills that gap.

## Install

```sh
cargo install bnx
```

## How it works

1. Looks up the name in the index, then resolves the selected crate's version
   on crates.io (`@latest` by default, cached for an hour).
2. For an exact index hit, downloads the archive from the publisher, checks
   the pinned SHA-256, and installs only the named files at the recorded paths.
   A failed check stops the indexed install. Linux glibc hosts can use musl builds.
3. On an index miss, downloads the published crate manifest and tries
   `[package.metadata.binstall]` or default URL templates. This path checks
   `SHA256SUMS` or a per-asset `.sha256` when available. Binaries are cached
   in `$XDG_CACHE_HOME/bnx/<crate>/<version>/<target>/bin/`.
4. Falls back to `cargo install --locked --root <cache>` when no prebuilt
   matches (set `BNX_NO_BUILD=1` to forbid this).
5. `exec`s the binary, forwarding args, stdio, and the exit code.

Concurrent runs are serialized with a lock file; a second process waits
for the first to finish installing and then uses the cache.

## Binary lookup

An exact crate name in the [index](https://github.com/JangMan-J/bnx/tree/automation/backfill/links)
wins. Otherwise, bnx looks for crates that provide the executable. For example,
`bnx rg pattern` runs `rg` from `ripgrep`, passing `pattern` through unchanged.
If the index has no match, bnx tries the original name as a crate on crates.io.

When several crates provide the same command, bnx lists them alphabetically.
Enter a number or press Enter for the first provider. Without a terminal, bnx
lists the choices and exits instead of reading piped input. In scripts, name
the crate and binary explicitly, for example `bnx fastgrep grep pattern`.

`bnx links name[@version]` prints download URLs without installing anything.
Both commands cache index files for an hour. Offline, bnx uses the cache and
a [small bundled index](index/links.json). A missing entry doesn't mean the
publisher has no binaries.

### Continuous backfill

The [hourly workflow](.github/workflows/index.yml) scans up to 300 repositories
in batches of 50. It stops starting batches after ten minutes and wraps around
at the end of `catalog.jsonl`. It checks matching releases against the sparse
registry, verifies SHA-256 digests, and looks for the expected binary names
and executable headers inside the archives. It doesn't run or vet the programs.

Actions publishes the resulting links and the scan checkpoint together on
`automation/backfill`. Failed checks leave the previous mapping intact. Each
`links/xx.json` lists providers by the first SHA-256 byte of the requested
crate or executable name.
The client reads these files directly, so new entries need no PR or bnx upgrade.
The index supplies download URLs and hashes; only run software you trust.

To seed a fresh data branch from an extracted dump, use an empty checkout
of `automation/backfill` for `$queue`. The optional snapshot contains one
JSON string per publisher download URL. The importer ignores scanner crate
labels, versions and hashes; it uses observed filenames only to rank repos.

```sh
uv run --no-project --with duckdb==2.0.1 python index/grow.py "$queue/catalog.jsonl" \
  --dump ~/Downloads/db-dump --snapshot publisher.jsonl --harvest /path/to/assets-*.jsonl
index/bootstrap.sh "$queue"  # authenticated gh and git, plus jq
```

The catalog is a snapshot. New crates enter the queue on a fresh seed;
repeat passes pick up new releases in the existing catalog.

## Commands

```sh
bnx list                    # show cached binaries
bnx gc [--max-age-days N]   # drop entries unused for N days (default 30)
```

## Environment

| Variable        | Effect                                        |
| --------------- | --------------------------------------------- |
| `BNX_INDEX`     | use a trusted local links.json instead of the online and bundled indexes |
| `BNX_CACHE_DIR` | override the cache directory                  |
| `BNX_OFFLINE`   | cache only; no network                        |
| `BNX_NO_BUILD`  | disable fallback to source builds             |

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
