use crate::{
    error::{Kind, Result, integrity},
    net::{Net, Response},
    resolve::{Catalog, Request},
};
use bnx::listing::{self, History, Records, Snapshot, canonical, shard};
use jiff::Timestamp;
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::Path,
};

const BASE: &str = "https://raw.githubusercontent.com/JangMan-J/bnx/automation/backfill";
const PACKAGE: &str = "https://github.com/JangMan-J/bnx/releases/download/listing/listing.json.xz";

fn url(path: &str) -> String {
    #[cfg(feature = "test-endpoints")]
    if let Ok(base) = std::env::var("BNX_TEST_LISTING_URL") {
        return format!("{}/{path}", base.trim_end_matches('/'));
    }
    if path == "listing.json.xz" {
        PACKAGE.into()
    } else {
        format!("{BASE}/{path}")
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn etag(path: &Path) -> Option<String> {
    if path.is_file() {
        fs::read_to_string(path.with_extension("json.etag")).ok()
    } else {
        None
    }
}
fn replace(path: &Path, data: &[u8], tag: Option<String>) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let sidecar = path.with_extension("json.etag");
    fs::write(&temp, data)?;
    let _ = fs::remove_file(&sidecar);
    fs::rename(&temp, path)?;
    if let Some(tag) = tag {
        let _ = fs::write(sidecar, tag);
    }
    Ok(())
}
fn unpack(bytes: &[u8]) -> Result<(Snapshot, Vec<u8>)> {
    const MAX: u64 = 128 << 20;
    let mut raw = Vec::new();
    lzma_rust2::XzReader::new(bytes, false)
        .take(MAX + 1)
        .read_to_end(&mut raw)
        .map_err(integrity)?;
    if raw.len() as u64 > MAX {
        return Err(integrity("listing package too large"));
    }
    Ok((listing::snapshot(&raw).map_err(integrity)?, raw))
}

pub fn update(dir: &Path, net: &mut Net, silent: bool) -> Result<Snapshot> {
    let path = dir.join("listing.json");
    let (action, copy) = match net.get(
        &url("listing.json.xz"),
        16 << 20,
        30,
        etag(&path).as_deref(),
    )? {
        Response::Missing => return Err(Kind::Unavailable.error("listing package not found")),
        Response::Unchanged => (
            "already current",
            listing::snapshot(&fs::read(path)?).map_err(integrity)?,
        ),
        Response::Body(bytes, tag) => {
            let (copy, raw) = unpack(&bytes)?;
            replace(&path, &raw, tag)?;
            ("updated", copy)
        }
    };
    if !silent {
        println!(
            "listing {action}: {} packages, taken {}",
            copy.records.len(),
            copy.taken
        );
    }
    Ok(copy)
}

fn local(dir: &Path, net: &mut Net) -> Result<Snapshot> {
    let copy = match read(&dir.join("listing.json"))? {
        Some(bytes) => Some(listing::snapshot(&bytes).map_err(integrity)?),
        None if !net.offline => update(dir, net, true).ok(),
        None => None,
    };
    let packaged = unpack(include_bytes!("../listing.json.xz"))?.0;
    Ok(copy
        .filter(|d| d.taken >= packaged.taken)
        .unwrap_or(packaged))
}

// Refresh only when a cached answer cannot settle the miss. Network failure
// disables subsequent network operations, but does not discard local answers.
fn lookup<T: Default>(
    dir: &Path,
    net: &mut Net,
    key: &str,
    parse: impl Fn(&[u8]) -> std::result::Result<T, String>,
    usable: impl Fn(&T, &Path) -> bool,
) -> Result<T> {
    let path = dir.join(key);
    let cached = read(&path)?
        .map(|bytes| parse(&bytes).map_err(integrity))
        .transpose()?;
    if net.offline || cached.as_ref().is_some_and(|c| usable(c, &path)) {
        return Ok(cached.unwrap_or_default());
    }
    match net.get(&url(key), 2 << 20, 5, etag(&path).as_deref()) {
        Err(_) => Ok(cached.unwrap_or_default()),
        Ok(Response::Missing) => {
            if cached.is_some() {
                fs::remove_file(path)?;
            }
            Ok(T::default())
        }
        Ok(Response::Unchanged) => {
            fs::File::open(path)?.set_modified(std::time::SystemTime::now())?;
            Ok(cached.unwrap_or_default())
        }
        Ok(Response::Body(bytes, tag)) => {
            let value = parse(&bytes).map_err(integrity)?;
            replace(&path, &bytes, tag)?;
            Ok(value)
        }
    }
}

fn shards(dir: &Path, net: &mut Net, q: &Request, taken: Timestamp) -> Result<Records> {
    let mut records = Records::new();
    for key in BTreeSet::from([shard(&q.name), shard(&canonical(&q.name))]) {
        let mut file = lookup(
            dir,
            net,
            &format!("links/{key}.json"),
            |b| listing::records(b, false),
            |_, path| {
                fs::metadata(path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| Timestamp::try_from(t).ok())
                    .is_some_and(|t| t > taken)
            },
        )?;
        file.retain(|p, r| q.knows(p, r));
        records.extend(file);
    }
    Ok(records)
}

pub fn load(dir: &Path, net: &mut Net, q: &Request, custom: Option<&str>) -> Result<Catalog> {
    let mut data = Catalog::default();
    if let Some(source) = custom {
        let bytes = if listing::secure_url(source) {
            net.download(source, 128 << 20, 5)?
        } else if source.contains("://") {
            return Err(Kind::Usage.error("source URL must use https"));
        } else {
            fs::read(source).map_err(|e| Kind::Unavailable.error(format!("{source}: {e}")))?
        };
        data.records = listing::records(&bytes, true).map_err(integrity)?;
        data.records.retain(|p, r| q.knows(p, r));
        return Ok(data);
    }
    let copy = local(dir, net)?;
    data.records = copy.records;
    data.records.retain(|p, r| q.knows(p, r));
    let unknown = data.records.is_empty();
    if unknown {
        data.records = shards(dir, net, q, copy.taken)?;
    }
    let Some(pin) = &q.pin else {
        return Ok(data);
    };
    if data.records.values().any(|r| r.version == *pin) {
        return Ok(data);
    }
    for package in data.records.keys() {
        let history = lookup(
            dir,
            net,
            &format!("history/{package}.json"),
            |b| listing::history(package, b),
            |h: &History, _| h.contains_key(pin),
        )?;
        data.histories.insert(package.clone(), history);
    }
    if !unknown && !data.histories.values().any(|h| h.contains_key(pin)) {
        data.records.extend(shards(dir, net, q, copy.taken)?);
    }
    Ok(data)
}
