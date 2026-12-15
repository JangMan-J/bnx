//! Historical work is local until one merge against the current data and registry tips.
use crate::{
    accept::{self, Candidate},
    dump, feed,
    github::{self, Client, Repo},
    http::Http,
    journal::{Journal, Key, Plan, Verified},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use bnx::listing::{self, Record};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
};

const PARALLEL: usize = 16;
const METADATA_BATCH: usize = 40;

#[derive(Serialize)]
struct Job {
    candidate: Candidate,
    crate_id: u64,
    former_newest: Version,
    derived: BTreeMap<String, String>,
}

impl Job {
    fn key(&self) -> Key {
        (self.candidate.name.clone(), self.candidate.version.clone())
    }
}

pub fn run(
    store: &Store,
    http: &Http,
    mut github: Client,
    dump_path: Option<&Path>,
    results_path: &Path,
    only: &BTreeSet<String>,
    per_package: Option<usize>,
) -> Result<()> {
    ensure!(
        !store.packages.is_empty(),
        "import the listing before backfill"
    );
    github.preserve_quota(100);
    let dump = dump::load(
        http,
        dump_path,
        |p| store.packages.contains_key(p) && (only.is_empty() || only.contains(p)),
        false,
    )?;
    let mut jobs = Vec::new();
    let mut missing_checksum = 0;
    for (name, versions) in dump.versions {
        let package = &store.packages[&name];
        let crate_id = dump.ids[&name];
        if package.crate_id.is_some_and(|old| old != crate_id) {
            continue;
        }
        let Some((newest, record)) = package.newest() else {
            continue;
        };
        let candidates = versions
            .into_iter()
            .rev()
            .filter(|(v, c)| v < newest && !package.releases.contains_key(v) && c.repo().is_some());
        let mut count = 0;
        for (version, candidate) in candidates {
            if candidate.registry_checksum.is_none() {
                missing_checksum += 1;
                continue;
            }
            if per_package.is_some_and(|limit| count >= limit) {
                break;
            }
            let derived = record
                .release
                .targets
                .iter()
                .filter_map(|(triple, archive)| {
                    let asset = github::asset_name(&archive.url)?;
                    Some((
                        triple.clone(),
                        asset.replace(&newest.to_string(), &version.to_string()),
                    ))
                })
                .collect();
            jobs.push(Job {
                candidate,
                derived,
                crate_id,
                former_newest: newest.clone(),
            });
            count += 1;
        }
    }
    if missing_checksum > 0 {
        eprintln!(
            "skipping {missing_checksum} registry versions missing their crate checksum in the dump"
        );
    }
    ensure!(!jobs.is_empty(), "no earlier versions in this census");
    let fingerprint = listing::sha256(&serde_json::to_vec(&(dump.at, &jobs))?);
    let mut journal = Journal::open(
        results_path,
        Some(Plan {
            digest: fingerprint,
            total: jobs.len(),
            scoped: !only.is_empty() || per_package.is_some(),
        }),
    )?;
    eprintln!(
        "backfill: {} of {} releases checked at {}",
        journal.results.len(),
        jobs.len(),
        results_path.display()
    );
    if journal.complete {
        return Ok(());
    }
    jobs.retain(|j| !journal.results.contains_key(&j.key()));
    let repos: Vec<_> = jobs
        .iter()
        .filter_map(|j| j.candidate.repo())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut tags = BTreeMap::new();
    parallel(
        repos,
        |repo| {
            let result = remote_tags(&repo);
            (repo, result)
        },
        |(repo, result)| {
            match result {
                Ok(found) => {
                    tags.insert(repo, found);
                }
                Err(e) => eprintln!("backfill: {repo}: {e:#}"),
            }
            Ok(())
        },
    )?;
    let mut lookups = Vec::new();
    let mut failed = 0;
    for job in jobs {
        let repo = job
            .candidate
            .repo()
            .expect("census already checked repository");
        let Some(found) = tags.get(&repo) else {
            failed += 1;
            continue;
        };
        if let Some(tag) = job.candidate.tags().into_iter().find(|t| found.contains(t)) {
            lookups.push((repo, tag, job));
        } else {
            journal.record(job.key(), None)?;
        }
    }
    eprintln!(
        "backfill: {} tagged candidates remain ({} already checked)",
        lookups.len(),
        journal.results.len()
    );
    for batch in lookups.chunks(METADATA_BATCH) {
        let request: Vec<_> = batch
            .iter()
            .map(|(repo, tag, _)| (repo, tag.as_str()))
            .collect();
        let assets = github.tagged_assets(&request)?;
        let work: Vec<_> = batch.iter().zip(assets).collect();
        parallel(
            work,
            |((repo, _, job), assets)| {
                let result = (|| -> Result<Option<Box<Verified>>> {
                    let Some(assets) = assets else {
                        return Ok(None);
                    };
                    let decision = accept::inspect(
                        &github,
                        &job.candidate,
                        repo,
                        &assets,
                        Some(&job.derived),
                    )?;
                    Ok(decision.map(|decision| {
                        Box::new(Verified {
                            decision,
                            crate_id: job.crate_id,
                            former_newest: job.former_newest.clone(),
                            registry_checksum: job.candidate.registry_checksum.clone().unwrap(),
                        })
                    }))
                })();
                (job.key(), result)
            },
            |(key, result)| {
                match result {
                    Ok(verified) => journal.record(key, verified)?,
                    Err(e) => {
                        eprintln!("backfill: {} {}: {e:#}", key.0, key.1);
                        failed += 1;
                    }
                }
                Ok(())
            },
        )?;
        eprintln!(
            "backfill: {}/{} releases checked ({failed} retryable failures)",
            journal.results.len(),
            journal.plan.total
        );
    }
    ensure!(
        failed == 0,
        "backfill has {failed} retryable failures; rerun against the same journal"
    );
    journal.finish()?;
    println!(
        "backfill complete: {} releases checked, {} accepted",
        journal.results.len(),
        journal.results.values().filter(|r| r.is_some()).count()
    );
    Ok(())
}

/// Bounded parallel work, with one journal writer consuming per-release results as they arrive.
fn parallel<T: Send, R: Send>(
    jobs: Vec<T>,
    process: impl Fn(T) -> R + Sync,
    mut consume: impl FnMut(R) -> Result<()>,
) -> Result<()> {
    let n = jobs.len().min(PARALLEL);
    let iter = Mutex::new(jobs.into_iter());
    thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(n);
        for _ in 0..n {
            let sender = tx.clone();
            let (iter, process) = (&iter, &process);
            scope.spawn(move || {
                loop {
                    let job = iter.lock().unwrap().next();
                    let Some(job) = job else {
                        break;
                    };
                    if sender.send(process(job)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for result in rx {
            consume(result)?;
        }
        Ok(())
    })
}

fn remote_tags(repo: &Repo) -> Result<BTreeSet<String>> {
    let out = Command::new("git")
        .args([
            "-c",
            "http.lowSpeedLimit=1024",
            "-c",
            "http.lowSpeedTime=30",
            "ls-remote",
            "--tags",
            "--refs",
            &format!("https://github.com/{repo}.git"),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("reading Git tags")?;
    let err = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() && err.contains("Repository not found") {
        return Ok(BTreeSet::new());
    }
    ensure!(out.status.success(), "git ls-remote: {}", err.trim());
    Ok(String::from_utf8(out.stdout)?
        .lines()
        .filter_map(|line| line.split_once("\trefs/tags/").map(|(_, t)| t.to_owned()))
        .collect())
}

#[derive(Deserialize)]
struct RegistryVersion {
    #[serde(rename = "vers")]
    version: Version,
    #[serde(rename = "cksum")]
    checksum: String,
    yanked: bool,
}

fn registry_versions(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    tip: &str,
    name: &str,
) -> Result<BTreeMap<Version, RegistryVersion>> {
    ensure!(listing::valid_name(name), "invalid crate name in journal");
    let name = name.to_ascii_lowercase();
    let prefix = match name.len() {
        1 => "1".into(),
        2 => "2".into(),
        3 => format!("3/{}", &name[..1]),
        _ => format!("{}/{}", &name[..2], &name[2..4]),
    };
    writeln!(stdin, "{tip}:{prefix}/{name}")?;
    stdin.flush()?;
    let mut header = String::new();
    ensure!(
        stdout.read_line(&mut header)? > 0,
        "index cat-file exited early"
    );
    if header.ends_with(" missing\n") {
        return Ok(BTreeMap::new());
    }
    let mut fields = header.split_whitespace();
    ensure!(
        fields.next().is_some() && fields.next() == Some("blob"),
        "index is not a crate file: {header}"
    );
    let size: u64 = fields.next().context("index blob without size")?.parse()?;
    ensure!(size <= 64 << 20, "crate index file exceeds 64 MiB: {name}");
    let mut versions = BTreeMap::new();
    for line in stdout.take(size).lines() {
        let row: RegistryVersion = serde_json::from_slice(line?.as_bytes())?;
        versions.insert(row.version.clone(), row);
    }
    let mut newline = [0];
    stdout.read_exact(&mut newline)?;
    ensure!(newline == *b"\n", "incomplete crate index file: {name}");
    Ok(versions)
}

pub fn merge(store: &mut Store, results: &Path, index: &Path, push: bool) -> Result<usize> {
    let journal = Journal::open(results, None)?;
    ensure!(journal.complete, "cannot merge an incomplete backfill");
    ensure!(
        !push || !journal.plan.scoped,
        "scoped test results cannot be pushed"
    );
    let tip = feed::checkout(index)?;
    let mut git = Command::new("git")
        .current_dir(index)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = git.stdin.take().unwrap();
    let mut output = BufReader::new(git.stdout.take().unwrap());
    let mut count = 0;
    let mut cached = None;
    for (key, result) in journal.results {
        let Some(result) = result else {
            continue;
        };
        if !store.packages.contains_key(&key.0) {
            continue;
        }
        if cached.as_ref().is_none_or(|(name, _)| name != &key.0) {
            cached = Some((
                key.0.clone(),
                registry_versions(&mut input, &mut output, &tip, &key.0)?,
            ));
        }
        let registry = &cached.as_ref().unwrap().1;
        count += usize::from(add(store, key, *result, registry)?);
    }
    drop(input);
    ensure!(git.wait()?.success(), "crates.io index read failed");
    store.flush()?;
    Ok(count)
}

fn add(
    store: &mut Store,
    (name, version): Key,
    result: Verified,
    registry: &BTreeMap<Version, RegistryVersion>,
) -> Result<bool> {
    let Some(pkg) = store.packages.get(&name) else {
        return Ok(false);
    };
    if pkg.crate_id.is_some_and(|id| id != result.crate_id)
        || pkg.crate_id.is_none() && !pkg.releases.contains_key(&result.former_newest)
        || pkg.releases.contains_key(&version)
    {
        return Ok(false);
    }
    let Some(release) = registry.get(&version) else {
        return Ok(false);
    };
    if release.yanked || release.checksum != result.registry_checksum {
        return Ok(false);
    }
    let record = Record {
        version: version.clone(),
        targets: result.decision.release.targets.clone(),
    };
    listing::validate(&BTreeMap::from([(name.clone(), record)]), false)
        .map_err(anyhow::Error::msg)?;
    let pkg = store.package(&name);
    pkg.crate_id.get_or_insert(result.crate_id);
    pkg.releases.insert(version, result.decision);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_decision_and_registry_generation_win_over_backfill() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut store = Store::open(temp.path().into())?;
        let old = Version::new(1, 0, 0);
        let current = Version::new(2, 0, 0);
        let key = ("tool".into(), old.clone());
        let slot = |id| Verified {
            crate_id: id,
            former_newest: current.clone(),
            registry_checksum: "upstream".into(),
            decision: crate::store::decision(
                "me/tool".into(),
                BTreeMap::from([(
                    "x86_64-unknown-linux-gnu".into(),
                    listing::Target {
                        url: "https://github.com/me/tool/releases/download/v1.0.0/tool.zip".into(),
                        sha256: "a".repeat(64),
                        bins: BTreeMap::from([("tool".into(), "tool".into())]),
                    },
                )]),
            ),
        };
        let declared = BTreeMap::from([(
            old.clone(),
            RegistryVersion {
                version: old.clone(),
                checksum: "upstream".into(),
                yanked: false,
            },
        )]);
        let pkg = store.package("tool");
        pkg.crate_id = Some(13);
        let mut maintained = slot(13).decision;
        maintained.release.targets.clear();
        maintained.release.yanked = true;
        pkg.releases.insert(old.clone(), maintained);
        assert!(!add(&mut store, key.clone(), slot(13), &declared)?);
        assert!(store.packages["tool"].releases[&old].release.yanked);
        assert!(
            store.packages["tool"].releases[&old]
                .release
                .targets
                .is_empty()
        );
        store.remove("tool");
        assert!(!add(&mut store, key.clone(), slot(13), &declared)?);
        store.package("tool").crate_id = Some(14);
        assert!(!add(&mut store, key.clone(), slot(13), &declared)?);
        store.package("tool").crate_id = Some(13);
        assert!(!add(&mut store, key.clone(), slot(13), &BTreeMap::new())?);
        assert!(add(&mut store, key, slot(13), &declared)?);
        assert_eq!(
            store.packages["tool"].releases[&old].release.targets.len(),
            1
        );
        Ok(())
    }
}
