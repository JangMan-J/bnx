use crate::{
    cache,
    error::{Kind, Result, integrity},
    net::Net,
    resolve::Match,
};
use bnx::{archive, listing::sha256};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn ensure(root: &Path, net: &mut Net, m: &Match) -> Result<PathBuf> {
    let dir = m.entry.dir(root);
    if cache::valid(&dir, m)? {
        return Ok(dir);
    }
    let Some(target) = &m.archive else {
        return Err(Kind::Unavailable.error("entry no longer cached"));
    };
    let lock = m.entry.lock(root)?;
    lock.lock()?;
    if cache::valid(&dir, m)? {
        return Ok(dir);
    }
    let bytes = net.download(&target.url, 256 << 20, 120)?;
    if sha256(&bytes) != target.sha256 {
        return Err(integrity(format!("SHA-256 mismatch for {}", target.url)));
    }
    let version = dir.parent().unwrap();
    let stage = version.join(format!(".staging-{}", std::process::id()));
    if stage.try_exists()? {
        fs::remove_dir_all(&stage)?;
    }
    fs::create_dir_all(stage.join("bin"))?;
    for (exe, member) in &target.bins {
        let mut file = File::create_new(cache::executable(&stage, exe))?;
        archive::extract(&target.url, &bytes, member, &mut file).map_err(|e| match e.kind() {
            io::ErrorKind::StorageFull
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::WriteZero => e.into(),
            _ => integrity(e),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all()?;
    }
    sync_dir(&stage.join("bin"))?;
    let marker = stage.join("archive.sha256");
    let mut digest = File::create_new(&marker)?;
    io::Write::write_all(&mut digest, target.sha256.as_bytes())?;
    digest.sync_all()?;
    drop(digest);
    sync_dir(&stage)?;
    if dir.try_exists()? {
        fs::remove_dir_all(&dir)?;
    }
    fs::rename(stage, &dir)?;
    sync_dir(version)?;
    Ok(dir)
}
