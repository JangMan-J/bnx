//! Resolve, install if needed, pick the binary, exec it.

use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::spec::Spec;
use crate::{cache, crates_io, install};

pub fn run(spec: &Spec, rest: &[String]) -> Result<ExitCode> {
    let version = crates_io::resolve(&spec.name, spec.version.as_deref())?;

    let outcome = install::ensure(&spec.name, &version, None)?;
    // A positional argument is a selector only if it names an installed binary.
    let (bin, args) = if let Some((first, tail)) = rest.split_first()
        && outcome.bins.contains(first)
    {
        (first, tail)
    } else if outcome.bins.contains(&spec.name) {
        (&spec.name, rest)
    } else if let [only] = outcome.bins.as_slice() {
        (only, rest)
    } else {
        bail!(
            "{} {} provides {} — select a binary",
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
    exec(&spec.name, &outcome, bin, args)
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
