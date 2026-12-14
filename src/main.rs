//! bnx — npx for crates. Run a crate's binary without installing it globally:
//! prebuilt binaries via cargo-binstall metadata, cached under XDG cache,
//! falling back to `cargo install` when no prebuilt exists.

mod binstall;
mod cache;
mod crates_io;
mod index;
mod install;
mod run;
mod spec;
mod target;

use std::process::ExitCode;

const USER_AGENT: &str = concat!(
    "bnx/",
    env!("CARGO_PKG_VERSION"),
    " (github.com/JangMan-J/bnx)"
);

fn usage() -> ! {
    eprintln!(
        "bnx — npx for crates

usage:
  bnx <name>[@<version>] [args...]          run by crate or executable name
  bnx <crate>[@<version>] <bin> [args...]   choose a provider explicitly
  bnx links <name>[@<version>]              print indexed archive URLs for all targets
  bnx list                                  list cached binaries
  bnx gc [--max-age-days N]                 remove cache entries not used in N days (default 30)
  bnx --version                             print the bnx version
  bnx --help                                this help

examples:
  bnx rg --version                          run rg from the ripgrep crate
  bnx roger-wilco@0.1.7 roger mcp           multi-bin crate: name the bin
  bnx roger-wilco roger mcp                 'roger' matches a bin in metadata, rest are args

env:
  BNX_OFFLINE=1      use cache only, no network
  BNX_NO_BUILD=1     never fall back to cargo install (prebuilt only)
  BNX_INDEX          use a local links.json instead of the online and bundled indexes
  BNX_CACHE_DIR      override the cache directory"
    );
    std::process::exit(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h") => usage(),
        Some("--version" | "-V") => {
            println!("bnx {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("links") => {
            if args.len() != 2 {
                usage();
            }
            return match spec::Spec::parse(&args[1])
                .map_err(anyhow::Error::msg)
                .and_then(|spec| index::links(&spec))
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("bnx: {err:#}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("list") => return cache::list(),
        Some("gc") => {
            let days = parse_gc_days(&args[1..]);
            return cache::gc(days);
        }
        _ => {}
    }

    let spec = match spec::Spec::parse(&args[0]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bnx: {e}");
            return ExitCode::from(2);
        }
    };
    let rest = &args[1..];

    match run::run(&spec, rest) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("bnx: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn parse_gc_days(args: &[String]) -> u64 {
    match args {
        [flag, n] if flag == "--max-age-days" => n.parse().unwrap_or(30),
        _ => 30,
    }
}
