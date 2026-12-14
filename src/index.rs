//! Curated publisher archives. Match the requested version and target exactly.
use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::{binstall, spec::Spec};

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

fn lookup(name: &str, version: Option<&str>) -> Result<Option<Release>> {
    let local = std::env::var_os("BNX_INDEX")
        .map(std::fs::read_to_string)
        .transpose()
        .context("reading BNX_INDEX")?;
    let mut index: BTreeMap<String, Release> = serde_json::from_str(
        local
            .as_deref()
            .unwrap_or(include_str!("../index/links.json")),
    )?;
    Ok(index
        .remove(name)
        .filter(|r| version.is_none_or(|v| v == r.version)))
}

pub fn links(spec: &Spec) -> Result<()> {
    let r = lookup(&spec.name, spec.version.as_deref())?
        .context("no curated links for this crate/version (other releases may exist)")?;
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
