mod accept;
mod cratesio;
mod digests;
mod dump;
mod feed;
mod github;
mod http;
mod maintain;
mod publish;
mod retry;
mod store;
mod sweep;

use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use std::{env, ffi::OsString, path::PathBuf};
use store::Store;

const HELP: &str = "usage: bnx-worker import --data DIR [--push]\n       bnx-worker package --data DIR [--output FILE]\n       bnx-worker maintain --data DIR --index DIR [--push]\n       bnx-worker reconcile|sweep-weekly --data DIR [--dump FILE] [--push]\n       bnx-worker sweep-assets --data DIR [--push]";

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
        publish::ready(&data)?;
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
