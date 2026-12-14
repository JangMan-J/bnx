//! crates.io version resolution with a short-lived on-disk cache so
//! `bnx crate@latest` stays fast and works offline against a warm cache.

use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cache;

const RESOLVE_TTL: Duration = Duration::from_secs(3600);

#[derive(Deserialize)]
struct CrateResponse {
    #[serde(rename = "crate")]
    krate: CrateInfo,
    versions: Vec<VersionInfo>,
}

#[derive(Deserialize)]
struct CrateInfo {
    max_stable_version: Option<String>,
}

#[derive(Deserialize)]
struct VersionInfo {
    num: String,
    yanked: bool,
}

pub fn offline() -> bool {
    std::env::var_os("BNX_OFFLINE").is_some()
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(crate::USER_AGENT)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn resolution_cache(krate: &str) -> PathBuf {
    cache::root()
        .join(".locks")
        .join(format!("resolve-{krate}.json"))
}

fn read_cached(krate: &str) -> Option<String> {
    let text = std::fs::read_to_string(resolution_cache(krate)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let ts = v.get("resolved-at")?.as_u64()?;
    let age = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_secs()
        .saturating_sub(ts);
    if age < RESOLVE_TTL.as_secs() || offline() {
        v.get("version")?.as_str().map(str::to_string)
    } else {
        None
    }
}

fn write_cached(krate: &str, version: &str) {
    let path = resolution_cache(krate);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let ts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = std::fs::write(
        path,
        format!("{{\"version\":\"{version}\",\"resolved-at\":{ts}}}"),
    );
}

/// Resolve `None` (latest) to an exact version. Exact versions pass through.
pub fn resolve(krate: &str, version: Option<&str>) -> Result<String> {
    if let Some(v) = version {
        return Ok(v.to_string());
    }
    if let Some(cached) = read_cached(krate) {
        return Ok(cached);
    }
    if offline() {
        bail!("BNX_OFFLINE is set and no cached resolution for {krate}");
    }
    let url = format!("https://crates.io/api/v1/crates/{krate}");
    let mut resp = agent()
        .get(&url)
        .call()
        .with_context(|| format!("crates.io lookup failed for {krate}"))?;
    let body: CrateResponse = serde_json::from_str(&resp.body_mut().read_to_string()?)?;
    let version = body
        .krate
        .max_stable_version
        .or_else(|| {
            body.versions
                .iter()
                .find(|v| !v.yanked)
                .map(|v| v.num.clone())
        })
        .with_context(|| format!("no published version of {krate}"))?;
    write_cached(krate, &version);
    Ok(version)
}

/// Fetch the crate's Cargo.toml (from the published .crate archive).
pub fn fetch_manifest(krate: &str, version: &str) -> Result<toml::Value> {
    let url = format!("https://static.crates.io/crates/{krate}/{version}/download");
    let resp = agent()
        .get(&url)
        .call()
        .with_context(|| format!("downloading {krate} {version} manifest source failed"))?;
    let mut bytes = Vec::new();
    resp.into_body().into_reader().read_to_end(&mut bytes)?;
    let tar = flate2::read::GzDecoder::new(&bytes[..]);
    let mut archive = tar::Archive::new(tar);
    for entry in archive.entries()? {
        let entry = entry?;
        let path = entry.path()?;
        if path.file_name().is_some_and(|n| n == "Cargo.toml") && path.components().count() == 2 {
            // The .crate ships Cargo.toml.orig (raw) and Cargo.toml (normalized).
            let mut text = String::new();
            entry.take(1 << 20).read_to_string(&mut text)?;
            return toml::from_str(&text).context("parsing crate manifest");
        }
    }
    bail!("no Cargo.toml in {krate} {version} .crate archive")
}

/// Fetch bytes over HTTPS.
pub fn download(url: &str) -> Result<Vec<u8>> {
    let resp = agent()
        .get(url)
        .call()
        .with_context(|| format!("GET {url}"))?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .take(512 << 20)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Probe a URL without downloading the body.
pub fn exists(url: &str) -> bool {
    agent()
        .head(url)
        .call()
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}
