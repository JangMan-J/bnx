//! A durable cursor names an immutable pair of index commits until every event is published.
use anyhow::{Context, Result, ensure};
use crates_index_diff::{Change, Index, gix::ObjectId};
use jiff::Timestamp;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const URL: &str = "https://github.com/rust-lang/crates.io-index";
const ARCHIVE: &str = "https://github.com/rust-lang/crates.io-index-archive";

#[derive(Default, Deserialize, Serialize)]
pub struct Cursor {
    pub last: Option<String>,
    pub through: Option<String>,
    pub applied: usize,
    pub at: Option<Timestamp>,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    DeleteCrate,
    DeleteVersion,
    Yank,
    Unyank,
    Add,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Event {
    pub name: String,
    pub version: Option<Version>,
    pub kind: Kind,
}

fn git(path: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .current_dir(path)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("running index git")
}

fn checked(out: Output) -> Result<String> {
    ensure!(
        out.status.success(),
        "index git: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

pub fn checkout(path: &Path) -> Result<String> {
    if !path.join("HEAD").exists() {
        fs::create_dir_all(path)?;
        checked(git(
            path,
            &["clone", "--bare", "--branch", "master", URL, "."],
        )?)?;
    }
    checked(git(
        path,
        &[
            "fetch",
            "--no-tags",
            "origin",
            "+refs/heads/master:refs/heads/master",
        ],
    )?)?;
    checked(git(path, &["rev-parse", "refs/heads/master"])?)
}

fn recover(path: &Path, sha: &str) -> Result<bool> {
    let _: ObjectId = ObjectId::from_hex(sha.as_bytes())?;
    if git(path, &["cat-file", "-e", sha])?.status.success() {
        return Ok(true);
    }
    let reference = format!("{sha}:refs/recovery/{sha}");
    for origin in ["origin", ARCHIVE] {
        let out = git(
            path,
            &["fetch", "--no-tags", "--depth=1", origin, &reference],
        )?;
        if out.status.success() {
            return Ok(true);
        }
        eprintln!(
            "couldn't recover index {sha} from {origin}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        // A refused or timed-out connection isn't proof that the object is gone.
        let message = String::from_utf8_lossy(&out.stderr);
        ensure!(
            message.contains("not our ref")
                || message.contains("couldn't find remote ref")
                || message.contains("unadvertised object"),
            "index recovery failed"
        );
    }
    Ok(false)
}

pub fn update(path: &Path, cursor: &mut Cursor) -> Result<Vec<Event>> {
    let current = checkout(path)?;
    let Some(last) = &cursor.last else {
        cursor.advance(current);
        return Ok(vec![]);
    };
    let through = cursor.through.as_ref().unwrap_or(&current);
    if last == through {
        return Ok(vec![]);
    }
    if !recover(path, last)? || !recover(path, through)? {
        eprintln!("old index commit unavailable: daily reconciliation will cover the gap");
        cursor.advance(current);
        return Ok(vec![]);
    }
    let events = changes(path, last, through)?;
    cursor.through = Some(through.clone());
    ensure!(
        cursor.applied <= events.len(),
        "index cursor extends beyond the commit pair"
    );
    Ok(events)
}

impl Cursor {
    pub fn advance(&mut self, sha: String) {
        self.last = Some(sha);
        self.through = None;
        self.applied = 0;
        self.at = Some(Timestamp::now());
    }
}

pub fn changes(path: &Path, last: &str, next: &str) -> Result<Vec<Event>> {
    let index = Index::from_path_or_cloned(path)?;
    let changes = index.changes_between_commits(
        ObjectId::from_hex(last.as_bytes())?,
        ObjectId::from_hex(next.as_bytes())?,
    )?;
    let mut events = Vec::with_capacity(changes.len());
    for change in changes {
        let (kind, version) = match change {
            Change::Added(v) | Change::AddedAndYanked(v) if v.yanked => (Kind::Yank, v),
            Change::Added(v) | Change::AddedAndYanked(v) => (Kind::Add, v),
            Change::Unyanked(v) => (Kind::Unyank, v),
            Change::Yanked(v) => (Kind::Yank, v),
            Change::VersionDeleted(v) => (Kind::DeleteVersion, v),
            Change::CrateDeleted { name, .. } => {
                events.push(Event {
                    name,
                    version: None,
                    kind: Kind::DeleteCrate,
                });
                continue;
            }
        };
        events.push(Event {
            name: version.name.to_string(),
            version: Some(version.version.parse()?),
            kind,
        });
    }
    events.sort();
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_git_trees_emit_registry_events() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let run = |args: &[&str]| -> Result<String> { checked(git(path, args)?) };
        run(&["init", "-b", "old"])?;
        run(&["config", "user.email", "test@example.com"])?;
        run(&["config", "user.name", "Test"])?;
        let line = |name, vers, yanked| {
            serde_json::json!({"name":name,"vers":vers,"yanked":yanked,"cksum":bnx::listing::sha256(format!("{name}/{vers}").as_bytes()),"deps":[],"features":{}}).to_string() + "\n"
        };
        fs::create_dir_all(path.join("to/ol"))?;
        fs::write(
            path.join("to/ol/tool"),
            line("tool", "1.0.0", false)
                + &line("tool", "2.0.0", true)
                + &line("tool", "3.0.0", false),
        )?;
        fs::write(
            path.join("to/ol/tool-old"),
            line("tool-old", "1.0.0", false),
        )?;
        run(&["add", "."])?;
        run(&["commit", "-m", "old"])?;
        let last = run(&["rev-parse", "HEAD"])?;
        run(&["switch", "--orphan", "new"])?;
        fs::create_dir_all(path.join("to/ol"))?;
        fs::write(
            path.join("to/ol/tool"),
            line("tool", "1.0.0", true)
                + &line("tool", "2.0.0", false)
                + &line("tool", "4.0.0", false)
                + &line("tool", "5.0.0", true),
        )?;
        run(&["add", "."])?;
        run(&["commit", "-m", "collapsed new"])?;
        let new = run(&["rev-parse", "HEAD"])?;
        let changes = changes(path, &last, &new)?;
        assert_eq!(
            changes.into_iter().map(|c| c.kind).collect::<Vec<_>>(),
            [
                Kind::Yank,
                Kind::Unyank,
                Kind::DeleteVersion,
                Kind::Add,
                Kind::Yank,
                Kind::DeleteCrate
            ]
        );
        Ok(())
    }
}
