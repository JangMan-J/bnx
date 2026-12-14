//! Resolve, install if needed, pick the binary, exec it.

use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::spec::Spec;
use crate::{cache, crates_io, install};

pub fn run(spec: &Spec, rest: &[String]) -> Result<ExitCode> {
    let version = crates_io::resolve(&spec.name, spec.version.as_deref())?;

    // Split rest into (bin?, args): if the first arg names a bin the crate
    // provides, use it; otherwise the bin defaults to the crate name and the
    // arg is passed through.
    let (bin, args): (String, &[String]) = match rest.split_first() {
        Some((first, tail)) if !first.starts_with('-') => (first.clone(), tail),
        _ => (spec.name.clone(), rest),
    };

    let outcome = install::ensure(&spec.name, &version, None)?;
    let defaulted = bin == spec.name;
    let bin = if outcome.bins.contains(&bin) {
        bin
    } else if defaulted && outcome.bins.len() == 1 {
        // Single-bin crate whose bin differs from the crate name (ripgrep → rg).
        outcome.bins[0].clone()
    } else if defaulted && outcome.bins.contains(&spec.name) {
        spec.name.clone()
    } else if rest.first().is_some_and(|f| !f.starts_with('-')) && outcome.bins.contains(&spec.name)
    {
        // First arg was not a bin; default to crate-name bin and pass it through.
        return exec(&spec.name, &outcome, &spec.name, rest);
    } else {
        bail!(
            "{} {} provides {} — no binary {bin:?}",
            spec.name,
            outcome.version,
            outcome
                .bins
                .iter()
                .map(|b| format!("{b:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    };
    exec(&spec.name, &outcome, &bin, args)
}

fn exec(krate: &str, outcome: &install::Outcome, bin: &str, args: &[String]) -> Result<ExitCode> {
    let path = cache::bin_path(krate, &outcome.version, &outcome.target, bin);
    if !path.exists() {
        bail!(
            "cached binary missing: {} (try `bnx gc` then retry)",
            path.display()
        );
    }
    exec_path(&path, args)
}

#[cfg(unix)]
fn exec_path(path: &std::path::Path, args: &[String]) -> Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    let err = std::process::Command::new(path).args(args).exec();
    Err(err).context(format!("exec {}", path.display()))
}

#[cfg(not(unix))]
fn exec_path(path: &std::path::Path, args: &[String]) -> Result<ExitCode> {
    let status = std::process::Command::new(path)
        .args(args)
        .status()
        .context(format!("running {}", path.display()))?;
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}
