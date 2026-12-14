//! Install a crate's binaries into the bnx cache: prebuilt via binstall
//! metadata, else `cargo install` fallback. Concurrent runs are serialized
//! with a lock file.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use fs2::FileExt;

use crate::{binstall, cache, crates_io, index};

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
    let pin = index::for_host(krate, version)?;
    if let Some(hit) = cached(krate, version, pin.as_ref()) {
        return Ok(hit);
    }
    if crates_io::offline() {
        bail!("BNX_OFFLINE: no matching cached binary for {krate}@{version}");
    }

    let lock = lock_path(krate, version);
    std::fs::create_dir_all(lock.parent().unwrap())?;
    let lock_file = std::fs::File::create(&lock)?;
    eprintln!("bnx: installing {krate} {version} ...");
    lock_file.lock_exclusive()?;
    let result = if let Some(hit) = cached(krate, version, pin.as_ref()) {
        Ok(hit)
    } else if let Some((target, archive)) = pin {
        install_indexed(krate, version, target, archive)
    } else {
        ensure_locked(krate, version, want_bin)
    };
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

fn cached(krate: &str, version: &str, pin: Option<&(String, index::Archive)>) -> Option<Outcome> {
    for target in crate::target::candidates() {
        let dir = cache::entry_dir(krate, version, &target);
        if !dir.join("bin").is_dir() {
            continue;
        }
        if let Some((wanted, archive)) = pin
            && (wanted != &target
                || std::fs::read_to_string(dir.join("archive.sha256"))
                    .ok()
                    .as_ref()
                    != Some(&archive.sha256)
                || !archive
                    .bins
                    .keys()
                    .all(|b| cache::bin_path(krate, version, &target, b).is_file()))
        {
            continue;
        }
        let bins = list_bins(&dir);
        if !bins.is_empty() {
            cache::touch(&dir);
            return Some(Outcome {
                version: version.into(),
                target,
                bins,
            });
        }
    }
    None
}

fn install_indexed(
    krate: &str,
    version: &str,
    target: String,
    archive: index::Archive,
) -> Result<Outcome> {
    // Bad pins and missing members are hard errors, not permission to try another URL.
    let bytes = crates_io::download(&archive.url)?;
    archive.verify(&bytes)?;
    let fmt = if archive.url.ends_with(".zip") {
        "zip"
    } else {
        "tgz"
    };
    let dir = cache::entry_dir(krate, version, &target);
    let stage = dir.join("staging");
    if stage.exists() {
        std::fs::remove_dir_all(&stage)?;
    }
    std::fs::create_dir_all(&stage)?;
    for (bin, path) in &archive.bins {
        extract_bin(&bytes, fmt, path, &stage, bin, true)?;
    }
    let dest = dir.join("bin");
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::rename(stage, dest)?;
    std::fs::write(dir.join("archive.sha256"), &archive.sha256)?;
    cache::touch(&dir);
    Ok(Outcome {
        version: version.into(),
        target,
        bins: archive.bins.into_keys().collect(),
    })
}

fn ensure_locked(krate: &str, version: &str, want_bin: Option<&str>) -> Result<Outcome> {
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
        verify_if_sums_available(&url, &bytes)?;
        let dest = cache::entry_dir(krate, version, &target).join("bin");
        std::fs::create_dir_all(&dest)?;
        for bin in bins {
            let cand = binstall::candidates(meta, krate, version, &target, bin)?
                .into_iter()
                .find(|c| c.url == url)
                .expect("same url for every bin");
            if let Err(e) = extract_bin(&bytes, &archive_fmt, &cand.bin_dir, &dest, bin, false) {
                last_err = Some(e.context(format!("extracting {bin} from {url}")));
                continue 'targets;
            }
        }
        return Ok(target);
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no prebuilt candidates")))
}

// Unindexed publishers may provide either a manifest or a per-asset checksum.
fn verify_if_sums_available(url: &str, bytes: &[u8]) -> Result<()> {
    if let Some((base, name)) = url.rsplit_once('/') {
        if let Ok(sums) = crates_io::download(&format!("{base}/SHA256SUMS")) {
            binstall::verify_sha256sums(name, bytes, std::str::from_utf8(&sums)?)?;
        } else if let Ok(sidecar) = crates_io::download(&format!("{url}.sha256")) {
            let hash = std::str::from_utf8(&sidecar)?
                .split_whitespace()
                .next()
                .unwrap_or("");
            if !hash.eq_ignore_ascii_case(&binstall::sha256_hex(bytes)) {
                bail!("SHA-256 mismatch for {name}");
            }
        }
    }
    Ok(())
}

fn matches_path(path: &Path, wanted: &str, exact: bool) -> bool {
    let wanted = Path::new(wanted);
    path == wanted
        || (!exact && path.file_name().is_some() && path.file_name() == wanted.file_name())
}

fn extract_bin(
    archive: &[u8],
    fmt: &str,
    bin_dir: &str,
    dest: &Path,
    bin: &str,
    exact: bool,
) -> Result<()> {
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
                if entry.header().entry_type().is_file() && matches_path(&path, bin_dir, exact) {
                    let mut outf = std::fs::File::create(&out)?;
                    std::io::copy(&mut entry, &mut outf)?;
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
                if file.is_file() && matches_path(Path::new(&name), bin_dir, exact) {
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
        extract_bin(buf.get_ref(), "zip", "roger.exe", &dir, "roger", false).unwrap();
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
        extract_bin(&bytes, "tgz", "wilco", &dir, "wilco", false).unwrap();
        assert_eq!(std::fs::read(dir.join("wilco")).unwrap(), b"#!/bin/sh\n");
        std::fs::remove_dir_all(&dir).ok();
    }
}
