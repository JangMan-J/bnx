mod accept;
mod backfill;
mod cratesio;
mod digests;
mod dump;
mod feed;
mod github;
mod http;
mod journal;
mod maintain;
#[cfg(test)]
mod maintenance_tests;
mod publish;
mod retry;
mod store;
mod sweep;

use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use std::{collections::BTreeSet, env, ffi::OsString, path::PathBuf};
use store::Store;

const HELP: &str = "usage: bnx-worker import --data DIR [--push]\n       bnx-worker package --data DIR [--output FILE]\n       bnx-worker maintain --data DIR --index DIR [--push]\n       bnx-worker reconcile|sweep-weekly --data DIR [--dump FILE] [--push]\n       bnx-worker sweep-assets --data DIR [--push]\n       bnx-worker backfill --data DIR --dump FILE --results FILE [--package NAME ...] [--per-package N]\n       bnx-worker backfill --merge --data DIR --results FILE --index DIR [--push]";

fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args.next().unwrap_or_else(|| OsString::from("--help"));
    let command = command.to_str().context("invalid command")?;
    if ["--help", "-h"].contains(&command) {
        println!("{HELP}");
        return Ok(());
    }
    let mut data = None;
    let mut output = None;
    let mut index = None;
    let mut dump = None;
    let mut results = None;
    let mut only = BTreeSet::new();
    let mut per_package = None;
    let mut merge = false;
    let mut push = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--data") => {
                data = Some(PathBuf::from(
                    args.next().context("--data needs a directory")?,
                ))
            }
            Some("--output") => {
                output = Some(PathBuf::from(args.next().context("--output needs a path")?))
            }
            Some("--index") => {
                index = Some(PathBuf::from(
                    args.next().context("--index needs a directory")?,
                ))
            }
            Some("--dump") => {
                dump = Some(PathBuf::from(args.next().context("--dump needs a path")?))
            }
            Some("--results") => {
                results = Some(PathBuf::from(
                    args.next().context("--results needs a path")?,
                ))
            }
            Some("--package") => {
                let name = args
                    .next()
                    .context("--package needs a crates.io name")?
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("invalid package name"))?;
                ensure!(
                    bnx::listing::valid_name(&name),
                    "invalid package name: {name}"
                );
                only.insert(name);
            }
            Some("--per-package") => {
                let value = args.next().context("--per-package needs a count")?;
                let count = value.to_str().context("invalid count")?.parse::<usize>()?;
                ensure!(count > 0, "--per-package needs a positive count");
                per_package = Some(count);
            }
            Some("--merge") => merge = true,
            Some("--push") => push = true,
            _ => bail!("unknown option {arg:?}\n{HELP}"),
        }
    }
    let data = data.context("--data is required")?;
    if push {
        ensure!(
            command != "package",
            "package does not change the data branch"
        );
        if command == "backfill" {
            ensure!(merge, "backfill publishes only with --merge");
            publish::refresh(&data)?;
        } else {
            publish::ready(&data)?;
        }
    }
    let mut store = Store::open(data)?;
    match command {
        "import" => {
            let marker = store.data.join("state/import.json");
            if marker.try_exists()? {
                println!("legacy import already completed");
            } else {
                let n = store.import(&store.data.join("progress.json"))?;
                store.flush()?;
                store::save(&marker, &n)?;
                println!("imported {n} legacy records");
            }
        }
        "maintain" => {
            let index = index.context("maintain requires --index")?;
            let http = http::Http::new();
            let github = github::Client::from_env(http.clone())?;
            let mut registry =
                cratesio::Client::new(http, "https://crates.io/api/v1/crates".into());
            return maintain::run(&mut store, &index, &github, &mut registry, push);
        }
        "reconcile" => {
            return sweep::reconcile(&mut store, &http::Http::new(), dump.as_deref(), push);
        }
        "sweep-weekly" => {
            let http = http::Http::new();
            let github = github::Client::from_env(http.clone())?;
            return sweep::weekly(&mut store, &http, &github, dump.as_deref(), push);
        }
        "sweep-assets" => {
            let github = github::Client::from_env(http::Http::new())?;
            return sweep::assets(&mut store, &github, push);
        }
        "backfill" => {
            let results = results.context("backfill requires --results")?;
            if merge {
                ensure!(
                    only.is_empty() && per_package.is_none(),
                    "scope applies to collection, not --merge"
                );
                let index = index.context("backfill --merge requires --index")?;
                let count = backfill::merge(&mut store, &results, &index, push)?;
                println!("merged {count} verified earlier releases");
            } else {
                let dump = dump.context("backfill requires a fixed --dump file for resume")?;
                let http = http::Http::new();
                let github = github::Client::from_env(http.clone())?;
                return backfill::run(
                    &store,
                    &http,
                    github,
                    Some(&dump),
                    &results,
                    &only,
                    per_package,
                );
            }
        }
        "package" => {
            let output = output.unwrap_or_else(|| PathBuf::from("listing.json.xz"));
            let n = store.snapshot(Timestamp::now(), &output)?;
            println!("wrote {n} packages to {}", output.display());
        }
        _ => bail!("unknown command {command:?}\n{HELP}"),
    }
    if push {
        publish::commit(&store.data, command)?;
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("bnx-worker: {error:#}");
        std::process::exit(1);
    }
}
