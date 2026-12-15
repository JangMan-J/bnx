//! The manual backfill checkpoints complete release outcomes, not downloads in flight.
use crate::store::Decision;
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    path::Path,
};

pub type Key = (String, Version);

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Plan {
    pub digest: String,
    pub total: usize,
    pub scoped: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Verified {
    pub crate_id: u64,
    pub former_newest: Version,
    pub registry_checksum: String,
    pub decision: Decision,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    Plan(Plan),
    Release {
        key: Key,
        verified: Option<Box<Verified>>,
    },
    Complete,
}

struct JournalLock(File);

impl Drop for JournalLock {
    fn drop(&mut self) {
        // A fork can keep the open file description alive until the child execs.
        let _ = self.0.unlock();
    }
}

pub struct Journal {
    lock: JournalLock,
    pub plan: Plan,
    pub results: BTreeMap<Key, Option<Box<Verified>>>,
    pub complete: bool,
}

impl Journal {
    pub fn open(path: &Path, plan: Option<Plan>) -> Result<Self> {
        if plan.is_some()
            && let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(plan.is_some())
            .truncate(false)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        file.try_lock()
            .with_context(|| format!("journal already in use: {}", path.display()))?;
        let mut lock = JournalLock(file);
        let file = &mut lock.0;
        let mut found = None;
        let mut results = BTreeMap::new();
        let mut complete = false;
        let mut length = 0;
        let mut reader = BufReader::new(&mut *file);
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            let len = reader.read_until(b'\n', &mut bytes)?;
            if len == 0 || !bytes.ends_with(b"\n") {
                break;
            }
            ensure!(!complete, "entry after journal completion");
            match serde_json::from_slice::<Line>(&bytes)
                .with_context(|| format!("journal invalid at byte {length}"))?
            {
                Line::Plan(header) => {
                    ensure!(found.replace(header).is_none(), "duplicate journal header");
                }
                Line::Release { key, verified } => {
                    ensure!(found.is_some(), "journal must start with a plan");
                    ensure!(
                        results.insert(key, verified).is_none(),
                        "duplicate journal outcome"
                    );
                }
                Line::Complete => complete = true,
            }
            length += len as u64;
        }
        if file.metadata()?.len() != length {
            file.set_len(length)?;
            file.sync_data()?;
        }
        file.seek(SeekFrom::Start(length))?;
        let plan = match (found, plan) {
            (Some(found), next) => {
                ensure!(
                    next.is_none_or(|next| next == found),
                    "journal belongs to a different census; use the original dump, data snapshot and scope"
                );
                found
            }
            (None, Some(plan)) => {
                append(file, &serde_json::json!({"plan": &plan}))?;
                plan
            }
            (None, None) => anyhow::bail!("journal has no plan"),
        };
        ensure!(
            results.len() <= plan.total && (!complete || results.len() == plan.total),
            "invalid journal outcome count"
        );
        Ok(Self {
            lock,
            plan,
            results,
            complete,
        })
    }

    pub fn record(&mut self, key: Key, verified: Option<Box<Verified>>) -> Result<()> {
        ensure!(
            !self.complete && !self.results.contains_key(&key),
            "outcome already written for {key:?}"
        );
        let line = Line::Release { key, verified };
        append(&mut self.lock.0, &line)?;
        let Line::Release { key, verified } = line else {
            unreachable!()
        };
        self.results.insert(key, verified);
        Ok(())
    }

    pub fn finish(&mut self) -> Result<()> {
        ensure!(
            self.results.len() == self.plan.total,
            "journal has {} unfinished releases",
            self.plan.total - self.results.len()
        );
        if !self.complete {
            append(&mut self.lock.0, &Line::Complete)?;
            self.complete = true;
        }
        Ok(())
    }
}

fn append(file: &mut File, value: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_completed_result_and_discard_only_torn_tail() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("journal.jsonl");
        let a = ("a".into(), Version::new(1, 0, 0));
        let b = ("b".into(), Version::new(2, 0, 0));
        let plan = || Plan {
            digest: "same-census".into(),
            total: 2,
            scoped: true,
        };
        let mut journal = Journal::open(&path, Some(plan()))?;
        journal.record(a.clone(), None)?;
        // A process forked by another thread can hold this descriptor until exec.
        #[cfg(unix)]
        let inherited = journal.lock.0.try_clone()?;
        assert!(Journal::open(&path, None).is_err());
        drop(journal);
        OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"{\"release\": {\"key\":")?;
        let mut resumed = Journal::open(&path, Some(plan()))
            .expect("closing the journal releases its lock even with an inherited descriptor");
        #[cfg(unix)]
        drop(inherited);
        assert_eq!(resumed.results.keys().cloned().collect::<Vec<_>>(), [a]);
        assert!(!resumed.complete);
        resumed.record(b, None)?;
        resumed.finish()?;
        drop(resumed);
        assert!(Journal::open(&path, None)?.complete);
        Ok(())
    }
}
