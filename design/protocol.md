# How the runner works

The runner is a single native executable, `bnx`, written in Rust. It reads a maintained listing of verified prebuilt releases, fetches the one executable a request resolves to into a private cache, checks it, and replaces itself with that executable. Everything below describes what a caller sees and what each step depends on. A separate worker keeps the listing current.

## Invocation

```text
bnx [OPTIONS] NAME[@VERSION] [ARGS...]
bnx [OPTIONS] --package PACKAGE[@VERSION] EXECUTABLE [ARGS...]
bnx --update | --list | --clean [NAME...] | --help | --version
```

The runner reads its own options only before the first positional argument. The first positional argument is always the name of a tool. Every argument after it goes to the tool unchanged, including arguments that look like runner options (`bnx rg -p foo` passes `-p foo` to `rg`). No positional argument is ever reinterpreted as a package or executable choice, and no argument after the name can trigger another lookup or fetch.

| Option | Meaning |
|---|---|
| `-p`, `--package PACKAGE[@VERSION]` | Names the package. The next positional argument is the executable to run from it and is required. |
| `--offline` | Use only the local copy of the listing and executables already in the cache. Same as `BNX_OFFLINE=1`. |
| `--update` | Download the current default listing into the cache and exit. |
| `--source FILE-OR-HTTPS-URL` | Use a custom source instead of the default listing. Same as `BNX_SOURCE`. |
| `--list` | Print the cache contents and exit. |
| `--clean [NAME...]` | Remove cached executables and exit. |
| `-h`, `--help` / `-V`, `--version` | Print help or the runner's version and exit 0. |

`NAME` and `PACKAGE` consist of ASCII letters, digits, `-` and `_`. Package names follow the crates.io convention: two package names are the same package when they're equal after lowercasing and replacing `_` with `-` (their *canonical form*), so `bnx -p uu-grep grep` and `bnx -p UU_Grep grep` both mean `uu_grep`. Executable names match exactly, as a shell would. Messages and `--list` show a package under its crates.io spelling. `@VERSION` is an exact release version such as `16.0.0` (a leading `=` is accepted and ignored). `@latest` and a bare name both mean an unpinned request. Ranges are not accepted. With no arguments at all, the runner prints usage to stderr and exits 64.

The runner's own management commands are options so that a tool named `list` or `clean` stays reachable as `bnx list`.

## The listing

The default listing serves only **prebuilt release archives found through crates.io and hashed by the worker**. crates.io supplies the package name, its versions and the GitHub address of its repository. It holds no hash for a prebuilt archive: its own checksum covers the source `.crate` and plays no part here. The archive's SHA-256 comes from the worker downloading it from that GitHub repository. Every archive in the listing satisfies all of the following:

1. Its package is published on crates.io, and its version is a crates.io release of that package that is not yanked.
2. It is a release asset of the GitHub repository named in that package's crates.io `repository` field.
3. The worker downloaded it, inspected it and recorded the SHA-256 of those bytes, and that hash agrees with every digest published for it.

Nothing else is listed: not releases of projects that are absent from crates.io, not packages from other Cargo registries, and not archives from any other repository, even when they publish a hash. The runner runs an archive from the default listing only if its bytes match the recorded SHA-256. *Accepting a release* gives the worker's full acceptance rules, and *Maintaining the listing* how it follows changes.

### Representation

A listing record describes one package at one release version:

```json
{
  "ripgrep": {
    "version": "16.0.0",
    "targets": {
      "x86_64-unknown-linux-musl": {
        "url": "https://github.com/BurntSushi/ripgrep/releases/download/16.0.0/ripgrep-16.0.0-x86_64-unknown-linux-musl.tar.gz",
        "sha256": "<64 lowercase hex digits>",
        "bins": { "rg": "ripgrep-16.0.0-x86_64-unknown-linux-musl/rg" }
      }
    }
  }
}
```

The key is the package name as published on crates.io. `version` and `targets` describe the newest verified release. Each target is a Rust target triple. `url` is an `https://` release asset ending in `.tar.gz`, `.tgz`, `.tar.xz`, `.tar.zst`, `.tar.bz2` or `.zip`; the runner decompresses each of these itself, without external tools. `sha256` is the digest of that archive and is required: a target without exactly 64 lowercase hex digits there is not listed by the worker and is malformed to the runner, so no archive ever runs without a digest to check it against. `bins` maps each executable name to its member path inside the archive. A record that breaks any of these rules is malformed and treated as an integrity failure, never as a partial match.

Earlier verified releases of a package are kept in its history file, a JSON object mapping each release version to a `targets` object of the same shape:

```json
{ "15.1.0": { "targets": { "x86_64-unknown-linux-musl": { "url": "…", "sha256": "…", "bins": { "rg": "…" } } } },
  "15.0.0": { "yanked": true, "targets": { … } } }
```

A release, once verified, keeps its recorded digest and archive, so a pin to any release the listing has verified can be met, until crates.io withdraws it (see *Maintaining the listing*). A history entry marked `"yanked": true` is kept only so that an unyank restores it without another download; the runner treats it as not listed. The record's newest release is never a yanked one.

### The default listing

The default listing is published in three forms:

- **The listing package**, `listing.json.xz`: every package's newest record in one xz-compressed file, `{"taken": "<RFC 3339 time>", "records": {…}}` (about 1.4 MiB today). It is an asset of the GitHub release tagged `listing` in `JangMan-J/bnx`, at `https://github.com/JangMan-J/bnx/releases/download/listing/listing.json.xz`. Maintenance replaces it once a day; replacing a release asset changes no version and publishes nothing to crates.io. That release is marked as a prerelease so it is never the latest release of the runner, and publishing it changes no version of the runner.
- On the `automation/backfill` branch, read from `https://raw.githubusercontent.com/JangMan-J/bnx/automation/backfill/`, kept current by every maintenance run:
  - `links/XX.json`: the same records split into 256 lookup files. A package's record is placed in the file named by the first byte, as two lowercase hex digits, of the SHA-256 of its exact crates.io name, again in the file of its name's canonical form, and again in the file of every executable name it provides. Looking up `NAME` needs the file for `NAME` and, when it differs, the file for `NAME`'s canonical form. A missing file means no record hashes there;
  - `history/PACKAGE.json`: each package's earlier releases.

### The runner's copy

A runner looks names up in its **local copy** of the listing, without the network. The local copy is whichever is newer, by its `taken` time, of:

- the listing package `bnx --update` last downloaded, kept at `CACHE/.listing/listing.json`;
- the listing package built into the runner itself (see below).

`bnx --update` downloads the listing package (5-second connection timeout, 16 MiB limit), checks that it parses under the record rules, and replaces `CACHE/.listing/listing.json` by writing a temporary file and renaming it. It keeps the response's `ETag` beside it (`listing.json.etag`) and sends it as `If-None-Match` next time; a `304 Not Modified` means the copy is already today's package and is kept. It prints one line to stdout, `listing updated: N packages, taken TIME` or `listing already current: N packages, taken TIME`, and exits 0, or fails with *unavailable* or *integrity failure* and leaves the previous copy in place. It updates only the listing, never the runner.

**First run.** When `CACHE/.listing/listing.json` doesn't exist yet, the first request that needs a lookup (not `--list`, `--clean`, `--help` or `--version`) downloads the listing package exactly as `bnx --update` does, but silently, before resolving. If that download fails, the request continues with the packaged snapshot, and the next request tries again. After a successful first run, only `bnx --update` refreshes the local copy.

Between updates, the runner contacts the listing only on a miss:

- **A name the local copy doesn't know.** If no record matches `NAME` at all, the runner fetches the lookup files for `NAME` (5-second timeout, 2 MiB limit), keeps them at `CACHE/.listing/links/XX.json` with the time they were fetched and their `ETag`, sent as `If-None-Match` when the same file is needed again, and resolves against those records for that name. This keeps a tool published after the local copy was taken reachable without an update. A cached lookup file is used for later misses while it's newer than the local copy; once an update makes the local copy newer, it no longer is.
- **A pinned version the local copy doesn't list.** If matching packages exist but none lists the pinned version as its newest release, the runner reads each such package's history file (cached at `CACHE/.listing/history/PACKAGE.json`, fetched if the cached copy doesn't list the pin), and, if the pin is still missing, the lookup files for `NAME` as above, in case the pin is a release newer than the local copy.

A miss that the network can't answer (offline, unreachable, refused) is decided from what is local. An unpinned request for a name the local copy knows never contacts the listing, so it keeps running the release the local copy names until the next `bnx --update` or a newer runner.

### The packaged snapshot

Every release of the runner is built with the listing package current at that moment and carries it as its packaged snapshot. A runner release happens only for changes to the runner itself; a new listing package never causes one.

### A custom source

`--source` or `BNX_SOURCE` names a single JSON file of records, as a local path or an `https://` URL, in place of the whole default listing. The runner reads it on every request and does not cache it. It applies the same record rules except that archive URLs need not point to GitHub. Trusting a custom source is the caller's decision; its records still need a `sha256` for every target, and the runner still verifies every archive against it.

### Accepting a release

The worker runs in GitHub Actions and publishes to the `automation/backfill` branch. It accepts one release of one package, for each target, only if:

- the version is published and not yanked on crates.io;
- the archive is a release asset of the GitHub repository that this version's crates.io metadata names as its `repository` (compared case-insensitively, ignoring a trailing `.git` or `/`), in the release chosen by *Finding the release*;
- the archive is the one chosen for the target by *Finding the archive*;
- the archive contains at least one executable that this version declares on crates.io, at a safe relative path, carrying the header of the target's platform (ELF, Mach-O or PE);
- every digest published for the archive — GitHub's asset digest and any publisher checksum file (`SHA256SUMS`, `checksums.txt`, `<asset>.sha256` and their common spellings) — equals the SHA-256 of the bytes the worker downloaded.

#### Finding the release

For package `P` at version `V`, the worker looks for a GitHub release with exactly one of these tag names, in this order, and takes the first that exists: `P-vV`, `P-V`, `P/vV`, `P/V`, `vV`, `V`. `P` is the package's crates.io spelling. A package-specific tag comes first, so in a repository tagged `foo-v1.2.0` and `foo-server-v1.2.0` each package finds its own release; a workspace that publishes one release for all its packages is found through `v1.2.0`. Draft and prerelease releases don't count. No other tag is considered.

#### Finding the archive

If the release has a `dist-manifest.json` asset (written by the dist release tool) with an entry for `P` at `V`, the worker uses the archives that manifest assigns to each target triple and nothing else from that release.

Otherwise an asset is a candidate for target `T` only if its whole file name is one of these, where `N` is `P` or one of the executables `V` declares, and `EXT` is `.tar.gz`, `.tgz`, `.tar.xz`, `.tar.zst`, `.tar.bz2` or `.zip`:

```text
N-T-vV.EXT   N-T-V.EXT   N-V-T.EXT   N-vV-T.EXT
N_T_vV.EXT   N_T_V.EXT   N_V_T.EXT   N_vV_T.EXT
N-T.EXT      N_T.EXT
```

These are cargo-binstall's default asset names. An asset whose name adds anything else, such as `conduit-x86_64-unknown-linux-gnu-standard.tar.gz`, is never a candidate. When several candidates remain for one target, the worker takes the first by: `N` equal to `P` before `N` equal to an executable name, then the order of the names above, then the order of `EXT` above. It doesn't compare candidates in any other way.

#### Executables inside an archive

A member counts as a declared executable when its file name is that executable's name, or that name followed by `-<target>` or `-<version>-<target>`, with `.exe` on Windows. The target's `bins` lists exactly the declared executables found, so different targets of one release can list different executables. The worker matches names and file headers only. It doesn't judge what an executable is for, and it never runs or vets the programs.

The recorded `sha256` is the digest of the bytes the worker downloaded and inspected, whether or not the publisher published one. A published digest that disagrees rejects that archive. A release with no accepted target isn't listed.

An accepted release newer than the record's becomes its `version` and `targets`, and the release it replaces moves into the package's history file. An accepted earlier release goes into the history file. Rejecting a release leaves the listing unchanged.

### Maintaining the listing

One maintenance job keeps the listing in step with crates.io and GitHub. It runs every 15 minutes.

**Feed.** crates.io publishes its index as a git repository, `https://github.com/rust-lang/crates.io-index`, with one file per crate listing its versions and their `yanked` state. crates.io collapses that repository's history into a single commit about once a week and keeps the old history as `snapshot-YYYY-MM-DD` branches of `https://github.com/rust-lang/crates.io-index-archive`. Each run compares the index as it was at the last commit the job handled with the current `master`, file by file rather than commit by commit, so the comparison holds across a collapse. It records the commit it compared against only after it has published the results. If that earlier commit is no longer available from either repository, the run skips to the current commit and leaves the gap to the daily check below.

**Events.** For each crate the feed names:

- **New version.** A non-yanked stable version the listing doesn't hold yet, newer than its newest listed release (or any such version, for a crate the listing doesn't hold): the job reads that version's `bin_names` and `repository` from the crates.io API. If it declares executables and names a GitHub repository, the job tries to accept it.
- **Yank or unyank** of a listed release: a newly yanked release is marked `"yanked": true` in history; if it was the newest, the newest non-yanked listed release becomes the record's `version` and `targets`, and if none remains the record is removed. An unyanked release loses the mark and becomes the newest again if it is the highest listed version.
- **Version deleted** (crates.io can remove a single version): that release is removed from the record or history, as for a yank, but kept no longer.
- **Crate deleted.** The package's record, its history file and its entries in every shard are removed. If the name is later created again, it belongs to a new crate: nothing from the earlier one carries over. A listed release missing from the crate's current index file means the crate was deleted, even if the name exists again.

The repository a release comes from is the one named in that version's own crates.io metadata. A later change of `repository`, or of the crate's owners, affects only versions published after it.

**Releases that arrive late.** Binaries often reach GitHub after the version reaches crates.io. A version whose release or archives aren't there yet is tried again 1 hour, 6 hours, 24 hours and 72 hours after the version was published, then left to the weekly sweep.

**Daily check against crates.io.** Once a day the job reads the crates.io database dump (`https://static.crates.io/db-dump.tar.gz`, refreshed every 24 hours) and compares every listed release with it: whether the version still exists, whether it is yanked, and which repository it names. Any difference is handled as the matching event above. This catches whatever the feed missed: skipped runs, a lost position in the index, or the git index ceasing to exist.

**Sweeps.** Once a day the job reads, in batched GraphQL queries, the GitHub release assets of every listed archive and compares each asset's size, digest and upload time with what it recorded. A changed asset is downloaded and verified again: if its bytes still match the recorded SHA-256 nothing changes; otherwise that target is removed from the release and the conflict is reported. A deleted asset removes that target. A release left with no targets is treated like a yanked one. Once a week the job tries every non-yanked crates.io version that declares executables, names a GitHub repository and isn't yet decided, which catches releases that arrived after the last retry.

**Limits.** Requests to the crates.io API follow its crawler policy: at most one per second, with a `User-Agent` that names the project. Archives and checksum files come as release downloads and tags over git, which don't count against the GitHub API; asset digests and the daily sweep use batched GraphQL queries.

**Timing.** A new version, yank or deletion reaches the published listing within about 15 minutes of reaching the crates.io index, within the retry schedule when binaries arrive late, and within about a day of reaching the database dump if the feed missed it. It reaches a runner once it is in a listing package the user downloads with `bnx --update` (or a runner built after that package); a name the runner's copy doesn't know is fetched on first use. A runner that already cached a withdrawn release can still run it from its cache, as with any cached release.

### Filling in earlier releases

A backfill is a manual job, run by hand once when the listing starts keeping history (and again only to correct a faulty run), to add earlier releases of packages already listed. It is not part of maintenance. After that, history grows on its own: each newest release that's replaced moves into history. For each listed package it lists the repository's tags with `git ls-remote --tags`, keeps the stable, non-yanked crates.io versions that declare executables, and finds each version's tag by the order in *Finding the release*. It derives archive and checksum-file names from the newest release's by substituting the version, and checks each derived archive name against *Finding the archive*; a release with a `dist-manifest.json` is read through its manifest instead. A version with none of the listed tags is skipped. A derived file that returns 404 means that release didn't ship it. Tags, archives and checksum files come over git and release downloads, which don't count against the GitHub API. GitHub's asset digests are read in batched GraphQL queries, many releases per query. Each archive that exists is downloaded, hashed and inspected under the same rules as above, and an accepted release is added to the package's history file. It runs as 16 parallel downloads, can resume where it stopped, and skips releases already recorded.

## Resolving a name

Resolution uses only the listing, or the cache when the listing is unavailable, and finishes before anything is downloaded. It produces the set of **matches**: pairs of a package and one of its executables, restricted to packages whose record has an archive for the host platform.

For `bnx NAME`:

1. If a listed package's name has the same canonical form as `NAME`: add `(NAME, NAME)` if it provides an executable named `NAME`; otherwise add its single executable; otherwise add every executable it provides.
2. Add `(P, NAME)` for every other listed package `P` that provides an executable named `NAME`.

For `bnx --package P EXECUTABLE`, the only candidate is the listed package whose name has `P`'s canonical form, with the executable named exactly `EXECUTABLE`; it must exist.

A pinned request keeps only packages that list the pinned version, as their newest release or as a history entry not marked yanked, plus any cached copy of exactly that version (see *The cache*). A match then uses that release's archive. Resolution still starts from the lookup shard, so `bnx rg@15.1.0` finds `ripgrep` there and then reads `ripgrep`'s history.

Then:

- **One match**: a clean resolution. Run it.
- **More than one match**: a collision. If standard input and standard error are both terminals, the runner lists the matches on stderr in package-then-executable order:

  ```text
  :: 2 matches for grep:
     1) fastgrep 0.1.10 → grep   (bnx -p fastgrep grep)
     2) uu_grep 0.2.0 → grep     (bnx -p uu_grep grep)
  Enter a number (default=1):
  ```

  Enter chooses 1. Any other entry outside the range asks again. End of input cancels. The choice is not remembered. Without both terminals, the runner prints the same list without the prompt, never reads standard input, and exits with *choice required*.
- **No match**: the runner explains the miss (see *Failures*).

Only releases with an archive for the host platform take part, so a package listed only for Windows neither collides with nor stands in for a Linux provider.

The host platform is tried in this order: on Linux with glibc, `ARCH-unknown-linux-gnu` then `ARCH-unknown-linux-musl`; on Linux with musl, only `ARCH-unknown-linux-musl`; on macOS, `ARCH-apple-darwin`; on Windows, `ARCH-pc-windows-msvc`. `ARCH` is the host CPU (`x86_64`, `aarch64`). The runner detects musl by running `ldd --version`, since its own build may differ from the host's libc.

An unpinned request uses the version the listing holds. The runner never asks crates.io for a newer version.

## Fetching and verifying

The cache lives in `BNX_CACHE_DIR` if set, otherwise in the platform cache directory: `$XDG_CACHE_HOME/bnx` (default `~/.cache/bnx`) on Linux and macOS, `%LOCALAPPDATA%\bnx` on Windows. A cache entry is `CACHE/PACKAGE/VERSION/TARGET/` containing `bin/EXECUTABLE[.exe]` for every executable in the record, `archive.sha256` and `used-at`.

An entry is valid for a record when every listed executable is a regular file in `bin/` and `archive.sha256` equals the record's digest. A valid entry runs without network access.

To fetch, the runner:

1. Takes an exclusive file lock at `CACHE/.locks/PACKAGE-VERSION-TARGET.lock`. A second runner fetching the same entry waits, then finds the entry valid and runs it.
2. Downloads the archive (120-second timeout, 256 MiB limit) and computes its SHA-256. A mismatch stops the request with *integrity failure*; nothing is extracted.
3. Extracts only the member paths named in `bins`, rejecting absolute paths, `..` components, links and missing members, into a staging directory `CACHE/PACKAGE/VERSION/.staging-PID`. Each executable gets mode `0755` on Unix.
4. Writes `archive.sha256` into the staging directory, then renames the staging directory to `TARGET`. The rename is the moment an entry becomes valid. An interruption before it leaves only a staging directory, which `--clean` removes and later fetches ignore.

All of this is silent. Nothing is written to stdout or stderr on success, cold or warm.

## Running

On Unix the runner replaces its own process with the executable using `execve`, passing `argv[0]` as the executable name (as a shell does for a program found on `PATH`), the remaining arguments unchanged, the same environment and the same working directory. The program inherits the runner's process ID, standard streams, signals and terminal, so its exit status, including death by a signal, is what the caller observes.

On Windows, where a process cannot replace itself, the runner starts the executable with inherited standard handles, ignores Ctrl-C and Ctrl-Break itself so they reach the program, waits, and exits with the program's exit code.

The runner touches `used-at` in the entry before running it.

## Offline

Every network request the runner makes (shards, history files, archives and the crates.io API) goes through the proxy named by `HTTPS_PROXY` or `HTTP_PROXY` (either case) when one is set, except for hosts listed in `NO_PROXY`, as `curl`, `git` and `cargo` do.

`--offline` or `BNX_OFFLINE=1` forbids all network access. A failed network request has the same effect for the rest of that request, without an error unless the request cannot be completed.

Offline, resolution uses the local copy and any cached lookup and history files. If a name or pin isn't found there, the runner resolves against the cache itself: every cached entry whose package has `NAME`'s canonical form or which provides an executable named exactly `NAME` is a candidate, taking the highest cached version of each package for an unpinned request. The collision rules are unchanged. A match found this way runs from its cached entry. A match whose entry is not cached fails with *unavailable*.

## Failures

Before running a program, the runner speaks only to fail or to ask for a choice. It writes one line `bnx: KIND: DETAIL` to stderr, sometimes followed by indented lines, and exits with the kind's code. Once the program runs, every exit code belongs to the program.

| Kind | Code | When |
|---|---|---|
| `usage` | 64 | Malformed options, name or version. |
| `integrity failure` | 65 | An archive's digest doesn't match, a listed member is missing or unsafe, or a record is malformed. |
| `not found` | 66 | No listed package or executable matches, and no package of that name exists on crates.io. |
| `no prebuilt executable` | 67 | A package of that name exists but nothing runnable is listed for this platform. |
| `version unavailable` | 68 | The pinned version isn't among the listed releases and isn't cached. |
| `choice required` | 69 | A collision without a terminal, or a cancelled choice. |
| `unavailable` | 74 | The listing or an archive could not be reached and nothing suitable is cached. |
| `internal` | 70 | The cache could not be read or written. |

On a miss, the runner asks the crates.io API (`https://crates.io/api/v1/crates/NAME`, 5-second timeout) to tell the reasons apart, and words the detail accordingly:

- no such package: `bnx: not found: nothing named rg2 in the listing or on crates.io`;
- the default release has a library but no executables: `bnx: no prebuilt executable: serde is a library, not a command`;
- the package declares executables but none is listed: `bnx: no prebuilt executable: zellij ships no verified prebuilt executable`;
- the package is listed only for other platforms: `bnx: no prebuilt executable: uu_grep has no build for x86_64-unknown-linux-gnu (available: x86_64-pc-windows-msvc)`.

If crates.io can't be reached, or the runner is offline, the detail says only that nothing is listed under that name, and the kind is `not found`. A pinned miss names the newest listed release: `bnx: version unavailable: ripgrep 0.0.9 isn't listed (newest listed: 16.0.0)`. A pin to a release marked yanked says so: `bnx: version unavailable: ripgrep 15.0.0 was yanked on crates.io (newest listed: 16.0.0)`.

No failure falls back to a different package, an unverified download or a source build.

## The cache

`bnx --list` prints one line per valid entry to stdout: `PACKAGE VERSION TARGET EXECUTABLES LAST-USED PATH`, with executables comma-separated and the last use as an ISO 8601 date. The path is where the executable lives, for anyone who wants to copy a tool elsewhere.

`bnx --clean` removes everything in the cache directory: entries, staging directories, the downloaded listing, cached lookup and history files, and anything else found there. `bnx --clean NAME...` removes every entry whose package has `NAME`'s canonical form or which provides an executable named exactly `NAME`. An entry locked by a running fetch is skipped and reported. Running a tool never modifies `PATH`, the current project, lockfiles or anything outside the cache directory.
