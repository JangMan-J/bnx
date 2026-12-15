# Glossary

**Listing** — The maintained catalog of verified prebuilt releases used by default. Distinct from crates.io as a whole, which also holds library-only packages, source-only releases and releases whose binaries have not been verified.

**Custom source** — A listing supplied explicitly by the caller in place of the default maintained listing.

**Package name** — The name under which a package is published on crates.io. Spellings crates.io treats as one name (differing only in case, or in `-` versus `_`) name the same package. A package may provide one executable with a different name, several executables, or none at all.

**Executable name** — The command name a caller invokes as if the program were already installed. Matched exactly, as a shell would.

**Release** — One crates.io version of a listed package, together with the verified archive for each target triple it ships. A listed package has one newest release and may have earlier ones in its history.

**Target triple** — The Rust name of a platform, such as `x86_64-unknown-linux-musl`. An archive is built for one target triple.

**Provider** — A listed package that ships a prebuilt executable matching a requested executable name.

**Match** — One package-and-executable pair that a requested name could mean, among releases with an archive for the caller's platform. `bnx grep` has two matches when both `fastgrep` and `uu_grep` ship `grep` for that platform.

**Collision** — A request with more than one match: several providers of the same executable name, a package name that also names another package's executable, or a package offering several executables with no single match.

**Clean resolution** — A request with exactly one match.

**Pinned request** — An invocation that names one specific release version.

**Unpinned request** — An invocation that names a tool without a version; it means the newest release in the listing.

**Yanked** — Withdrawn by its publisher on crates.io. A yanked release is no longer offered from the listing, though a copy already in a caller's cache still runs.

**File integrity** — Confirmation that a fetched archive is complete and matches the SHA-256 recorded for it in the listing before anything from it runs.

**Runtime trust** — The caller's judgment about what an invoked program is allowed to do with files, credentials or the network once it starts running.

**Trying** — Running a tool on demand from an isolated, disposable cache without altering the system path, the current project or shared dependencies.

**Keeping** — Installing or storing a tool for long-term ownership across system rebuilds, outside the runner's cache.
