//! Publisher archives indexed by crate, version and host.
use std::collections::BTreeMap;
use std::fs;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::{binstall, cache, crates_io, spec::Spec};

#[derive(Deserialize)]
pub struct Release {
    pub version: String,
    pub targets: BTreeMap<String, Archive>,
}

#[derive(Deserialize)]
pub struct Archive {
    pub url: String,
    pub sha256: String,
    pub bins: BTreeMap<String, String>,
}

impl Archive {
    pub fn verify(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            binstall::sha256_hex(bytes) == self.sha256,
            "SHA-256 mismatch for {}",
            self.url
        );
        Ok(())
    }
}

type Links = BTreeMap<String, Release>;

fn download_shard(key: &str, path: &std::path::Path) -> Result<Links> {
    let url = format!(
        "https://raw.githubusercontent.com/JangMan-J/bnx/automation/backfill/links/{key}.json"
    );
    let data = ureq::get(&url)
        .header("User-Agent", crate::USER_AGENT)
        .config()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .call()?
        .body_mut()
        .with_config()
        .limit(2 << 20)
        .read_to_vec()?;
    let links = serde_json::from_slice(&data)?;
    // Readers should see either the old shard or a complete replacement.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if let Some(dir) = path.parent()
        && fs::create_dir_all(dir).is_ok()
        && fs::write(&tmp, data).is_ok()
        && fs::rename(&tmp, path).is_err()
    {
        let _ = fs::remove_file(tmp);
    }
    Ok(links)
}

fn worker_links(name: &str) -> Option<Links> {
    // Same first SHA-256 byte as index/grow.py. A shard caches misses too.
    let key = &binstall::sha256_hex(name.as_bytes())[..2];
    let path = cache::root()
        .join(".locks/links")
        .join(format!("{key}.json"));
    let cached = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let fresh = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(3600));
    if crates_io::offline() || (fresh && cached.is_some()) {
        return cached;
    }
    download_shard(key, &path).ok().or(cached)
}

fn lookup(name: &str, version: Option<&str>) -> Result<Option<Release>> {
    let requested = |r: &Release| version.is_none_or(|v| v == r.version);
    if let Some(path) = std::env::var_os("BNX_INDEX") {
        let data = fs::read(path).context("reading BNX_INDEX")?;
        return Ok(serde_json::from_slice::<Links>(&data)?
            .remove(name)
            .filter(requested));
    }
    if let Some(pin) = worker_links(name)
        .and_then(|mut links| links.remove(name))
        .filter(requested)
    {
        return Ok(Some(pin));
    }
    let mut bundled: Links = serde_json::from_str(include_str!("../index/links.json"))?;
    Ok(bundled.remove(name).filter(requested))
}

pub fn links(spec: &Spec) -> Result<()> {
    let r = lookup(&spec.name, spec.version.as_deref())?
        .context("no indexed links for this crate/version (other releases may exist)")?;
    for archive in r.targets.values() {
        println!("{}", archive.url);
    }
    Ok(())
}

pub fn for_host(name: &str, version: &str) -> Result<Option<(String, Archive)>> {
    if let Some(mut release) = lookup(name, Some(version))? {
        for target in crate::target::candidates() {
            if let Some(archive) = release.targets.remove(&target) {
                ensure!(
                    archive.url.starts_with("https://github.com/")
                        && archive.url.contains("/releases/download/")
                        && (archive.url.ends_with(".tar.gz") || archive.url.ends_with(".zip")),
                    "invalid publisher URL"
                );
                ensure!(
                    !archive.bins.is_empty()
                        && archive.bins.keys().all(|bin| !bin.is_empty()
                            && bin
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))),
                    "invalid indexed binary name"
                );
                return Ok(Some((target, archive)));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_in_links_match_policy() {
        let policy: serde_json::Value =
            serde_json::from_str(include_str!("../index/crates.json")).unwrap();
        let data: BTreeMap<String, Release> =
            serde_json::from_str(include_str!("../index/links.json")).unwrap();
        assert_eq!(data.len(), policy.as_object().unwrap().len());
        for (name, release) in data {
            let repo = policy[&name]["repo"].as_str().unwrap();
            assert!(!release.targets.is_empty());
            for (target, archive) in release.targets {
                assert!(
                    archive
                        .url
                        .starts_with(&format!("https://github.com/{repo}/releases/download/"))
                );
                assert!(archive.url.contains(&target));
                assert_eq!(archive.sha256.len(), 64);
                assert!(archive.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(archive.verify(b"tampered").is_err());
                assert_eq!(
                    archive.bins.len(),
                    policy[&name]["bins"].as_array().unwrap().len()
                );
                for bin in policy[&name]["bins"].as_array().unwrap() {
                    let key = bin.as_str().unwrap();
                    assert!(
                        archive.bins[key].ends_with(key)
                            || archive.bins[key].ends_with(&format!("{key}.exe"))
                    );
                }
            }
        }
    }
}
