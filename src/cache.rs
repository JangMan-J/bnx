//! Cache layout: `<cache>/bnx/<crate>/<version>/<target>/bin/<bin>` plus a
//! `used-at` marker touched on every run for gc.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

pub fn root() -> PathBuf {
    if let Some(dir) = std::env::var_os("BNX_CACHE_DIR") {
        return PathBuf::from(dir);
    }
    use etcetera::BaseStrategy as _;
    let base = etcetera::choose_base_strategy()
        .map(|s| s.cache_dir())
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("bnx")
}

pub fn entry_dir(krate: &str, version: &str, target: &str) -> PathBuf {
    root().join(krate).join(version).join(target)
}

pub fn bin_path(krate: &str, version: &str, target: &str, bin: &str) -> PathBuf {
    entry_dir(krate, version, target).join("bin").join(format!(
        "{}{}",
        bin,
        crate::target::binary_ext()
    ))
}

/// Record that an entry was used (drives gc).
pub fn touch(dir: &std::path::Path) {
    let marker = dir.join("used-at");
    if let Ok(f) = std::fs::File::create(&marker) {
        let _ = f.set_modified(SystemTime::now());
    }
}

fn entry_age(dir: &std::path::Path) -> Option<Duration> {
    let marker = dir.join("used-at");
    let meta = std::fs::metadata(&marker)
        .or_else(|_| std::fs::metadata(dir))
        .ok()?;
    let modified = meta.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

pub fn list() -> ExitCode {
    let root = root();
    let mut found = false;
    if let Ok(crates) = std::fs::read_dir(&root) {
        for krate in crates.flatten() {
            if krate.file_name() == ".locks" {
                continue;
            }
            if let Ok(versions) = std::fs::read_dir(krate.path()) {
                for ver in versions.flatten() {
                    if let Ok(targets) = std::fs::read_dir(ver.path()) {
                        for tgt in targets.flatten() {
                            if tgt.path().join("bin").is_dir() {
                                found = true;
                                println!(
                                    "{} {} ({})",
                                    krate.file_name().to_string_lossy(),
                                    ver.file_name().to_string_lossy(),
                                    tgt.file_name().to_string_lossy()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    if !found {
        println!("cache is empty ({})", root.display());
    }
    ExitCode::SUCCESS
}

pub fn gc(max_age_days: u64) -> ExitCode {
    let root = root();
    let max = Duration::from_secs(max_age_days * 86_400);
    let mut removed = 0u64;
    if let Ok(crates) = std::fs::read_dir(&root) {
        for krate in crates.flatten() {
            if krate.file_name() == ".locks" {
                continue;
            }
            if let Ok(versions) = std::fs::read_dir(krate.path()) {
                for ver in versions.flatten() {
                    let stale = match entry_age(&ver.path()) {
                        Some(age) => age > max,
                        None => true,
                    };
                    if stale && std::fs::remove_dir_all(ver.path()).is_ok() {
                        removed += 1;
                        println!(
                            "removed {} {}",
                            krate.file_name().to_string_lossy(),
                            ver.file_name().to_string_lossy()
                        );
                    }
                }
            }
            // Prune empty crate dirs.
            let _ = std::fs::remove_dir(krate.path());
        }
    }
    println!(
        "gc: removed {removed} entr{}",
        if removed == 1 { "y" } else { "ies" }
    );
    ExitCode::SUCCESS
}
