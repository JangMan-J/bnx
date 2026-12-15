//! Per-crate decisions on the data branch, and the runner files derived from them.
use anyhow::{Context, Result, ensure};
use bnx::listing::{self, History, Record, Records, Release, Snapshot, Targets};
use jiff::Timestamp;
use semver::Version;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize, Serialize)]
pub struct Package {
    // The legacy import didn't have registry ids. The dump fills these in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crate_id: Option<u64>,
    pub releases: BTreeMap<Version, Decision>,
}

#[derive(Deserialize, Serialize)]
pub struct Decision {
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yank_observed_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, crate::github::Stamp>,
    #[serde(flatten)]
    pub release: Release,
}

impl Package {
    pub fn newest(&self) -> Option<(&Version, &Decision)> {
        self.releases
            .iter()
            .rev()
            .find(|(_, d)| !d.release.yanked && !d.release.targets.is_empty())
    }

    fn record(&self) -> Option<Record> {
        let (version, decision) = self.newest()?;
        Some(Record {
            version: version.clone(),
            targets: decision.release.targets.clone(),
        })
    }

    fn history(&self) -> History {
        let newest = self.newest().map(|(v, _)| v);
        self.releases
            .iter()
            .filter(|(v, d)| Some(*v) != newest && !d.release.targets.is_empty())
            .map(|(v, d)| (v.clone(), d.release.clone()))
            .collect()
    }
}

pub struct Store {
    pub data: PathBuf,
    pub packages: BTreeMap<String, Package>,
    dirty: BTreeSet<String>,
}

impl Store {
    pub fn open(data: PathBuf) -> Result<Self> {
        let mut packages = BTreeMap::new();
        for prefix in entries(&data.join("store"))? {
            for path in entries(&prefix)? {
                let Some(name) = stem(&path) else { continue };
                ensure!(listing::valid_name(name), "invalid stored crate: {name}");
                ensure!(
                    path == package_file(&data, name),
                    "misplaced store file: {}",
                    path.display()
                );
                packages.insert(name.to_owned(), read(&path)?);
            }
        }
        Ok(Self {
            data,
            packages,
            dirty: BTreeSet::new(),
        })
    }

    pub fn package(&mut self, name: &str) -> &mut Package {
        self.dirty.insert(name.to_owned());
        self.packages.entry(name.to_owned()).or_default()
    }

    pub fn remove(&mut self, name: &str) {
        self.dirty.insert(name.to_owned());
        self.packages.remove(name);
    }

    pub fn import(&mut self, input: &Path) -> Result<usize> {
        #[derive(Deserialize)]
        struct Progress {
            pending: BTreeMap<String, (Spec, Record)>,
        }
        #[derive(Deserialize)]
        struct Spec {
            repo: String,
        }
        let Progress { pending } = read(input)?;
        let records = pending
            .iter()
            .map(|(n, (_, r))| (n.clone(), r.clone()))
            .collect();
        listing::validate(&records, false).map_err(anyhow::Error::msg)?;
        let len = pending.len();
        for (name, (spec, record)) in pending {
            self.package(&name)
                .releases
                .entry(record.version)
                .or_insert_with(|| decision(spec.repo, record.targets));
        }
        Ok(len)
    }

    pub fn records(&self) -> Records {
        self.packages
            .iter()
            .filter_map(|(p, pkg)| Some((p.clone(), pkg.record()?)))
            .collect()
    }

    pub fn flush(&mut self) -> Result<()> {
        let records = self.records();
        listing::validate(&records, false).map_err(anyhow::Error::msg)?;
        let mut shards = vec![BTreeMap::new(); 256];
        for (name, record) in &records {
            for key in listing::shards(name, record) {
                shards[usize::from_str_radix(&key, 16)?].insert(name, record);
            }
        }
        for (i, shard) in shards.into_iter().enumerate() {
            save_bounded(
                &self.data.join(format!("links/{i:02x}.json")),
                &shard,
                2 << 20,
            )?;
        }
        for name in &self.dirty {
            let history = self.data.join("history").join(format!("{name}.json"));
            let path = package_file(&self.data, name);
            if let Some(pkg) = self.packages.get(name) {
                save(&path, pkg)?;
                let earlier = pkg.history();
                if earlier.is_empty() {
                    remove(&history)?;
                } else {
                    save_bounded(&history, &earlier, 2 << 20)?;
                }
            } else {
                remove(&path)?;
                remove(&history)?;
            }
        }
        self.dirty.clear();
        Ok(())
    }

    pub fn snapshot(&self, at: Timestamp, output: &Path) -> Result<usize> {
        let snapshot = Snapshot {
            taken: at,
            records: self.records(),
        };
        listing::validate(&snapshot.records, false).map_err(anyhow::Error::msg)?;
        let mut encoder =
            lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(6))?;
        serde_json::to_writer(&mut encoder, &snapshot)?;
        let compressed = encoder.finish()?;
        ensure!(
            compressed.len() <= 16 << 20,
            "listing package exceeds runner limit"
        );
        replace(output, &compressed)?;
        Ok(snapshot.records.len())
    }
}

pub fn decision(repository: String, targets: Targets) -> Decision {
    Decision {
        repository,
        published: None,
        yank_observed_at: None,
        assets: BTreeMap::new(),
        release: Release {
            yanked: false,
            targets,
        },
    }
}

fn package_file(data: &Path, name: &str) -> PathBuf {
    let prefix: String = listing::canonical(name).chars().take(2).collect();
    data.join("store").join(prefix).join(format!("{name}.json"))
}

fn stem(path: &Path) -> Option<&str> {
    (path.extension()?.to_str()? == "json").then_some(path.file_stem()?.to_str()?)
}

fn entries(path: &Path) -> Result<Vec<PathBuf>> {
    match fs::read_dir(path) {
        Ok(dir) => Ok(dir
            .map(|e| e.map(|e| e.path()))
            .collect::<io::Result<_>>()?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

pub fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let result = || -> Result<T> {
        Ok(serde_json::from_reader(io::BufReader::new(
            fs::File::open(path)?,
        ))?)
    };
    result().with_context(|| format!("reading {}", path.display()))
}

pub fn optional<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    if path.try_exists()? {
        read(path)
    } else {
        Ok(T::default())
    }
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    save_bounded(path, value, usize::MAX)
}

fn save_bounded<T: Serialize>(path: &Path, value: &T, limit: usize) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    ensure!(
        bytes.len() <= limit,
        "{} exceeds {limit} bytes",
        path.display()
    );
    replace(path, &bytes)
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

pub fn append_lines<T: Serialize>(path: &Path, entries: &[T]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut bytes = if path.try_exists()? {
        fs::read(path)?
    } else {
        Vec::new()
    };
    for entry in entries {
        serde_json::to_writer(&mut bytes, entry)?;
        bytes.push(b'\n');
    }
    replace(path, &bytes)
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    if fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let result = || -> io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    };
    if let Err(e) = result() {
        let _ = fs::remove_file(tmp);
        return Err(e).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bnx::listing::{Target, shard};

    #[test]
    fn regenerate_after_yank_unyank_replay_and_delete() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path().into())?;
        let names = |exe: &str| {
            BTreeMap::from([(
                "x86_64-unknown-linux-musl".into(),
                Target {
                    url: "https://github.com/me/tool/releases/download/v1.0.0/tool.tar.gz".into(),
                    sha256: "a".repeat(64),
                    bins: BTreeMap::from([(exe.into(), format!("./{exe}"))]),
                },
            )])
        };
        let name = "Tool_Legacy";
        let early = Version::new(1, 0, 0);
        let late = Version::new(2, 0, 0);
        let pkg = store.package(name);
        pkg.releases
            .insert(early.clone(), decision("me/tool".into(), names("old")));
        pkg.releases
            .insert(late.clone(), decision("me/tool".into(), names("new")));
        store.flush()?;
        let links = |key| -> Result<Records> {
            read(&dir.path().join(format!("links/{}.json", shard(key))))
        };
        let history =
            || -> Result<History> { read(&dir.path().join(format!("history/{name}.json"))) };
        assert_eq!(links("tool-legacy")?[name].version, late);
        assert_eq!(links("new")?[name].version, late);
        assert!(history()?.contains_key(&early));
        for _ in 0..2 {
            let mut store = Store::open(dir.path().into())?;
            store
                .package(name)
                .releases
                .get_mut(&late)
                .unwrap()
                .release
                .yanked = true;
            store.flush()?;
            assert!(!links("new")?.contains_key(name));
            assert_eq!(links("old")?[name].version, early);
            assert!(history()?[&late].yanked);
        }
        let mut store = Store::open(dir.path().into())?;
        store
            .package(name)
            .releases
            .get_mut(&late)
            .unwrap()
            .release
            .yanked = false;
        store.flush()?;
        assert_eq!(links("new")?[name].version, late);
        store.remove(name);
        store.flush()?;
        assert!(!links("tool-legacy")?.contains_key(name));
        assert!(history().is_err());
        assert!(!package_file(dir.path(), name).exists());
        Ok(())
    }
}
