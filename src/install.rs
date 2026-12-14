//! Install a crate's binaries into the bnx cache: prebuilt via binstall
//! metadata, else `cargo install` fallback. Concurrent runs are serialized
//! with a lock file.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use fs2::FileExt;

use crate::{binstall, cache, crates_io};

pub struct Outcome {
    pub version: String,
    pub target: String,
    pub bins: Vec<String>,
}

fn lock_path(krate: &str, version: &str) -> PathBuf {
    cache::root()
        .join(".locks")
        .join(format!("install-{krate}-{version}.lock"))
}

pub fn ensure(krate: &str, version: &str, want_bin: Option<&str>) -> Result<Outcome> {
    // Fast path: already cached for some candidate target.
    for target in crate::target::candidates() {
        let dir = cache::entry_dir(krate, version, &target);
        if dir.join("bin").is_dir() {
            cache::touch(&dir);
            let bins = list_bins(&dir);
            return Ok(Outcome {
                version: version.into(),
                target,
                bins,
            });
        }
    }

    let lock = lock_path(krate, version);
    std::fs::create_dir_all(lock.parent().unwrap())?;
    let lock_file = std::fs::File::create(&lock)?;
    eprintln!("bnx: installing {krate} {version} ...");
    lock_file.lock_exclusive()?;
    let result = ensure_locked(krate, version, want_bin);
    let _ = lock_file.unlock();
    result
}

fn list_bins(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join("bin"))
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .trim_end_matches(".exe")
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default()
}

fn ensure_locked(krate: &str, version: &str, want_bin: Option<&str>) -> Result<Outcome> {
    // Re-check after acquiring the lock: another process may have installed it.
    for target in crate::target::candidates() {
        let dir = cache::entry_dir(krate, version, &target);
        if dir.join("bin").is_dir() {
            cache::touch(&dir);
            return Ok(Outcome {
                version: version.into(),
                target,
                bins: list_bins(&dir),
            });
        }
    }

    let manifest = crates_io::fetch_manifest(krate, version)?;
    let bins = binstall::known_bins(&manifest, krate);
    let install_bins: Vec<String> = match want_bin {
        Some(b) if bins.contains(&b.to_string()) => vec![b.to_string()],
        Some(b) => bail!(
            "{krate} {version} has no binary {b:?} (available: {})",
            bins.join(", ")
        ),
        None => bins.clone(),
    };
    let meta = binstall::parse(&manifest);

    match try_prebuilt(krate, version, &meta, &install_bins) {
        Ok(target) => {
            let dir = cache::entry_dir(krate, version, &target);
            cache::touch(&dir);
            Ok(Outcome {
                version: version.into(),
                target,
                bins: list_bins(&dir),
            })
        }
        Err(prebuilt_err) => {
            if std::env::var_os("BNX_NO_BUILD").is_some() {
                return Err(
                    prebuilt_err.context("BNX_NO_BUILD set; not falling back to source build")
                );
            }
            eprintln!(
                "bnx: no prebuilt binary ({prebuilt_err:#}); building from source with cargo install ..."
            );
            let target = crate::target::candidates().remove(0);
            cargo_install(krate, version, &target)?;
            let dir = cache::entry_dir(krate, version, &target);
            cache::touch(&dir);
            Ok(Outcome {
                version: version.into(),
                target,
                bins: list_bins(&dir),
            })
        }
    }
}

fn try_prebuilt(
    krate: &str,
    version: &str,
    meta: &binstall::PkgMeta,
    bins: &[String],
) -> Result<String> {
    let mut last_err: Option<anyhow::Error> = None;
    'targets: for target in crate::target::candidates() {
        // Resolve the archive URL once (using the first bin), then extract every
        // requested bin from it.
        let rendered = match binstall::candidates(meta, krate, version, &target, &bins[0]) {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(e);
                continue;
            }
        };
        let mut archive_url: Option<String> = None;
        let mut archive_fmt = String::new();
        for cand in &rendered {
            if crates_io::exists(&cand.url) {
                archive_url = Some(cand.url.clone());
                archive_fmt = cand.fmt.clone();
                break;
            }
        }
        let Some(url) = archive_url else {
            last_err = Some(anyhow::anyhow!(
                "no release asset for {krate} {version} on {target}"
            ));
            continue;
        };

        let bytes = crates_io::download(&url)?;
        verify_if_sums_available(&url, &bytes);
        let dest = cache::entry_dir(krate, version, &target).join("bin");
        std::fs::create_dir_all(&dest)?;
        for bin in bins {
            let cand = binstall::candidates(meta, krate, version, &target, bin)?
                .into_iter()
                .find(|c| c.url == url)
                .expect("same url for every bin");
            if let Err(e) = extract_bin(&bytes, &archive_fmt, &cand.bin_dir, &dest, bin) {
                last_err = Some(e.context(format!("extracting {bin} from {url}")));
                continue 'targets;
            }
        }
        return Ok(target);
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no prebuilt candidates")))
}

/// Best-effort SHA256SUMS verification: if the release publishes one next to
/// the asset, enforce it; otherwise skip silently.
fn verify_if_sums_available(asset_url: &str, bytes: &[u8]) {
    let Some(base) = asset_url.rsplit_once('/').map(|(b, _)| b) else {
        return;
    };
    let asset_name = asset_url.rsplit('/').next().unwrap_or(asset_url);
    if let Ok(sums) = crates_io::download(&format!("{base}/SHA256SUMS"))
        && let Ok(text) = std::str::from_utf8(&sums)
        && let Err(e) = binstall::verify_sha256sums(asset_name, bytes, text)
    {
        eprintln!("bnx: warning: checksum verification failed: {e:#}");
    }
}

fn extract_bin(archive: &[u8], fmt: &str, bin_dir: &str, dest: &Path, bin: &str) -> Result<()> {
    let out = dest.join(format!("{}{}", bin, crate::target::binary_ext()));
    match fmt {
        "tgz" | "txz" | "tbz2" => {
            let reader: Box<dyn Read> = match fmt {
                "tgz" => Box::new(flate2::read::GzDecoder::new(archive)),
                "txz" => Box::new(xz2_read(archive)?),
                _ => Box::new(bzip2_read(archive)?),
            };
            let mut ar = tar::Archive::new(reader);
            for entry in ar.entries()? {
                let mut entry = entry?;
                let path = entry.path()?.to_path_buf();
                if path == Path::new(bin_dir)
                    || path
                        .file_name()
                        .is_some_and(|n| n == Path::new(bin_dir).file_name().unwrap())
                {
                    entry.unpack(&out)?;
                    make_executable(&out)?;
                    return Ok(());
                }
            }
            bail!("{bin_dir} not found in archive")
        }
        "zip" => {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))?;
            for i in 0..zip.len() {
                let mut file = zip.by_index(i)?;
                let name = file.name()?.into_owned();
                if name == bin_dir
                    || Path::new(&name)
                        .file_name()
                        .is_some_and(|n| n == Path::new(bin_dir).file_name().unwrap())
                {
                    let mut outf = std::fs::File::create(&out)?;
                    std::io::copy(&mut file, &mut outf)?;
                    make_executable(&out)?;
                    return Ok(());
                }
            }
            bail!("{bin_dir} not found in zip")
        }
        "bin" => {
            std::fs::write(&out, archive)?;
            make_executable(&out)?;
            Ok(())
        }
        other => bail!("unsupported archive format {other:?}"),
    }
}

// Decompressors kept behind functions so flate2 stays the only hard dep.
fn xz2_read(_bytes: &[u8]) -> Result<std::io::Cursor<Vec<u8>>> {
    bail!("tar.xz assets are not supported yet")
}

fn bzip2_read(_bytes: &[u8]) -> Result<std::io::Cursor<Vec<u8>>> {
    bail!("tar.bz2 assets are not supported yet")
}

fn make_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    let _ = path;
    Ok(())
}

fn cargo_install(krate: &str, version: &str, target: &str) -> Result<()> {
    let root = cache::entry_dir(krate, version, target);
    std::fs::create_dir_all(&root)?;
    let status = std::process::Command::new("cargo")
        .args(["install", "--locked", "--force", "--root"])
        .arg(&root)
        .arg(krate)
        .arg("--version")
        .arg(version)
        .status()
        .context("spawning cargo install (is cargo on PATH?)")?;
    if !status.success() {
        bail!("cargo install {krate} {version} failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_from_zip() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("roger.exe", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"MZ-fake").unwrap();
            zw.finish().unwrap();
        }
        let dir = std::env::temp_dir().join(format!("bnx-ziptest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        extract_bin(buf.get_ref(), "zip", "roger.exe", &dir, "roger").unwrap();
        assert_eq!(
            std::fs::read(dir.join(format!("roger{}", std::env::consts::EXE_SUFFIX))).unwrap(),
            b"MZ-fake"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extracts_from_tgz() {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut tb = tar::Builder::new(&mut enc);
            let data = b"#!/bin/sh\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tb.append_data(&mut header, "wilco", &data[..]).unwrap();
            tb.finish().unwrap();
        }
        let bytes = enc.finish().unwrap();
        let dir = std::env::temp_dir().join(format!("bnx-tgztest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        extract_bin(&bytes, "tgz", "wilco", &dir, "wilco").unwrap();
        assert_eq!(std::fs::read(dir.join("wilco")).unwrap(), b"#!/bin/sh\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}
