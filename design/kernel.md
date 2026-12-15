# An on-demand runner for published Rust executables

People and AI-enabled tools run published Rust executables on demand — command-line utilities and local agent services — without installing them permanently, setting up a Rust toolchain, or pulling in a tree of dependencies. A person trying a newly built tool from a copy box, or an IDE or agent bringing a local service online, invokes the tool by its executable name or package name and gets the running program directly. Publishers of Rust tools get a predictable way to place a single invocation in front of people who have neither a Rust environment nor any familiarity with Rust package registries.

The runner keeps its role tight. Permanent installation for long-term keeping, compiling from source, executing code against library packages, catering to unpublished repositories, and helping authors build or publish releases all sit outside this product; the surrounding Rust ecosystem handles them.

## Running through the runner matches running the installed executable

When a request reaches a clean resolution, invoking a tool through the runner behaves the same as invoking that executable once installed. Arguments reach the program intact, standard input, output, error streams, and exit status pass through unchanged, and the runner stays silent — including on the first run when the executable is fetched into cache.

That equivalence is what lets a terminal user treat a one-off trial as the real tool and lets automated hosts run local services whose output carries structured protocol traffic. When an IDE or agent introduces a tool on a person's behalf, surfacing that tool to the person belongs to the host environment; the runner keeps its own output clear on clean runs and speaks only when a request fails or requires a choice.

## The right executable runs, and arguments stay arguments

A caller can name either an executable or a package. When a requested name matches a single listed target — whether by executable name or by package name — that executable runs directly rather than falling into an unrelated or library-only package that happens to share the name.

When a collision occurs because the requested name could resolve to more than one listed target — whether several providers offer the same executable name, the name matches both a listed package and an executable from another package, or a named package offers several executables with no single match — the runner refuses to guess and does not silently prefer a matching package name over a competing executable. An interactive caller can choose among the matching targets; a non-interactive caller receives the explicit choices and stops rather than letting piped input or an arbitrary default launch the wrong program.

Parameters meant for the invoked program cannot turn into a different executable fetch or launch. Selecting a specific package and executable stays separate from passing arguments to that executable, so a search term, filename, or subcommand cannot accidentally invoke a sibling binary or trigger another download.

## Integrity comes from a maintained verified listing

By default, the runner executes only prebuilt executables recorded in its maintained listing of verified releases — packages published to the Rust package registry that ship prebuilt executables for the host platform and pass integrity verification. An artifact whose integrity cannot be verified, or that is incomplete due to an interruption or concurrent fetch, is rejected rather than executed.

Because the maintained listing is the default authority, an unpinned request runs whichever verified release the listing currently holds — including an earlier release while a brand-new upstream version has not yet been verified into the listing. Reliability takes precedence over chasing unverified releases. An explicitly pinned version that is absent from the listing fails clearly rather than falling back to unverified downloads, source builds, or a different version.

A caller who intentionally switches to a custom source takes responsibility for trusting that source. Even with the default listing, the runner's promise ends at delivering the right, intact executable cleanly and in order. Once execution hands off to the invoked program, runtime trust in what that program does with files or the network remains the caller's decision.

## Predictable failures stay distinct

When a request cannot be executed, the runner stops without guessing another package or compiling from source, and reports the actual reason: whether the target was not found in the listing, whether the package has no prebuilt executable available for the host platform (including library-only packages), whether a pinned version is unavailable, whether multiple targets collided, or whether integrity verification failed. Clear failure boundaries keep the runner predictable for both people and automated callers.

## Trying a tool leaves no dependency mess and stays reliable offline

Each fetched executable lives on its own in the runner's cache, isolated from the current project, lockfiles, system path, and other fetched tools. Trying competing tools does not drag in shared transitive dependencies, cause version conflicts, or leave unaccounted bloat behind. Callers can inspect what is cached and remove it cleanly to reclaim disk space.

Once a verified executable is cached locally, running it again — including an unpinned request — continues to work when the network or upstream registry is unreachable.
