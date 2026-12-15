use crate::{
    accept::{self, Candidate},
    cratesio,
    feed::{self, Cursor, Event, Kind},
    github::Client,
    publish,
    retry::{self, Retry},
    store::{self, Store},
};
use anyhow::Result;
use jiff::Timestamp;
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub const BATCH: usize = 40;
pub const TIME_BUDGET: Duration = Duration::from_secs(8 * 60);

pub fn apply(store: &mut Store, queue: &mut Retry, event: &Event, now: Timestamp) {
    let name = &event.name;
    let Some(version) = &event.version else {
        store.remove(name);
        queue.remove(name);
        return;
    };
    if matches!(event.kind, Kind::Yank | Kind::DeleteVersion) {
        retry::remove(queue, name, version);
    }
    if !store
        .packages
        .get(name)
        .is_some_and(|pkg| pkg.releases.contains_key(version))
    {
        return;
    }
    match event.kind {
        Kind::DeleteVersion => {
            store.package(name).releases.remove(version);
        }
        Kind::Yank | Kind::Unyank => {
            let entry = store.package(name).releases.get_mut(version).unwrap();
            if entry.release.yanked != (event.kind == Kind::Yank) {
                entry.release.yanked = event.kind == Kind::Yank;
                entry.yank_observed_at = Some(now);
            }
        }
        _ => {}
    }
}

/// The index/retry cursor and verification results are prepared in one checkout before publishing.
pub fn run(
    store: &mut Store,
    index: &Path,
    github: &Client,
    registry: &mut cratesio::Client,
    push: bool,
) -> Result<()> {
    let start = Instant::now();
    let cursor_path = store.data.join("state/feed.json");
    let retry_path = store.data.join("state/retry.json");
    let mut cursor: Cursor = store::optional(&cursor_path)?;
    let mut retries: Retry = store::optional(&retry_path)?;
    let events = feed::update(index, &mut cursor)?;
    let first = cursor.applied;
    for batch in events[first..].chunks(BATCH) {
        if start.elapsed() >= TIME_BUDGET {
            break;
        }
        let now = Timestamp::now();
        let mut candidates = Vec::new();
        for event in batch {
            apply(store, &mut retries, event, now);
            if event.kind == Kind::Add {
                let version = event.version.as_ref().unwrap();
                let newer = store.packages.get(&event.name).is_none_or(|p| {
                    !p.releases.contains_key(version) && p.newest().is_none_or(|(v, _)| version > v)
                });
                if newer
                    && version.pre.is_empty()
                    && let Some(candidate) = registry.version(&event.name, version)?
                {
                    candidates.push((candidate, 0));
                }
            }
        }
        attempt(store, &mut retries, github, candidates)?;
        cursor.applied += batch.len();
        save_cursor(
            store,
            &mut cursor,
            &cursor_path,
            &retries,
            &retry_path,
            events.len(),
            push,
        )?;
    }
    if events.is_empty() || cursor.applied == events.len() {
        save_cursor(
            store,
            &mut cursor,
            &cursor_path,
            &retries,
            &retry_path,
            events.len(),
            push,
        )?;
    }
    // Finish feed changes before retries so a new yank or delete cancels its queued attempt.
    if cursor.through.is_none() {
        while start.elapsed() < TIME_BUDGET {
            let now = Timestamp::now();
            let due: Vec<_> = retries
                .iter()
                .flat_map(|(name, versions)| {
                    versions
                        .iter()
                        .filter(|(_, p)| p.due <= now)
                        .map(move |(version, _)| (name.clone(), version.clone()))
                })
                .take(BATCH)
                .collect();
            if due.is_empty() {
                break;
            }
            let candidates = due
                .into_iter()
                .filter_map(|(name, version)| {
                    let pending = retry::remove(&mut retries, &name, &version)?;
                    let already = store.packages.get(&name).is_some_and(|p| {
                        p.releases.contains_key(&version)
                            || p.newest().is_some_and(|(v, _)| v > &version)
                    });
                    (!already).then_some((pending.candidate, pending.attempts + 1))
                })
                .collect();
            attempt(store, &mut retries, github, candidates)?;
            store::save(&retry_path, &retries)?;
            checkpoint(store, "maintain", push)?;
        }
    }
    Ok(())
}

fn attempt(
    store: &mut Store,
    queue: &mut Retry,
    github: &Client,
    candidates: Vec<(Candidate, usize)>,
) -> Result<()> {
    let candidates: Vec<_> = candidates
        .into_iter()
        .filter_map(|(c, tries)| Some((c.repo()?, c.tags(), c, tries)))
        .collect();
    let request: Vec<_> = candidates
        .iter()
        .map(|(r, t, _, _)| (r, t.as_slice()))
        .collect();
    let releases = github.releases(&request)?;
    for ((repo, _, candidate, tries), assets) in candidates.into_iter().zip(releases) {
        let decision = match assets {
            Some(assets) => accept::accept(github, &candidate, &repo, &assets)?,
            None => None,
        };
        if let Some(decision) = decision {
            retry::remove(queue, &candidate.name, &candidate.version);
            store
                .package(&candidate.name)
                .releases
                .entry(candidate.version)
                .or_insert(decision);
        } else {
            retry::schedule(queue, candidate, Timestamp::now(), tries);
        }
    }
    Ok(())
}

fn save_cursor(
    store: &mut Store,
    cursor: &mut Cursor,
    cursor_path: &Path,
    retries: &Retry,
    retry_path: &Path,
    event_count: usize,
    push: bool,
) -> Result<()> {
    if cursor.applied == event_count
        && let Some(through) = cursor.through.take()
    {
        cursor.advance(through);
    }
    store::save(cursor_path, cursor)?;
    store::save(retry_path, retries)?;
    checkpoint(store, "maintain", push)
}

pub fn checkpoint(store: &mut Store, command: &str, push: bool) -> Result<()> {
    store.flush()?;
    if push {
        publish::commit(&store.data, command)?;
    }
    Ok(())
}
