//! Publisher archives indexed by crate, version and host.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, IsTerminal};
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

pub enum Lookup {
    Run,
    Links,
}

/// Pick the crate before resolving its version. A command like "rg" can
/// itself be registered on crates.io without being an indexed provider.
pub fn resolve(spec: &Spec, mode: Lookup) -> Result<(String, Option<Release>)> {
    let name = &spec.name;
    let mut links = if let Some(path) = std::env::var_os("BNX_INDEX") {
        let data = fs::read(path).context("reading BNX_INDEX")?;
        serde_json::from_slice::<Links>(&data)?
    } else {
        let mut links = worker_links(name).unwrap_or_default();
        let bundled: Links = serde_json::from_str(include_str!("../index/links.json"))?;
        for (krate, release) in bundled {
            if links.get(&krate).is_none_or(|live| {
                spec.version.as_ref() == Some(&release.version) && live.version != release.version
            }) {
                links.insert(krate, release);
            }
        }
        links
    };

    if let Some(release) = links.remove(name) {
        return Ok((name.clone(), Some(release)));
    }
    links.retain(|krate, release| {
        Spec::valid_name(krate) && release.targets.values().any(|a| a.bins.contains_key(name))
    });
    if links.is_empty() {
        return Ok((name.clone(), None));
    }
    let provider = choose(spec, &links, mode)?;
    let release = links.remove(&provider);
    Ok((provider, release))
}

fn choose(spec: &Spec, providers: &Links, mode: Lookup) -> Result<String> {
    let name = &spec.name;
    let names: Vec<_> = providers.keys().collect();
    if names.len() == 1 {
        return Ok(names[0].clone());
    }
    eprintln!(":: There are {} providers for {name}:", names.len());
    let version = spec
        .version
        .as_ref()
        .map(|v| format!("@{v}"))
        .unwrap_or_default();
    for (i, krate) in names.iter().enumerate() {
        let command = match mode {
            Lookup::Run => format!("bnx {krate}{version} {name}"),
            Lookup::Links => format!("bnx links {krate}{version}"),
        };
        eprintln!("   {}) {krate}  ({command})", i + 1);
    }
    let stdin = io::stdin();
    ensure!(
        stdin.is_terminal() && io::stderr().is_terminal(),
        "multiple providers for {name}; specify the crate explicitly"
    );
    loop {
        eprint!("Enter a number (default=1): ");
        let mut line = String::new();
        ensure!(stdin.read_line(&mut line)? != 0, "selection cancelled");
        let choice = line.trim();
        let n = if choice.is_empty() {
            1
        } else {
            choice.parse().unwrap_or(0)
        };
        if (1..=names.len()).contains(&n) {
            return Ok(names[n - 1].clone());
        }
        eprintln!("Choose a number from 1 to {}.", names.len());
    }
}

pub fn links(spec: &Spec) -> Result<()> {
    let (_, release) = resolve(spec, Lookup::Links)?;
    let r = release
        .filter(|r| spec.version.as_ref().is_none_or(|v| *v == r.version))
        .context("no indexed links for this crate/version (other releases may exist)")?;
    for archive in r.targets.values() {
        println!("{}", archive.url);
    }
    Ok(())
}

pub fn for_host(release: Option<Release>, version: &str) -> Result<Option<(String, Archive)>> {
    if let Some(mut release) = release.filter(|r| r.version == version) {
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
