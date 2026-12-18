use crate::{
    accept::{self, ARCHIVE_LIMIT},
    dump::{self, Catalog},
    github::{self, Asset, Client, Repo},
    http::{Http, RateLimited},
    maintain::{self, BATCH, TIME_BUDGET},
    retry::{self, Retry},
    store::{self, Store},
};
use anyhow::{Context, Result};
use jiff::Timestamp;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};

type Key = (String, Version);

#[derive(Default, Deserialize, Serialize)]
struct State {
    reconciled: Option<Timestamp>,
    weekly: Option<Key>,
    weekly_done: Option<Timestamp>,
    assets: Option<Key>,
}

pub fn reconcile(store: &mut Store, http: &Http, dump: Option<&Path>, push: bool) -> Result<()> {
    let state_path = store.data.join("state/sweeps.json");
    let retry_path = store.data.join("state/retry.json");
    let mut state: State = store::optional(&state_path)?;
    let mut retries: Retry = store::optional(&retry_path)?;
    let dump = dump::load(
        http,
        dump,
        |name| store.packages.contains_key(name) || retries.contains_key(name),
        true,
    )?;
    let at = dump.at.context("no dump timestamp")?;
    if state.reconciled.is_some_and(|last| last >= at) {
        return Ok(());
    }
    compare(store, &mut retries, &dump, at);
    state.reconciled = Some(at);
    store::save(&retry_path, &retries)?;
    store::save(&state_path, &state)?;
    maintain::checkpoint(store, "reconcile", push)
}

fn compare(store: &mut Store, retries: &mut Retry, dump: &Catalog, at: Timestamp) {
    let names: Vec<_> = store.packages.keys().cloned().collect();
    for name in names {
        let pkg = &store.packages[&name];
        let id = dump.ids.get(&name).copied();
        // deleted_crates.id identifies a deletion event, not a crate.
        if let (Some(old), Some(current)) = (pkg.crate_id, id)
            && old != current
        {
            store.remove(&name);
            retries.remove(&name);
            continue;
        }
        let recorded: Vec<_> = pkg.releases.keys().cloned().collect();
        let pkg = store.package(&name);
        if id.is_some() {
            pkg.crate_id = id;
        }
        for version in recorded {
            let old = pkg.releases.get_mut(&version).unwrap();
            if old.published.is_some_and(|published| published > at) {
                continue;
            }
            let Some(row) = dump.versions.get(&name).and_then(|v| v.get(&version)) else {
                pkg.releases.remove(&version);
                continue;
            };
            old.published = Some(row.published);
            if Repo::parse(&old.repository) != Repo::parse(&row.repository) {
                eprintln!("{name} {version}: crates.io repository differs from the one verified");
            }
            // Don't undo a more recent feed event with yesterday's dump.
            if old.yank_observed_at.is_none_or(|observed| observed <= at) {
                old.release.yanked = row.yanked;
            }
        }
        if id.is_none() && pkg.releases.is_empty() {
            store.remove(&name);
        }
    }
    let clear: Vec<_> = retries
        .iter()
        .flat_map(|(name, versions)| {
            versions
                .iter()
                .filter(|(v, pending)| {
                    pending.candidate.published <= at
                        && dump
                            .versions
                            .get(name)
                            .and_then(|rows| rows.get(*v))
                            .is_none_or(|row| row.yanked)
                })
                .map(|(v, _)| (name.clone(), v.clone()))
        })
        .collect();
    for (name, version) in clear {
        retry::remove(retries, &name, &version);
    }
}

pub fn weekly(
    store: &mut Store,
    http: &Http,
    github: &Client,
    dump: Option<&Path>,
    push: bool,
) -> Result<()> {
    let state_path = store.data.join("state/sweeps.json");
    let mut state: State = store::optional(&state_path)?;
    let now = Timestamp::now();
    if state
        .weekly_done
        .is_some_and(|last| now.as_second() - last.as_second() < 7 * 86400)
    {
        return Ok(());
    }
    let start = Instant::now();
    let dump = dump::load(http, dump, |_| true, false)?;
    let mut candidates = Vec::new();
    for (name, versions) in dump.versions {
        for (version, candidate) in versions {
            if state
                .weekly
                .as_ref()
                .is_some_and(|prior| (&name, &version) <= (&prior.0, &prior.1))
            {
                continue;
            }
            if store.packages.get(&name).is_some_and(|pkg| {
                pkg.releases.contains_key(&version)
                    || pkg.crate_id.is_some_and(|id| id != dump.ids[&name])
            }) {
                continue;
            }
            if let Some(repo) = candidate.repo() {
                candidates.push((repo, candidate.tags(), candidate));
            }
        }
    }
    for batch in candidates.chunks(BATCH) {
        if start.elapsed() >= TIME_BUDGET {
            return Ok(());
        }
        let requests: Vec<_> = batch.iter().map(|(r, t, _)| (r, t.as_slice())).collect();
        let responses = match github.releases(&requests) {
            Err(error) if error.is::<RateLimited>() => {
                // Only completed batches have moved the cursor. Resume next hour.
                eprintln!("weekly sweep deferred: {error:#}");
                return Ok(());
            }
            result => result?,
        };
        for ((repo, _, candidate), assets) in batch.iter().zip(responses) {
            if start.elapsed() >= TIME_BUDGET {
                break;
            }
            if let Some(assets) = assets
                && let Some(decision) = accept::accept(github, candidate, repo, &assets)?
            {
                let pkg = store.package(&candidate.name);
                pkg.crate_id = Some(dump.ids[&candidate.name]);
                pkg.releases
                    .entry(candidate.version.clone())
                    .or_insert(decision);
            }
            state.weekly = Some((candidate.name.clone(), candidate.version.clone()));
        }
        store::save(&state_path, &state)?;
        maintain::checkpoint(store, "sweep-weekly", push)?;
        if start.elapsed() >= TIME_BUDGET {
            return Ok(());
        }
    }
    state.weekly = None;
    state.weekly_done = Some(now);
    store::save(&state_path, &state)?;
    maintain::checkpoint(store, "sweep-weekly", push)
}

#[derive(Serialize)]
struct Conflict {
    package: String,
    version: Version,
    target: String,
    url: String,
    expected: String,
    received: String,
}

pub fn assets(store: &mut Store, github: &Client, push: bool) -> Result<()> {
    let state_path = store.data.join("state/sweeps.json");
    let mut state: State = store::optional(&state_path)?;
    let start = Instant::now();
    let keys: Vec<_> = store
        .packages
        .iter()
        .flat_map(|(name, pkg)| {
            pkg.releases
                .iter()
                .filter(|(_, d)| !d.release.targets.is_empty())
                .map(|(v, _)| (name.clone(), v.clone()))
        })
        .collect();
    let count = keys.len().div_ceil(24);
    let first = state
        .assets
        .as_ref()
        .map_or(0, |prev| keys.partition_point(|k| k <= prev));
    let end = (first + count).min(keys.len());
    for batch in keys[first..end].chunks(BATCH) {
        if start.elapsed() >= TIME_BUDGET {
            return Ok(());
        }
        let mut lookup = BTreeSet::new();
        for (name, version) in batch {
            let entry = &store.packages[name].releases[version];
            let repo = Repo::parse(&entry.repository).context("invalid stored repo")?;
            for target in entry.release.targets.values() {
                let tag = repo
                    .asset_tag(&target.url)
                    .context("recorded URL is not a release of this repo")?;
                lookup.insert((repo.clone(), tag));
            }
        }
        let queries: Vec<_> = lookup.iter().map(|(r, t)| (r, t.as_str())).collect();
        let responses = github.tagged_assets(&queries)?;
        let releases: BTreeMap<_, _> = lookup.into_iter().zip(responses).collect();
        let mut conflicts = Vec::new();
        for (name, version) in batch {
            if start.elapsed() >= TIME_BUDGET {
                break;
            }
            let entry = store.package(name).releases.get_mut(version).unwrap();
            let repo = Repo::parse(&entry.repository).unwrap();
            let triples: Vec<_> = entry.release.targets.keys().cloned().collect();
            for triple in triples {
                let target = &entry.release.targets[&triple];
                let tag = repo.asset_tag(&target.url).unwrap();
                let filename =
                    github::asset_name(&target.url).context("invalid stored asset name")?;
                let asset = releases[&(repo.clone(), tag)]
                    .as_ref()
                    .and_then(|a| a.get(&filename));
                let prior = entry.assets.get(&triple);
                match check_asset(github, asset, prior, &target.sha256)? {
                    Outcome::Keep => {
                        entry.assets.insert(triple, asset.unwrap().stamp());
                    }
                    result => {
                        let target = entry.release.targets.remove(&triple).unwrap();
                        entry.assets.remove(&triple);
                        if let Outcome::Conflict(received) = result {
                            conflicts.push(Conflict {
                                package: name.clone(),
                                version: version.clone(),
                                target: triple,
                                url: target.url,
                                expected: target.sha256,
                                received,
                            });
                        }
                    }
                }
            }
            state.assets = Some((name.clone(), version.clone()));
        }
        store::append_lines(&store.data.join("state/conflicts.jsonl"), &conflicts)?;
        store::save(&state_path, &state)?;
        maintain::checkpoint(store, "sweep-assets", push)?;
        if start.elapsed() >= TIME_BUDGET {
            return Ok(());
        }
    }
    if end == keys.len() {
        state.assets = None;
        store::save(&state_path, &state)?;
        maintain::checkpoint(store, "sweep-assets", push)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Keep,
    Missing,
    Conflict(String),
}

fn check_asset(
    github: &Client,
    asset: Option<&Asset>,
    prior: Option<&github::Stamp>,
    sha256: &str,
) -> Result<Outcome> {
    let Some(asset) = asset else {
        return Ok(Outcome::Missing);
    };
    if prior.is_some_and(|old| *old == asset.stamp())
        || prior.is_none()
            && asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .is_some_and(|d| d.eq_ignore_ascii_case(sha256))
    {
        return Ok(Outcome::Keep);
    }
    if asset.size > ARCHIVE_LIMIT {
        return Ok(Outcome::Conflict("oversized asset".into()));
    }
    let Some(bytes) = github.bytes(&asset.download_url, ARCHIVE_LIMIT)? else {
        return Ok(Outcome::Missing);
    };
    let received = bnx::listing::sha256(&bytes);
    if received == sha256 {
        Ok(Outcome::Keep)
    } else {
        Ok(Outcome::Conflict(received))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accept::Candidate, store::decision};
    use bnx::listing::Target;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    fn fixture(path: &Path) -> Result<(Store, Version, Target)> {
        let mut store = Store::open(path.into())?;
        let version = Version::new(1, 2, 3);
        let target = Target {
            url: "https://github.com/me/tool/releases/download/v1.2.3/tool.tar.gz".into(),
            sha256: bnx::listing::sha256(b"first"),
            bins: BTreeMap::from([("tool".into(), "./tool".into())]),
        };
        store.package("tool").releases.insert(
            version.clone(),
            decision(
                "me/tool".into(),
                BTreeMap::from([("x86_64-unknown-linux-gnu".into(), target.clone())]),
            ),
        );
        Ok((store, version, target))
    }

    #[test]
    fn dump_yank_and_recreated_crate() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut store, version, _) = fixture(temp.path())?;
        let at = Timestamp::now();
        let mut retries = Retry::new();
        let versions = BTreeMap::from([(
            "tool".into(),
            BTreeMap::from([(
                version.clone(),
                Candidate {
                    name: "tool".into(),
                    version: version.clone(),
                    bins: vec!["tool".into()],
                    repository: "https://github.com/me/new-repo".into(),
                    yanked: true,
                    published: Timestamp::UNIX_EPOCH,
                    registry_checksum: None,
                },
            )]),
        )]);
        let mut dump = Catalog {
            ids: BTreeMap::from([("tool".into(), 7)]),
            versions,
            ..Catalog::default()
        };
        compare(&mut store, &mut retries, &dump, at);
        let decision = &store.packages["tool"].releases[&version];
        assert!(decision.release.yanked);
        assert_eq!(decision.repository, "me/tool");
        assert!(store.records().is_empty());
        dump.ids.insert("tool".into(), 8);
        compare(&mut store, &mut retries, &dump, at);
        assert!(!store.packages.contains_key("tool"));
        Ok(())
    }

    #[test]
    fn replacement_removes_target_and_persists_conflict() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut store, version, target) = fixture(temp.path())?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let received = bnx::listing::sha256(b"replacement");
        let graph = serde_json::json!({"data":{"r0":{"isPrivate":false,"release":{
            "id":"tool","isDraft":false,"isPrerelease":false,"releaseAssets":{
                "pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"name":"tool.tar.gz",
                "downloadUrl":target.url,"size":11,"digest":format!("sha256:{received}"),"updatedAt":"2026-01-02T00:00:00Z"}]
            }}}}}).to_string();
        let server = thread::spawn(move || -> Result<()> {
            for body in [graph.as_bytes(), b"replacement"] {
                let (mut stream, _) = listener.accept()?;
                let mut reader = BufReader::new(&stream);
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = value.trim().parse()?;
                    }
                }
                reader.read_exact(&mut vec![0; len])?;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )?;
                stream.write_all(body)?;
            }
            Ok(())
        });
        let mut github = Client::new(Http::new(), "fixture".into(), format!("{base}/graphql"));
        github.downloads = Some(base);
        assets(&mut store, &github, false)?;
        assert!(
            store.packages["tool"].releases[&version]
                .release
                .targets
                .is_empty()
        );
        assert!(store.records().is_empty());
        let line: serde_json::Value = store::read(&temp.path().join("state/conflicts.jsonl"))?;
        assert_eq!(line["expected"], target.sha256);
        assert_eq!(line["received"], received);
        server.join().unwrap()?;
        Ok(())
    }
}
