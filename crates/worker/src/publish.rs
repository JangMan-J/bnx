//! Changes to generated files and worker state travel in the same data-branch commit.
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::Path,
    process::{Command, Output},
};

pub const BRANCH: &str = "automation/backfill";

fn git(dir: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .context("running git")
}

fn checked(dir: &Path, args: &[&str]) -> Result<String> {
    let out = git(dir, args)?;
    ensure!(
        out.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

pub fn ready(dir: &Path) -> Result<()> {
    let root = checked(dir, &["rev-parse", "--show-toplevel"])?;
    ensure!(
        Path::new(&root).canonicalize()? == dir.canonicalize()?,
        "--data must be the data checkout root"
    );
    ensure!(
        checked(dir, &["symbolic-ref", "--short", "HEAD"])? == BRANCH,
        "--push needs a checkout of {BRANCH}"
    );
    ensure!(
        checked(dir, &["status", "--porcelain"])?.is_empty(),
        "data checkout is not clean"
    );
    Ok(())
}

pub fn refresh(dir: &Path) -> Result<()> {
    ready(dir)?;
    checked(
        dir,
        &[
            "fetch",
            "--no-tags",
            "origin",
            &format!("refs/heads/{BRANCH}"),
        ],
    )?;
    checked(dir, &["merge", "--ff-only", "FETCH_HEAD"])?;
    ensure!(
        checked(dir, &["rev-parse", "HEAD"])? == checked(dir, &["rev-parse", "FETCH_HEAD"])?,
        "data checkout already contains an unpublished commit; rerun from a clean checkout of current tip"
    );
    Ok(())
}

pub fn commit(dir: &Path, command: &str) -> Result<()> {
    // `ready` rejected pre-existing edits; these command outputs belong together.
    checked(dir, &["add", "-A", "--", "."])?;
    match git(dir, &["diff", "--cached", "--quiet"])?.status.code() {
        Some(0) => {}
        Some(1) => {
            checked(dir, &["commit", "-m", &format!("bnx-worker: {command}")])?;
        }
        code => bail!("git diff --cached --quiet: {code:?}"),
    }
    checked(
        dir,
        &["push", "origin", &format!("HEAD:refs/heads/{BRANCH}")],
    )?;
    Ok(())
}
