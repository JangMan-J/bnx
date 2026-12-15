use crate::{
    error::{Kind, Result},
    resolve::{Cache, Entry, Match},
};
use bnx::listing::{canonical, valid_digest, valid_name, valid_triple};
use jiff::Timestamp;
use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

pub fn root() -> Result<PathBuf> {
    fn var(name: &str) -> Option<PathBuf> {
        env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
    if let Some(path) = var("BNX_CACHE_DIR") {
        return Ok(path);
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|p| p.join(".cache")))
    };
    Ok(base
        .ok_or_else(|| Kind::Internal.error("no cache directory"))?
        .join("bnx"))
}

impl Entry {
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join(&self.package)
            .join(self.version.to_string())
            .join(&self.triple)
    }
    pub fn lock(&self, root: &Path) -> io::Result<File> {
        let locks = root.join(".locks");
        fs::create_dir_all(&locks)?;
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(locks.join(format!(
                "{}-{}-{}.lock",
                self.package, self.version, self.triple
            )))
    }
}

pub fn executable(dir: &Path, exe: &str) -> PathBuf {
    dir.join("bin")
        .join(format!("{exe}{}", env::consts::EXE_SUFFIX))
}
fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}
fn marker(dir: &Path) -> io::Result<Option<String>> {
    let path = dir.join("archive.sha256");
    if !regular(&path) || !dir.join("bin").symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Ok(None);
    }
    let bytes = fs::read(path)?;
    Ok(String::from_utf8(bytes).ok().filter(|d| valid_digest(d)))
}

pub fn valid(dir: &Path, m: &Match) -> io::Result<bool> {
    let Some(hash) = marker(dir)? else {
        return Ok(false);
    };
    Ok(match &m.archive {
        Some(target) => {
            hash == target.sha256 && target.bins.keys().all(|b| regular(&executable(dir, b)))
        }
        None => regular(&executable(dir, &m.exe)),
    })
}

fn children(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::read_dir(path) {
        Ok(rd) => rd.collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e),
    }
}
fn name(item: &fs::DirEntry) -> String {
    item.file_name().into_string().unwrap_or_default()
}

pub fn view(root: &Path) -> Result<Cache> {
    let mut entries = Cache::new();
    for p in children(root)? {
        let package = name(&p);
        if !valid_name(&package) || !p.file_type()?.is_dir() {
            continue;
        }
        for v in children(&p.path())? {
            let Ok(version) = name(&v).parse::<semver::Version>() else {
                continue;
            };
            if !v.file_type()?.is_dir() {
                continue;
            }
            for t in children(&v.path())? {
                let triple = name(&t);
                if !valid_triple(&triple)
                    || !t.file_type()?.is_dir()
                    || marker(&t.path())?.is_none()
                {
                    continue;
                }
                let mut bins = BTreeSet::new();
                for b in children(&t.path().join("bin"))? {
                    if let Some(bin) = name(&b).strip_suffix(env::consts::EXE_SUFFIX)
                        && valid_name(bin)
                        && b.file_type()?.is_file()
                    {
                        bins.insert(bin.to_string());
                    }
                }
                if !bins.is_empty() {
                    entries.insert(
                        Entry {
                            package: package.clone(),
                            version: version.clone(),
                            triple,
                        },
                        bins,
                    );
                }
            }
        }
    }
    Ok(entries)
}

pub fn list(root: &Path) -> Result<()> {
    for (entry, bins) in view(root)? {
        let dir = entry.dir(root);
        let used = fs::metadata(dir.join("used-at"))
            .or_else(|_| fs::metadata(&dir))?
            .modified()?;
        let time = Timestamp::try_from(used).map_err(|e| Kind::Internal.error(e))?;
        println!(
            "{} {} {} {} {} {}",
            entry.package,
            entry.version,
            entry.triple,
            bins.into_iter().collect::<Vec<_>>().join(","),
            time.strftime("%F"),
            dir.join("bin").display()
        );
    }
    Ok(())
}

pub fn clean(root: &Path, names: &[String]) -> Result<()> {
    if !names.is_empty() {
        for (entry, bins) in view(root)? {
            if names
                .iter()
                .any(|n| canonical(n) == canonical(&entry.package) || bins.contains(n))
            {
                let lock = entry.lock(root)?;
                let path = entry.dir(root);
                match lock.try_lock() {
                    Ok(()) => fs::remove_dir_all(path)?,
                    Err(fs::TryLockError::WouldBlock) => {
                        eprintln!("skipping locked entry {}", path.display())
                    }
                    Err(fs::TryLockError::Error(e)) => return Err(e.into()),
                }
            }
        }
        return Ok(());
    }
    if !root.try_exists()? {
        return Ok(());
    }
    let path = root.canonicalize()?;
    if path.parent().is_none()
        || env::current_dir()?.starts_with(&path)
        || env::var_os("HOME").is_some_and(|h| path == Path::new(&h))
    {
        return Err(Kind::Internal.error("unsafe cache directory"));
    }
    // A cold fetch can hold the lock before its target or staging directory exists.
    let mut busy = Vec::new();
    let mut locks = Vec::new();
    for item in children(&root.join(".locks"))? {
        if !item.file_type()?.is_file() || !name(&item).ends_with(".lock") {
            continue;
        }
        let lock = File::options().read(true).write(true).open(item.path())?;
        match lock.try_lock() {
            Ok(()) => locks.push(lock),
            Err(fs::TryLockError::WouldBlock) => {
                eprintln!("skipping locked entry {}", name(&item));
                busy.push(name(&item));
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    prune(root, "", &busy)?;
    Ok(())
}

fn prune(dir: &Path, prefix: &str, busy: &[String]) -> io::Result<()> {
    for item in children(dir)? {
        let name = name(&item);
        let key = format!("{prefix}{name}");
        if !busy.is_empty()
            && (name == ".locks"
                || name.starts_with(".staging-")
                || busy.contains(&format!("{key}.lock")))
        {
            continue;
        }
        if !item.file_type()?.is_dir() {
            fs::remove_file(item.path())?;
        } else if busy.iter().any(|lock| lock.starts_with(&format!("{key}-"))) {
            prune(&item.path(), &format!("{key}-"), busy)?;
        } else {
            fs::remove_dir_all(item.path())?;
        }
    }
    Ok(())
}
