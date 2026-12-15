//! Resolution sees neither argv nor I/O. A cache-only match has no download target.
use bnx::listing::{History, Record, Records, Target, canonical};
use semver::Version;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct Request {
    pub name: String,
    pub executable: Option<String>,
    pub pin: Option<Version>,
}

#[derive(Default)]
pub struct Catalog {
    pub records: Records,
    pub histories: BTreeMap<String, History>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    pub package: String,
    pub version: Version,
    pub triple: String,
}

pub type Cache = BTreeMap<Entry, BTreeSet<String>>;

#[derive(Debug)]
pub struct Match {
    pub entry: Entry,
    pub exe: String,
    pub archive: Option<Target>,
}

#[derive(Debug)]
pub enum Miss {
    Nothing,
    Platform(String, Vec<String>),
    Version {
        package: String,
        newest: Version,
        yanked: bool,
    },
    Executable(String),
}

impl Request {
    pub fn knows(&self, package: &str, record: &Record) -> bool {
        canonical(package) == canonical(&self.name)
            || self.executable.is_none()
                && record
                    .targets
                    .values()
                    .any(|t| t.bins.contains_key(&self.name))
    }

    fn select(&self, package: &str, bins: impl Iterator<Item = String>) -> Vec<String> {
        let same = canonical(package) == canonical(&self.name);
        let mut bins: Vec<_> = bins.collect();
        if let Some(exe) = &self.executable {
            bins.retain(|b| same && b == exe);
        } else if !same || bins.contains(&self.name) {
            bins.retain(|b| b == &self.name);
        }
        bins
    }
}

/// The source keeps only records the request knows, before host or version filtering.
pub fn resolve(
    req: &Request,
    data: &Catalog,
    cache: &Cache,
    hosts: &[String],
) -> Result<Vec<Match>, Miss> {
    let mut matches = vec![];
    let mut miss = Miss::Nothing;
    let mut listed = BTreeSet::new();
    for (package, record) in &data.records {
        let version = req.pin.as_ref().unwrap_or(&record.version);
        let targets = if version == &record.version {
            &record.targets
        } else {
            let old = data.histories.get(package).and_then(|h| h.get(version));
            let Some(release) = old.filter(|r| !r.yanked) else {
                if matches!(miss, Miss::Nothing) {
                    miss = Miss::Version {
                        package: package.clone(),
                        newest: record.version.clone(),
                        yanked: old.is_some(),
                    };
                }
                continue;
            };
            &release.targets
        };
        listed.insert(canonical(package));
        let mut available = Vec::new();
        for (triple, target) in targets {
            if !req.select(package, target.bins.keys().cloned()).is_empty() {
                available.push(triple.clone());
            }
        }
        let Some(triple) = hosts.iter().find(|h| available.contains(h)) else {
            miss = if available.is_empty() {
                Miss::Executable(package.clone())
            } else {
                Miss::Platform(package.clone(), available)
            };
            continue;
        };
        let target = &targets[triple];
        for exe in req.select(package, target.bins.keys().cloned()) {
            matches.push(Match {
                entry: Entry {
                    package: package.clone(),
                    version: version.clone(),
                    triple: triple.clone(),
                },
                exe,
                archive: Some(target.clone()),
            });
        }
    }
    // A known listed release cannot be shadowed by an old digest on disk.
    if req.pin.is_some() || data.records.is_empty() {
        let mut best = BTreeMap::new();
        for (entry, bins) in cache {
            let key = canonical(&entry.package);
            if listed.contains(&key) || req.pin.as_ref().is_some_and(|pin| pin != &entry.version) {
                continue;
            }
            let Some(rank) = hosts.iter().position(|t| t == &entry.triple) else {
                continue;
            };
            let names = req.select(&entry.package, bins.iter().cloned());
            if names.is_empty() {
                continue;
            }
            let priority = (&entry.version, std::cmp::Reverse(rank));
            if best.get(&key).is_none_or(|(prior, _, _)| priority > *prior) {
                best.insert(key, (priority, entry, names));
            }
        }
        for (_, entry, names) in best.into_values() {
            for exe in names {
                matches.push(Match {
                    entry: entry.clone(),
                    exe,
                    archive: None,
                });
            }
        }
    }
    matches.sort_by(|a, b| (&a.entry.package, &a.exe).cmp(&(&b.entry.package, &b.exe)));
    if matches.is_empty() {
        Err(miss)
    } else {
        Ok(matches)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bnx::listing::Release;
    #[test]
    fn provider_and_pin_order() {
        let mut data = Catalog::default();
        let mut cache = Cache::new();
        for (pkg, bins, hosts) in [
            ("ripgrep", "rg", "lw"),
            ("fastgrep", "grep", "lw"),
            ("uu_grep", "grep", "w"),
            ("dora", "dora", "l"),
            ("dora-cli", "dora", "l"),
            ("skim", "sk", "l"),
            ("rskim", "skim", "l"),
            ("roger-wilco", "roger wilco", "l"),
        ] {
            let targets = hosts
                .chars()
                .map(|h| {
                    (
                        h.to_string(),
                        Target {
                            url: String::new(),
                            sha256: String::new(),
                            bins: bins.split(' ').map(|b| (b.into(), b.into())).collect(),
                        },
                    )
                })
                .collect();
            data.records.insert(
                pkg.into(),
                Record {
                    version: Version::new(2, 0, 0),
                    targets,
                },
            );
        }
        let old = Version::new(1, 0, 0);
        let targets = data.records["fastgrep"].targets.clone();
        data.histories.insert(
            "fastgrep".into(),
            BTreeMap::from([
                (
                    old.clone(),
                    Release {
                        yanked: false,
                        targets: targets.clone(),
                    },
                ),
                (
                    Version::new(0, 0, 1),
                    Release {
                        yanked: true,
                        targets,
                    },
                ),
            ]),
        );
        cache.insert(
            Entry {
                package: "solo".into(),
                version: old,
                triple: "l".into(),
            },
            BTreeSet::from(["solo".into()]),
        );
        let run = |name: &str, exe: Option<&str>, host: &str, pin: Option<Version>| {
            let q = Request {
                name: name.into(),
                executable: exe.map(String::from),
                pin,
            };
            let mut local = Catalog {
                records: data.records.clone(),
                histories: data.histories.clone(),
            };
            local.records.retain(|p, r| q.knows(p, r));
            resolve(&q, &local, &cache, &[host.into()]).map(|v| {
                v.iter()
                    .map(|m| format!("{}:{}", m.entry.package, m.exe))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        };
        for (name, host, want) in [
            ("rg", "l", "ripgrep:rg"),
            ("grep", "l", "fastgrep:grep"),
            ("grep", "w", "fastgrep:grep uu_grep:grep"),
            ("UU_Grep", "w", "uu_grep:grep"),
            ("dora", "l", "dora:dora dora-cli:dora"),
            ("skim", "l", "rskim:skim skim:sk"),
            ("roger-wilco", "l", "roger-wilco:roger roger-wilco:wilco"),
            ("solo", "l", "solo:solo"),
        ] {
            assert_eq!(run(name, None, host, None).unwrap(), want);
        }
        assert_eq!(
            run("roger-wilco", Some("roger"), "l", None).unwrap(),
            "roger-wilco:roger"
        );
        assert_eq!(
            run("grep", None, "w", Some(Version::new(1, 0, 0))).unwrap(),
            "fastgrep:grep"
        );
        assert_eq!(
            run("rg", None, "l", Some(Version::new(2, 0, 0))).unwrap(),
            "ripgrep:rg"
        );
        assert_eq!(
            run("solo", None, "l", Some(Version::new(1, 0, 0))).unwrap(),
            "solo:solo"
        );
        assert!(matches!(
            run("grep", None, "w", Some(Version::new(0, 0, 1))),
            Err(Miss::Version { yanked: true, .. })
        ));
    }
}
