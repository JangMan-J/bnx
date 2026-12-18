# Building the runner and its listing

One Cargo workspace in this repository builds both programs: the runner `bnx`, published to crates.io and released as prebuilt archives, and the worker `bnx-worker`, which runs only in GitHub Actions and maintains the listing on the `automation/backfill` branch. Both are Rust. They share one library module for everything the two sides must agree on: the record format, name rules, shard placement and how an archive is read. The runner extracts exactly the members the worker inspected, because the same code finds them.

The existing 0.3 code and the Python worker (`index/*.py`) are replaced. Parts of them are reused as noted in *Salvage*.

## What the protocol requires, and what this plan chooses

The protocol's obligations, which any construction must keep:

- Resolution finishes before any download, and arguments after the name never reach resolution.
- An archive is extracted only after its SHA-256 matches the record, and an entry becomes valid only at one atomic rename that already contains `archive.sha256`.
- Clean runs print nothing; the program replaces the runner (`execve`) on Unix.
- The listing holds only releases accepted by the worker's rules, and the feed cursor never advances past events whose results weren't published.

Everything else below (crate layout, module names, on-disk state files of the worker, the store format, cadences inside the protocol's limits) is this plan's choice. A builder can reshape it as long as those obligations hold.

## 1. Workspace and modules

```text
bnx/
├── Cargo.toml                 # [workspace] members = ["crates/bnx", "crates/worker"]
├── AGENTS.md
├── scripts/check              # the gate
├── crates/
│   ├── bnx/                   # published package `bnx`: lib (shared) + bin (runner)
│   │   ├── src/lib.rs         # pub mod listing; pub mod archive;
│   │   ├── src/listing/
│   │   │   ├── record.rs      # Record, Release, Target types; parse + validate
│   │   │   ├── name.rs        # name grammar, canonical form, version grammar
│   │   │   └── shard.rs       # shard key (first SHA-256 byte), placement of a record
│   │   ├── src/archive.rs     # open .tar.gz/.tgz/.tar.xz/.tar.zst/.tar.bz2/.zip, walk regular members,
│   │   │                      # safe-path check, platform header check, extract one member
│   │   ├── src/main.rs        # entry: cli::parse → run → exit code
│   │   ├── src/cli.rs         # options-before-name grammar, usage text
│   │   ├── src/error.rs       # Kind {Usage, Integrity, NotFound, NoPrebuilt, VersionUnavailable,
│   │   │                      #       ChoiceRequired, Unavailable, Internal} → code, "bnx: KIND: DETAIL"
│   │   ├── src/host.rs        # host target candidates, musl detection
│   │   ├── src/net.rs         # one HTTP agent: proxy env, timeouts, size limits, User-Agent
│   │   ├── src/source.rs      # local copy (packaged snapshot / --update), miss lookups, history, custom source
│   │   ├── src/resolve.rs     # pure: (records, history, cache view, host, request) → Resolution
│   │   ├── src/prompt.rs      # collision list + interactive choice
│   │   ├── src/cache.rs       # layout, entry validity, cache view for offline, --list, --clean
│   │   ├── src/fetch.rs       # lock, download, verify, extract to staging, rename
│   │   ├── src/diagnose.rs    # crates.io API lookup that words a miss
│   │   └── src/exec.rs        # execve with argv[0]; Windows spawn-and-wait
│   └── worker/                # package `bnx-worker`, publish = false
│       └── src/
│           ├── main.rs        # subcommands: maintain | sweep-assets | sweep-weekly | backfill | import
│           ├── store.rs       # canonical store read/write, generation of shards + history files
│           ├── feed.rs        # crates.io-index git fetch, commit → events
│           ├── cratesio.rs    # crates.io API client (1 req/s), version metadata
│           ├── github.rs      # GraphQL batches (releases by tag, assets, digests), release downloads
│           ├── accept.rs      # the acceptance rules for one release
│           ├── digests.rs     # published digests: GitHub digest + checksum files
│           ├── retry.rs       # late-binary schedule
│           └── publish.rs     # write changed files, one commit, fast-forward push
└── design/ …
```

Dependencies point one way: `listing` and `archive` depend on nothing else in the crate. `resolve` is pure and depends only on `listing` types, so every resolution case is testable without network or disk. `source`, `cache` and `fetch` do I/O; `cli`, `prompt`, `error` and `exec` sit at the edge. The worker depends on the `bnx` library (`listing`, `archive`) and never on the runner's I/O modules.

Only `bnx` is published. It becomes a library-and-binary package whose executable is `bnx`; its library is an internal interface (`#[doc(hidden)]`, no stability promise). `bnx-worker` stays unpublished and is built in Actions from the workspace.

Crates, all pure Rust so the seven release targets cross-build as today:

| Need | Crate |
|---|---|
| JSON | `serde`, `serde_json` |
| HTTP (rustls, proxy from environment) | `ureq` 3 |
| SHA-256 | `sha2` |
| tar, gzip, zip | `tar`, `flate2`, `zip` (deflate only) |
| xz, zstd, bzip2 | `lzma-rs`, `ruzstd`, `bzip2` (pure-Rust backend) |
| Windows console control | `windows-sys` (Windows target only) |

Dropped from 0.3: `toml` (no manifest reading), `etcetera` (the cache path is computed directly from `XDG_CACHE_HOME`/`HOME`/`LOCALAPPDATA`), `fs2` (`std::fs::File::lock`, stable since Rust 1.89), `anyhow` in the runner (typed `error::Kind`). The worker may use `anyhow`.

## 2. The runner

### Request flow

`main` → `cli::parse` (stops at the first positional; everything after it is an opaque `Vec<OsString>`) → `source::load(name)` → `resolve::resolve` → on collision `prompt::choose` → `cache::lookup` → `fetch::fetch` if not valid → `exec::run`. Errors bubble as `error::Kind` and are printed once in `main`. Nothing writes to stdout/stderr on the success path.

### Listing source (`source.rs`)

- Lookup file URL `https://raw.githubusercontent.com/JangMan-J/bnx/automation/backfill/links/XX.json`; history URL `…/history/<exact crates.io name>.json`; listing package URL as above.
- Local copy: `CACHE/.listing/listing.json` (from `bnx --update`) or the packaged snapshot, whichever has the later `taken`. The packaged snapshot is `crates/bnx/listing.json.xz`, the listing package as downloaded at release time, embedded with `include_bytes!` (≈1.4 MiB) and decompressed with `lzma-rs` on first use in a process. Lookups read only the local copy; `source::load` contacts the network only on the two misses the protocol names, caching lookup files at `CACHE/.listing/links/XX.json` and history at `CACHE/.listing/history/<name>.json`. `--update` downloads `https://github.com/JangMan-J/bnx/releases/download/listing/listing.json.xz`, validates every record, and renames it into place.
- `--source`: read the whole file (path or `https://`) on every request, validate it with `record`, and don't cache it. A custom source has no history files, so a pin matches only a release in its records.

### Resolution (`resolve.rs`)

Input: candidate records (newest), optional history per package, the cache view (verified entries), host target order, and the request (`Name{name, pin}` or `Package{pkg, exe, pin}`). Output: `One(Match)`, `Many(Vec<Match>)` or `None(Miss)`, where a `Match` names package, version, executable, target triple and the archive record (or the cached entry when resolved offline). The rules are the protocol's steps 1–2, host filtering, pin filtering (newest, non-yanked history, verified cache) and canonical package matching. `Miss` carries what's needed to word the error without another lookup (package exists in listing but not for host; pin not listed; nothing).

### Cache and fetch (`cache.rs`, `fetch.rs`)

Layout per the protocol: `CACHE/PACKAGE/VERSION/TARGET/{bin/…, archive.sha256, used-at}`, `PACKAGE` being the exact crates.io spelling from the record.

An entry is valid when `archive.sha256` exists, equals the record's digest (or, offline, merely exists) and every listed executable is a regular file under `bin/`. A directory without `archive.sha256` is not an entry; `--list` and the cache view skip it.

Fetch sequence (the only writer of entries):

1. `create_dir_all(CACHE/.locks)`; open `CACHE/.locks/PACKAGE-VERSION-TARGET.lock`; `File::lock()` (exclusive, blocking).
2. Re-check validity; if valid, unlock and return.
3. Download into memory via `net` (120 s, 256 MiB cap); SHA-256 compare → `Integrity` on mismatch.
4. `staging = CACHE/PACKAGE/VERSION/.staging-<pid>`; remove if present; for each `bins` entry, `archive::extract(bytes, member_path, staging/bin/EXE[.exe])` (exact member path, regular file only, safe path), `chmod 0755` on Unix; write `staging/archive.sha256`; `fsync` each file and the staging directory.
5. If `TARGET` exists (an invalid leftover), remove it. `rename(staging, TARGET)`; `fsync(VERSION dir)`.
6. Unlock.

Stale `.staging-*` directories are ignored by lookups and removed by `--clean`. A fetch never deletes another process's staging directory except its own PID's.

`used-at` is touched (mtime) just before exec.

### Exec (`exec.rs`)

Unix: `std::process::Command::new(path).arg0(exe_name).args(rest).exec()`; the only return is an error (`Internal`). Windows: `SetConsoleCtrlHandler(None, TRUE)` to ignore Ctrl-C/Ctrl-Break in the runner, spawn with inherited handles, wait, `std::process::exit(code)`.

### Errors and prompt

`error::Kind` maps 1:1 to the protocol's table (64–70, 74). `diagnose.rs` runs only on `Miss::Nothing` and only online: `GET https://crates.io/api/v1/crates/NAME` (5 s), reading `crate.name`, the default version's `bin_names` and `has_lib`. `prompt.rs` requires `stdin.is_terminal() && stderr.is_terminal()`, prints the list to stderr, reads lines, Enter = 1, EOF → `ChoiceRequired` ("cancelled").

## 3. The listing and its worker

### Data branch layout (`automation/backfill`)

| Path | Written by | Read by | Content |
|---|---|---|---|
| `store/<p>/<name>.json` | worker | worker | canonical store: per package, every release the worker decided (`targets`, `yanked`), each release's crates.io `repository`, and the package's crates.io creation marker |
| `links/XX.json` | worker (generated) | runner, 0.3 clients | newest non-yanked release per package, placed per protocol |
| `history/<name>.json` | worker (generated) | runner | earlier releases, yanked ones marked |
| `state/feed.json` | worker | worker | last crates.io-index commit compared against, and when |
| `state/retry.json` | worker | worker | versions awaiting late binaries: name, version, published-at, attempts |
| `state/sweeps.json` | worker | worker | last daily and weekly sweep times and cursors |
| `state/conflicts.jsonl` | worker | people | one line per reported conflict |

`<p>` is the first two characters of the canonical name, to keep directories small. `store/` is the only source of truth; `links/` and `history/` are regenerated from it for every package a run touched, so they can't drift from each other.

### One run = one commit

Every worker command follows the same commit boundary per batch: check out the data branch, compute a batch's changes in memory, write the changed `store/`, regenerated `links/` and `history/` files and the `state/` files, `git commit`, `git push` (fast-forward only). If the push is rejected, the run fails without retrying; the next run starts from the last pushed state. Because `state/feed.json` is committed with the results, an event is either fully published or re-read next time, and handling an event twice gives the same store.

`maintain.yml` runs listing maintenance for each schedule or for a command chosen in a manual run. Its `bnx-listing-writer` concurrency group serializes writes.

### Commands and workflows

| Command | Workflow trigger | Work |
|---|---|---|
| `maintain` | every 15 min (`*/15 * * * *`) | feed changes since `state/feed.json`; acceptance attempts for new versions; due retries |
| `reconcile` | daily | compare every listed release with the crates.io database dump |
| `sweep-assets` | hourly, in chunks | GraphQL asset metadata for listed archives, one slice per run so every archive is checked once a day; re-verify changed assets |
| `sweep-weekly` | resumes hourly; a completed pass waits seven days | try every undecided crates.io version that declares executables and names a GitHub repo, reading `bin_names` and `repository` from the dump |
| `package` | daily | build `listing.json.xz` from `store/` and replace the asset on the `listing` prerelease (`gh release upload listing listing.json.xz --clobber`, creating the prerelease if missing). No commit, no version change |
| `import` | once | convert today's `progress.json` records into `store/` |

**Releasing the runner.** A runner release is only for code changes. `scripts/release X.Y.Z` downloads the current listing package into `crates/bnx/listing.json.xz`, sets the version in `crates/bnx/Cargo.toml` and `Cargo.lock`, and commits both; pushing that commit to `main` starts `check.yml`, which releases as today (seven archives, the GitHub release, crates.io trusted publishing). `check.yml` refuses to release if the packaged listing's `taken` is more than 8 days before the release commit.

**Backfill is not maintenance.** Maintenance is the light, ongoing work above, on CI runners. Backfill is a manual job, `bnx-worker backfill`, run by hand on the maintainer's machine once, and again only to correct a faulty run. It reads the listed packages from a checkout of the data branch, finds earlier releases (`git ls-remote` + derived names, 16 parallel downloads) and appends each accepted release to a local results file, which also lets it resume after an interruption. Nothing is pushed while it runs. When it finishes, `bnx-worker backfill --merge` adds those releases to `store/` on the current tip of the data branch in one commit, regenerates the affected history files and pushes; a release the maintenance jobs decided in the meantime keeps their decision.

**Feed (`feed.rs`).** Uses `crates-index-diff` 34 (gitoxide), the library docs.rs-style followers use, on a bare clone of `rust-lang/crates.io-index` kept in the Actions cache (≈480 MB; a fresh clone takes ~10 s). Each run fetches `master`, then calls `changes_between_commits(last, current)` with `last` from `state/feed.json`. The library compares trees, so the weekly collapse doesn't matter. If `last` isn't in the clone (cache evicted after a collapse), the run fetches that one commit by SHA with `--depth=1` from `crates.io-index` or, failing that, `crates.io-index-archive` (measured: 217 s, ~400 MB); if neither has it, it sets `last` to `current` and relies on `reconcile`. Mapping: `Added` → new version; `AddedAndYanked` → ignored unless listed; `Yanked`/`Unyanked` → yank events; `VersionDeleted`, `CrateDeleted` → deletions. A new version needs `bin_names` and `repository`, which the index lacks: `cratesio.rs` reads them from the crates.io API (1 request/second, `User-Agent: bnx-worker (github.com/JangMan-J/bnx)`); a GitHub repository goes to `accept.rs`.

**Reconcile (`dump.rs`).** Streams `https://static.crates.io/db-dump.tar.gz` (≈2.5 GB) and reads the timestamp, `crates.csv` and `versions.csv` from the tar stream. The ID in `deleted_crates.csv` belongs to the deletion record, not the crate. A changed crate ID retires the previous package. For releases published by the dump timestamp: missing version → version deleted; `yanked` differs → yank event; `repository` differs from the recorded one → reported (the release keeps its record, per protocol). The same pass gives `sweep-weekly` its candidates without API calls.

**Budgets.** When GitHub reports a rate limit or the worker reaches its quota reserve, the weekly sweep logs the reason and leaves the unfinished batch for the next hourly run. Other access errors fail the run. `GITHUB_TOKEN` allows 1,000 GraphQL points per hour per repository. Measured cost: 1 point for a query covering 40 releases with up to 100 assets each, and 1 point for 40 repositories × 3 tag lookups. The daily asset sweep over all listed releases after backfill (~94k) is ~2,400 points, spread over 24 hourly chunks of ~100. `maintain` uses a few points per run. The crates.io API is used only for new versions: the measured week had 112,430 added versions, about 170 per 15-minute window, so about 3 minutes of a run at 1 request/second.

**Runs that overlap or don't happen.** GitHub keeps at most one pending run per concurrency group and cancels the older pending one, delays scheduled runs under load and can drop them, and disables schedules in a public repository after 60 days without activity. So: every command is time-boxed to 10 minutes, commits after each completed batch rather than once at the end, and resumes from `state/`; a cancelled or dropped run just leaves more work for the next one. Nothing outside GitHub watches the job: a missed run only delays changes, and the daily `reconcile` repairs anything the feed skipped. Whether the worker's own pushes to `automation/backfill` count as activity for the 60-day rule isn't documented (see the open question at the end).

`accept.rs`, for one (package, version, repository): look up the protocol's six tag names in order with one batched GraphQL query (`release(tagName:)` per candidate, skipping drafts and prereleases) and take the first that exists; list that release's assets; if a `dist-manifest.json` is among them, download it and take the archives its `artifacts` assign to each target for this `app_name`/`app_version`; otherwise build the protocol's exact candidate names for each supported triple (`N` = package, then each declared executable; ten name forms; six extensions) and take the first present in that order; download; `archive::` walk regular members, match declared executables by name (`exe`, `exe-<target>`, `exe-<version>-<target>`, plus `.exe` on Windows), check safe paths and headers; `digests.rs` collects GitHub's digest and checksum-file lines and requires agreement; record targets with at least one executable.

The worker records only the eight triples a runner can use: `x86_64`/`aarch64` × `unknown-linux-gnu`, `unknown-linux-musl`, `apple-darwin`, `pc-windows-msvc`.

## Testing failures

Every failure the protocol names must be reproducible on demand, with its exact exit code and `bnx: KIND: DETAIL` line, without the public internet.

**Decisions are pure, so most cases are table tests.** `cli::parse` (usage), `record::validate` (malformed records), `resolve` (not found in listing, no build for this host, version unavailable, collision), `diagnose::classify` (a crates.io API response → not found / library / no verified prebuilt) and `fetch::verify` (digest) take values and return values. Each protocol row gets a table entry whose expected text is copied from the protocol's examples.

**Which failure wins** follows the order the runner works in, and each adjacent pair gets a test: a usage error is reported before any lookup; pins are filtered before collisions are counted (two providers of which only one lists the pin is a clean resolution, and neither listing it is *version unavailable*); a collision is reported before anything is fetched; crates.io is asked only when resolution found nothing; integrity and *unavailable* arise only while fetching.

**End to end through the real binary.** A cargo feature `test-endpoints`, off in every release build, lets the binary read `BNX_TEST_LISTING_URL` and `BNX_TEST_CRATES_IO_URL` and accept `http://127.0.0.1` archive URLs. The integration tests start a small HTTP server on a thread (std `TcpListener`) that serves shards, history files, archives and crates.io responses, and can answer 404, wrong bytes, an oversized body or nothing at all. Every row of the failure table is driven through it, asserting exit code, the stderr line and empty stdout. The release workflow builds without the feature, and one check runs the release binary with `BNX_TEST_LISTING_URL` set to confirm it's ignored.

Cases that need no seam:
- *unavailable*: `HTTPS_PROXY=http://127.0.0.1:1` (the proxy port refuses connections) with an unknown name and an empty cache, and `bnx --update` the same way; a known name must still run silently from the packaged snapshot;
- *internal*: a cache directory without write permission;
- *choice required* in a terminal: `script -qec` on Linux, `script -q /dev/null` on macOS; Windows runs only the non-terminal case;
- a program that itself exits with 64–74, or dies by a signal, reports that status unchanged.

**Against the real services**, a separate opt-in workflow (daily and on demand, never part of the gate) runs `bnx serde`, `bnx rg2`, `bnx ripgrep@0.0.9` and `bnx rg --version` against crates.io and the live listing, so a change in crates.io's API or the listing's shape shows up without breaking ordinary CI.

**Worker failures** use the same local server with recorded GitHub GraphQL and crates.io responses: each acceptance rejection (no tag, no matching asset, digest disagreement, no declared executable, bad header) and each feed change kind, replayed from a small fixture index repository built in the test.

## 4. Salvage

| From | Keep | Leave out, and why |
|---|---|---|
| `src/target.rs` | host candidates and `ldd --version` musl probe | — |
| `src/install.rs` | tar/zip member streaming in `extract_bin` (into `archive.rs`) | `matches_path` file-name fallback (protocol: exact member path); raw `"bin"` format; marker written *after* the rename and fixed `staging` name (breaks atomic validity); delete-then-rename of `bin/`; `ensure_locked`, `try_prebuilt`, `cargo_install`, `verify_if_sums_available` (source builds and unlisted downloads are retired) |
| `src/index.rs` | `download_shard`'s temp-file-and-rename; `choose`'s TTY loop | exact-crate-name precedence over providers (protocol makes that a collision); Windows-only providers in choices; bundled `index/links.json` |
| `src/run.rs` | `exec_path` | positional binary selector (`bnx roger-wilco roger mcp`), which the kernel rules out |
| `src/spec.rs` | `name@version` parsing | — (gains canonical form, rejects ranges) |
| `src/cache.rs` | `used-at` touch | `list`/`gc` subcommands (become `--list`/`--clean`) |
| `src/binstall.rs`, `src/crates_io.rs` | the User-Agent constant | binstall metadata, manifest download, crates.io version resolution |
| `index/refresh.py` | the logic of `inspect_archive` and `expected_hash` (ported, not imported): safe paths, header magic, checksum-file parsing | its asset regex (replaced by the protocol's exact name list), all-or-nothing `bins`, `.tar.gz`/`.zip` only, `v?X.Y.Z`-only tags (which skipped every package-prefixed workspace tag) |
| `index/grow.py`, `discover.py`, `bootstrap.sh`, `index.yml`, `catalog.jsonl`, `progress.json` | `progress.json` records as `import` input; the data-branch worktree pattern of `index.yml` | hourly 300-repo rotation, catalog ranking, local bootstrap |
| `design/prototypes/` | evidence only | not imported |

## 5. Build order

Each step is done when its observable checks pass; later steps build on it.

1. **Workspace, gate and `listing`.** Move the crate under `crates/bnx`, add `crates/worker`, `scripts/check`. Record validation rejects: missing or uppercase `sha256`, `http://` URLs, unknown extensions, unsafe `bins` paths. `canonical("Serde_JSON") == canonical("serde-json")`. Shard keys agree with today's published branch: the shard for `rg` contains `ripgrep`, the shard for `fd` contains `fd-find`.
2. **`archive`.** Each of the six formats: a generated fixture extracts the right member; a member with `..`, an absolute path or a symlink is refused; a wrong header is refused. Real archives: ripgrep 16.0.0 musl `.tar.gz`, a cargo-dist `.tar.xz`, a `.tar.zst`, ripgrep's Windows `.zip`.
3. **`resolve`.** Table of protocol cases with fixture records: `rg` → ripgrep; `grep` on Linux → fastgrep only, on Windows → both (collision); `dora` → collision of `dora` and `dora-cli`; `skim` → collision with `rskim`; `roger-wilco` → collision of its two executables; `-p roger-wilco roger` → one; `UU_Grep` → `uu_grep`; pins to newest, to history, to a yanked release (refused), to a cached-only version; offline resolution from the cache view only.
4. **`net` + `source` + local copy.** With the proxy pointed at a closed port: the packaged snapshot resolves `rg`; after `--update` (from the test server) a newer downloaded copy wins and an older one loses; an unpinned known name never opens a connection; an unknown name fetches only its lookup files, and a pin missing locally reads history, then lookup files; a failed `--update` leaves the previous copy and exits 74; with no downloaded copy, the first lookup fetches the package silently, and if that fails runs from the packaged snapshot and tries again next time. Offline (`--offline`, or no network) with a miss → cache view; `HTTPS_PROXY`/`NO_PROXY` honored (see probe list); custom source file and URL.
5. **`cache` + `fetch`.** Digest mismatch → exit 65 and no files created; `kill -9` during extraction leaves only `.staging-<pid>`, the next run succeeds; four concurrent cold runs against a local HTTP server download once and all exit 0; a directory without `archive.sha256` is never run.
6. **`cli`, `error`, `prompt`, `exec`, `diagnose`, failure tests.** Every row of the failure table, through the local test server, per *Testing failures*. `bnx rg` with no args: stdout, stderr and exit status identical on first run, second run and direct `rg`; `bnx rg -p foo` passes `-p foo`; `argv[0]` is the executable name (an example binary that prints its `argv[0]`); a signal-killed program reports signal death; collision in a terminal (`script -qec`) and without one; each exit code in the table; `serde` → "is a library", `rg2` → not found, offline miss → not found.
7. **Worker `store` + generation + `import`.** Importing today's `progress.json` and generating `links/` yields, for every package, the same newest record as the live branch; `bnx` 0.3.1 resolves `rg` and `fd` from the generated shards.
8. **`accept` + `digests`.** ripgrep 15.2.0 accepted with GitHub and checksum-file digests; `nvmrc` 0.0.1 macOS arm64 rejected (stale `SHA256SUMS`); `lopatnov-conduit` 2.5.0 lists `x86_64-unknown-linux-gnu` from `conduit-x86_64-unknown-linux-gnu.tar.gz` via its `conduit-<target>` member and lists no musl target (only `…-musl-gateway` exists); `teams-cli` 0.2.11 lists `teams` only; `cupld` 0.4.0 is read through its `dist-manifest.json`; a fixture repository tagged `foo-v1.2.0` and `foo-server-v1.2.0` gives each package its own release, and one tagged only `v1.2.0` gives both packages that release; a release with no declared executable is not listed.
9. **`feed` + `maintain`.** `changes_between_commits` between the 2026-12-07 snapshot and a post-collapse `master` reports added, yanked, unyanked, version-deleted and crate-deleted changes (measured: 115,012 in 17 s); `axle-mcp 0.2.5` and `kerb-sdk 0.3.0` come out yanked and, where newest, promote the previous release; replaying the same pair twice leaves the store unchanged; a crate deletion removes store, shards and history, and a later re-creation of the name starts empty; with the clone deleted, the run recovers the old commit by SHA.
10. **`reconcile`, `retry`, `sweep-assets`, `sweep-weekly`.** A listed release yanked in the dump but never seen in the feed is marked yanked by `reconcile`; a version whose release appears 2 h later is accepted at the 6 h attempt; an asset replaced with different bytes loses its target and adds a line to `state/conflicts.jsonl`; the asset sweep spends no more than its hourly share of GraphQL points.
11. **Workflows.** `maintain.yml` follows the feed, sweeps, reconciles, and replaces the daily `listing` asset without changing the runner version. CI (`check.yml`) builds the workspace and publishes only `bnx`. `live.yml` probes the public listing and registry separately.
12. **`backfill`, once, locally.** The single pass over the census (≈86k earlier releases), resumable from its local results file, then one merge commit; a release `maintain` decided meanwhile is left as `maintain` decided it; shard sizes stay at today's; history files within the measured bounds.
13. **Release.** README for the new invocation and exit codes; version bump to 0.4.0 on `main`, which the existing workflow tags, builds, releases and publishes.

## Open: running the worker on GitHub Actions

GitHub's terms for Actions rule out "any activity that places a burden on our servers, where that burden is disproportionate to the benefits provided to users (for example, don't use Actions as a content delivery network …)" and, on GitHub-hosted runners, "any other activity unrelated to the production, testing, deployment, or publication of the software project associated with the repository". Misuse can lead to disabled repositories or a suspended account. The worker maintains data this project publishes, but serving the listing to every runner from `raw.githubusercontent.com` is the part most open to the "disproportionate burden" reading. GitHub has already blocked the best-known keepalive action. The backfill runs on the maintainer's machine, not on Actions, which removes the heaviest load. What remains on Actions is `maintain`, `reconcile` and the asset sweep: small, hourly or slower, and part of publishing the project's listing. Runners now contact `raw.githubusercontent.com` only on a miss (an unknown name or an unlisted pin); everything else comes from the packaged snapshot or the listing package, a release download.

## Probes still to run

- `ureq` 3 honoring `NO_PROXY` as well as `HTTPS_PROXY`.
- `bzip2` 0.6's default backend is pure Rust and cross-builds for `aarch64-unknown-linux-musl` and `x86_64-pc-windows-msvc`; same for `lzma-rs` and `ruzstd`.
- `Command::arg0` + `exec` gives the program `argv[0]` equal to the executable name.
- Directory rename and `fsync` ordering on Windows (rename of a directory onto a missing target).
