# Glossary

**Listing** — The maintained catalog of verified prebuilt releases used by default. Distinct from the public Rust package registry as a whole, which also contains library-only packages, source-only releases, and releases whose binaries have not been verified.

**Custom source** — A listing supplied explicitly by the caller in place of the default maintained listing.

**Package name** — The name under which a Rust package is published in the registry. A single package may provide one executable with a different name, several executables, or no executables at all.

**Executable name** — The command name a caller invokes as if the program were already installed.

**Provider** — A listed package that ships a prebuilt executable matching a requested executable name.

**Collision** — A lookup where a requested name matches more than one listed target — whether several providers offer the same executable name, the name matches both a listed package and an executable from another package, or a named package offers several executables with no single match.

**Clean resolution** — A lookup that identifies a single verified executable unambiguously for the host platform, without a collision or missing release.

**Pinned request** — An invocation that names one specific release version.

**Unpinned request** — An invocation that names a tool without specifying a release version.

**File integrity** — Confirmation that a fetched artifact is complete and matches the verified digest recorded for that release before execution begins.

**Runtime trust** — The caller's judgment about what an invoked program is allowed to do with files, credentials, or the network once it starts running.

**Trying** — Running a tool on demand from an isolated, disposable cache without altering the system path, the current project, or shared dependencies.

**Keeping** — Installing or storing a tool for long-term ownership across system rebuilds, outside the runner's cache.
