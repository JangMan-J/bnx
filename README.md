<p align="center">
  <img src=".github/assets/banner.svg" alt="bnx — npx for crates" width="100%">
</p>

Run a Rust command without installing it globally. bnx finds a prebuilt
executable for your platform, verifies it, caches it, and runs it.

```sh
cargo install --locked bnx
bnx just --version                  # run a tool by crate name
bnx rg --version                    # run rg from ripgrep
bnx -p ripgrep@16.0.0 rg --version   # select a package and exact version
bnx --update                        # refresh the verified listing, not bnx
```

Prebuilt bnx binaries are also available from [GitHub Releases](https://github.com/JangMan-J/bnx/releases/latest).

## Running tools

bnx matches a crate name or executable name against a listing of verified
release archives. When several packages match, bnx prompts in a terminal and
reports the choices without prompting in scripts. Use `-p PACKAGE EXECUTABLE`
to pick one explicitly. Arguments after the tool name go straight to the tool.

On the first lookup, bnx downloads the current listing and falls back to the
bundled snapshot if the download fails. Later lookups use that local copy,
checking for additions on a miss. Use `bnx --update` to refresh it. bnx checks
the archive's SHA-256 before caching the selected executable. It does not
compile missing binaries or fall back to unverified downloads.

```sh
bnx --list                 # show cached executables
bnx --clean ripgrep         # remove cached executables for ripgrep
bnx --offline rg --version  # use the local listing and binary cache only
bnx --help
```

Set `BNX_CACHE_DIR` to override the cache location. `BNX_OFFLINE=1` is equivalent
to `--offline`; `BNX_SOURCE` or `--source FILE-OR-HTTPS-URL` selects a custom listing.

bnx forwards the tool's exit status. If bnx itself fails, it prints a
diagnostic to stderr:

| Code | Meaning |
| ---: | --- |
| 64 | Invalid usage |
| 65 | Integrity check failed |
| 66 | Name not found |
| 67 | No prebuilt executable for this request |
| 68 | Requested version unavailable |
| 69 | More than one match; specify a package or executable |
| 70 | Internal error |
| 74 | Listing, registry, or archive unavailable |

## Releasing bnx

The root `Cargo.toml` is the workspace manifest. The published package and its
version live in [`crates/bnx/Cargo.toml`](crates/bnx/Cargo.toml). The internal
`bnx-worker` package is not published to crates.io.

For a runner code release, start from a clean `main` checkout with Cargo,
an authenticated `gh`, `jq`, and `xz`:

```sh
./scripts/release X.Y.Z
git push origin main
```

The script downloads the current listing and commits it with the updated Cargo
version and lockfile. [CI and release](.github/workflows/check.yml) checks the
commit, builds six `.tar.gz` archives and one Windows `.zip`, and publishes them
with `SHA256SUMS` to GitHub. It then publishes that same version to crates.io
using trusted publishing. A push with an already-published version runs CI
without rebuilding or republishing the release.

[Listing maintenance](.github/workflows/maintain.yml) tracks crates.io,
reconciles and sweeps the listing, and publishes the daily listing package.
[The live probe](.github/workflows/live.yml) checks the public service without
publishing anything. Neither workflow releases a new bnx version.
See [the implementation notes](design/implementation.md#commands-and-workflows)
for the schedule.
