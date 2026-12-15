//! Consume the dump as a tar stream. Only registry metadata tables reach the worker.
use crate::{accept::Candidate, http::Http};
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use jiff::Timestamp;
use semver::Version;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

#[derive(Default)]
pub struct Catalog {
    pub at: Option<Timestamp>,
    pub ids: BTreeMap<String, u64>,
    pub deleted: BTreeSet<u64>,
    pub versions: BTreeMap<String, BTreeMap<Version, Candidate>>,
}

#[derive(Deserialize)]
struct Meta {
    timestamp: Timestamp,
}
#[derive(Deserialize)]
struct Crate {
    id: u64,
    name: String,
}
#[derive(Deserialize)]
struct Deleted {
    id: u64,
}
#[derive(Deserialize)]
struct Release {
    crate_id: u64,
    created_at: String,
    num: Version,
    bin_names: Option<String>,
    repository: Option<String>,
    tar_sha256: Option<String>,
    yanked: String,
}

pub fn load(
    http: &Http,
    path: Option<&Path>,
    select: impl Fn(&str) -> bool,
    all_versions: bool,
) -> Result<Catalog> {
    if let Some(path) = path {
        return scan(
            BufReader::new(File::open(path).with_context(|| path.display().to_string())?),
            select,
            all_versions,
        );
    }
    let body = http
        .dump("https://static.crates.io/db-dump.tar.gz")?
        .context("crates.io database dump not found")?;
    scan(body.into_reader(), select, all_versions)
}

fn scan(stream: impl Read, select: impl Fn(&str) -> bool, all_versions: bool) -> Result<Catalog> {
    let mut archive = tar::Archive::new(GzDecoder::new(stream));
    let mut result = Catalog::default();
    let mut keys = BTreeMap::new();
    let mut tables = BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?;
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        match file {
            "metadata.json" => {
                ensure!(tables.insert("metadata"), "duplicate dump metadata");
                result.at = Some(serde_json::from_reader::<_, Meta>(&mut entry)?.timestamp);
            }
            "crates.csv" => {
                ensure!(tables.insert("crates"), "duplicate crates.csv");
                for row in csv::Reader::from_reader(&mut entry).deserialize::<Crate>() {
                    let Crate { id, name } = row?;
                    if select(&name) {
                        result.ids.insert(name.clone(), id);
                        keys.insert(id, name);
                    }
                }
            }
            "deleted_crates.csv" => {
                ensure!(tables.insert("deleted"), "duplicate deleted_crates.csv");
                for row in csv::Reader::from_reader(&mut entry).deserialize::<Deleted>() {
                    result.deleted.insert(row?.id);
                }
            }
            "versions.csv" => {
                ensure!(
                    tables.contains("crates") && tables.insert("versions"),
                    "expected crates.csv before versions.csv"
                );
                for row in csv::Reader::from_reader(&mut entry).deserialize::<Release>() {
                    let row = row?;
                    let Some(name) = keys.get(&row.crate_id) else {
                        continue;
                    };
                    let yanked = match row.yanked.as_str() {
                        "t" => true,
                        "f" => false,
                        _ => anyhow::bail!("invalid yank value in dump"),
                    };
                    let bins = row.bin_names.as_deref().map(bin_names).unwrap_or_default();
                    if !all_versions
                        && (yanked
                            || bins.is_empty()
                            || !row.num.pre.is_empty()
                            || row.repository.is_none())
                    {
                        continue;
                    }
                    let published = row.created_at.replace(' ', "T");
                    let version = Candidate {
                        name: name.to_owned(),
                        version: row.num,
                        repository: row.repository.unwrap_or_default(),
                        bins,
                        yanked,
                        registry_checksum: row
                            .tar_sha256
                            .as_deref()
                            .and_then(|s| s.strip_prefix("\\x"))
                            .filter(|s| bnx::listing::valid_digest(s))
                            .map(str::to_owned),
                        published: published
                            .parse()
                            .with_context(|| format!("invalid dump date {published}"))?,
                    };
                    result
                        .versions
                        .entry(name.to_owned())
                        .or_default()
                        .insert(version.version.clone(), version);
                }
            }
            _ => continue,
        }
        if tables.len() == 4 {
            break;
        }
    }
    ensure!(
        tables.len() == 4,
        "incomplete crates.io dump: read {tables:?}"
    );
    Ok(result)
}

/// PostgreSQL CSV embeds an array literal. Quoted or escaped commas belong to one name.
fn bin_names(value: &str) -> Vec<String> {
    let Some(value) = value.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return vec![];
    };
    let mut quoted = false;
    let mut item = String::new();
    let mut bins = Vec::new();
    let add = |bins: &mut Vec<String>, item: &mut String| {
        if bnx::listing::valid_name(item) && item != "NULL" {
            bins.push(std::mem::take(item));
        }
        item.clear();
    };
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => {
                if let Some(c) = chars.next() {
                    item.push(c);
                }
            }
            ',' if !quoted => add(&mut bins, &mut item),
            c => item.push(c),
        }
    }
    if !quoted {
        add(&mut bins, &mut item);
    }
    bins
}
