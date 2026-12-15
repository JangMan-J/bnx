//! Data shared on the wire, independent of filesystem, host and lookup policy.
use jiff::Timestamp;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub type Records = BTreeMap<String, Record>;
pub type History = BTreeMap<Version, Release>;
pub type Targets = BTreeMap<String, Target>;
pub type Bins = BTreeMap<String, String>;
pub const EXTENSIONS: [&str; 6] = [".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".tar.bz2", ".zip"];

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub taken: Timestamp,
    pub records: Records,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    pub version: Version,
    pub targets: Targets,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Release {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub yanked: bool,
    pub targets: Targets,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    pub sha256: String,
    pub bins: Bins,
}

pub fn canonical(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub fn valid_triple(name: &str) -> bool {
    name.split('-').count() >= 3 && name.split('-').all(valid_name)
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn shard(name: &str) -> String {
    format!("{:02x}", Sha256::digest(name.as_bytes())[0])
}

pub fn shards(package: &str, record: &Record) -> BTreeSet<String> {
    let mut keys = BTreeSet::from([shard(package), shard(&canonical(package))]);
    for target in record.targets.values() {
        keys.extend(target.bins.keys().map(|name| shard(name)));
    }
    keys
}

pub fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

pub fn secure_url(url: &str) -> bool {
    let Ok(uri) = url.parse::<http::Uri>() else {
        return false;
    };
    uri.host().is_some_and(|host| !host.is_empty())
        && (url.starts_with("https://")
            || (cfg!(feature = "test-endpoints")
                && url.starts_with("http://")
                && uri.host() == Some("127.0.0.1")))
}

fn validate_targets(package: &str, targets: &Targets, custom: bool) -> Result<(), String> {
    if !valid_name(package) || targets.is_empty() {
        return Err(format!("invalid package or empty targets: {package}"));
    }
    for (triple, target) in targets {
        let url = &target.url;
        if !valid_triple(triple)
            || !valid_digest(&target.sha256)
            || !secure_url(url)
            || !EXTENSIONS.iter().any(|ext| url.ends_with(ext))
            || !(custom
                || cfg!(feature = "test-endpoints") && url.starts_with("http://")
                || url.starts_with("https://github.com/") && url.contains("/releases/download/"))
            || target.bins.is_empty()
            || !target
                .bins
                .iter()
                .all(|(bin, path)| valid_name(bin) && super::safe_member(path))
        {
            return Err(format!("malformed target {triple} for {package}"));
        }
    }
    Ok(())
}

pub fn validate(records: &Records, custom: bool) -> Result<(), String> {
    for (package, record) in records {
        validate_targets(package, &record.targets, custom)?;
    }
    Ok(())
}

pub fn snapshot(bytes: &[u8]) -> Result<Snapshot, String> {
    let data: Snapshot = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    validate(&data.records, false)?;
    Ok(data)
}

pub fn records(bytes: &[u8], custom: bool) -> Result<Records, String> {
    let data = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    validate(&data, custom)?;
    Ok(data)
}

pub fn history(package: &str, bytes: &[u8]) -> Result<History, String> {
    let data: History = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    for release in data.values() {
        validate_targets(package, &release.targets, false)?;
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn published_shards_and_whole_record_validation() {
        assert_eq!(canonical("Serde_JSON"), canonical("serde-json"));
        let good = json!({"version":"16.0.0", "targets":{"x86_64-unknown-linux-musl":{
            "url":"https://github.com/BurntSushi/ripgrep/releases/download/16.0.0/rg.tar.gz",
            "sha256":"a".repeat(64), "bins":{"rg":"./rg"}}}});
        let mut links = json!({"ripgrep": good, "fd-find": good});
        let bins = &mut links["fd-find"]["targets"]["x86_64-unknown-linux-musl"]["bins"];
        *bins = json!({"fd":"fd"});
        let data = records(links.to_string().as_bytes(), false).unwrap();
        assert!(shards("ripgrep", &data["ripgrep"]).contains("5a"));
        assert!(shards("fd-find", &data["fd-find"]).contains("8b"));
        for (key, bad) in [
            ("sha256", json!("A".repeat(64))),
            ("sha256", json!(null)),
            ("url", json!("http://example.com/a.zip")),
            ("url", json!("https://example.com/a.tar")),
            ("bins", json!({"fd":"bin/../fd"})),
            ("bins", json!({"fd":"/fd"})),
            ("bins", json!({"fd":"C:\\fd"})),
        ] {
            let mut broken = links.clone();
            broken["fd-find"]["targets"]["x86_64-unknown-linux-musl"][key] = bad;
            assert!(records(broken.to_string().as_bytes(), true).is_err());
        }
    }
}
