# bnx — npx for crates

Run a crate's binary without installing it globally. bnx checks a curated
index of publisher archives first, then tries cargo-binstall metadata or
a source build for versions and targets outside the index.

```sh
bnx links ripgrep                    # print indexed URLs for all targets, offline
bnx ripgrep --version                 # runs rg
bnx fd-find Cargo.toml                # passes the pattern to fd
bnx roger-wilco@0.1.7 roger mcp       # multi-bin crate: name the bin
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
   1 h to avoid a network request on each run).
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

## Curating the binary index

[`index/links.json`](index/links.json) lists one reviewed release per crate.
`bnx links crate[@version]` reads the bundled snapshot without installing anything.
A miss means **not indexed**, not that binaries don't exist. To use a newer
reviewed snapshot without rebuilding bnx, set `BNX_INDEX` to its local path.
Trust this file like executable code: it selects both downloads and digests.

1. Use the extracted crates.io dump to propose entries locally (requires uv):
   ```sh
   uv run index/discover.py ripgrep fd-find --dump ~/Downloads/db-dump
   # Optional: restrict the scan to candidates in existing checksum harvests.
   uv run index/discover.py --dump ~/Downloads/db-dump --harvest /path/to/assets-*.jsonl
   ```
2. Review the repository and binary names before adding an entry to
   [`index/crates.json`](index/crates.json). Set `prefix` if the filename
   starts with a different name (e.g. `fd` for `fd-find`).
3. Run `python3 index/refresh.py` and review the diff. It checks GitHub's
   latest stable release against the sparse registry, not a guessed Git tag.
   It accepts `<prefix>-<tag>-<target>.tar.gz` or `.zip` assets with a GitHub
   digest or publisher checksum. The refresh checks the digest and requires archives to
   contain the named files with executable headers. It doesn't run them or
   prove their runtime compatibility. Unchanged pins reuse the inspected paths.

### Continuous backfill

The [hourly workflow](.github/workflows/index.yml) reads a separate
[`automation/backfill`](https://github.com/JangMan-J/bnx/tree/automation/backfill)
branch. Its `catalog.jsonl` groups crates by repository. `progress.json` records
the next repo, verification failures and pending candidates. Neither file is
used by the client.

The initial server pass runs four repo checks at a time and pushes checkpoints
about five minutes apart. Actions takes over at the end of the pass or after
three hours without a checkpoint. Each run starts up to 300 repos in batches
of 50, stops starting batches after ten minutes and wraps around at the end
of the catalog. It checks the sparse registry only for matching assets.

While a PR is open the scan continues without editing the PR. When review is
free, Actions rechecks up to 25 additions (one per repo) and 12 existing
entries and proposes the changes together. Failed checks leave existing pins
intact. Review the publisher and binaries before merging: a valid checksum
doesn't identify who controls a project. A rejected candidate can recur on
the next pass.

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
| `BNX_INDEX`     | trusted local links.json instead of the bundled snapshot |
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
