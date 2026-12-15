//! One member walk for worker inspection and runner extraction. Member names
//! are identifiers, not paths to join to the output directory.
use std::collections::BTreeMap;
use std::io::{self, Cursor, Read, Write};

fn invalid(detail: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.to_string())
}

fn walk(
    name: &str,
    bytes: &[u8],
    mut visit: impl FnMut(&str, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    let mut remaining: u64 = 1 << 30;
    let mut regular = |name: &[u8], size, reader: &mut dyn Read| {
        remaining = remaining
            .checked_sub(size)
            .ok_or_else(|| invalid("archive too large"))?;
        if let Ok(path) = std::str::from_utf8(name)
            && super::safe_member(path)
        {
            visit(path, reader)?;
        }
        Ok::<_, io::Error>(())
    };
    if name.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(invalid)?;
        for i in 0..archive.len() {
            let mut member = archive.by_index(i).map_err(invalid)?;
            if member.is_file()
                && member
                    .unix_mode()
                    .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000))
            {
                let path = member.name_raw().to_vec();
                regular(&path, member.size(), &mut member)?;
            }
        }
    } else {
        let reader: Box<dyn Read + '_> = if name.ends_with(".tgz") || name.ends_with(".tar.gz") {
            Box::new(flate2::read::GzDecoder::new(bytes))
        } else if name.ends_with(".tar.xz") {
            Box::new(lzma_rust2::XzReader::new(bytes, false))
        } else if name.ends_with(".tar.zst") {
            Box::new(ruzstd::decoding::StreamingDecoder::new(bytes).map_err(invalid)?)
        } else if name.ends_with(".tar.bz2") {
            Box::new(bzip2::read::BzDecoder::new(bytes))
        } else {
            return Err(invalid("unsupported archive format"));
        };
        for entry in tar::Archive::new(reader).entries()? {
            let mut member = entry?;
            if member.header().entry_type().is_file() {
                let path = member.path_bytes().into_owned();
                regular(&path, member.size(), &mut member)?;
            }
        }
    }
    Ok(())
}

/// Extract a single exact member. The caller owns the destination and its permissions.
pub fn extract(name: &str, bytes: &[u8], wanted: &str, out: &mut impl Write) -> io::Result<()> {
    let mut found = false;
    walk(name, bytes, |path, reader| {
        if path == wanted {
            if found {
                return Err(invalid(format!("duplicate member {wanted}")));
            }
            io::copy(reader, out)?;
            found = true;
        }
        Ok(())
    })?;
    if !found {
        return Err(invalid(format!("missing or unsafe member {wanted}")));
    }
    Ok(())
}

/// Find only declared executables, without running or unpacking any program.
pub fn inspect(
    name: &str,
    bytes: &[u8],
    target: &str,
    version: &str,
    declared: &[String],
) -> io::Result<BTreeMap<String, String>> {
    let windows = target.contains("-windows-");
    let suffix = if windows { ".exe" } else { "" };
    let mut expected = BTreeMap::new();
    for bin in declared {
        for end in [
            String::new(),
            format!("-{target}"),
            format!("-{version}-{target}"),
        ] {
            expected.insert(format!("{bin}{end}{suffix}"), bin);
        }
    }
    let mut bins = BTreeMap::new();
    walk(name, bytes, |path, reader| {
        let Some(&bin) = expected.get(path.rsplit('/').next().unwrap()) else {
            return Ok(());
        };
        let mut magic = [0; 4];
        if let Err(e) = reader.read_exact(&mut magic) {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                return Ok(());
            }
            return Err(e);
        }
        let valid = if windows {
            magic.starts_with(b"MZ")
        } else if target.ends_with("-darwin") {
            matches!(
                &magic,
                b"\xcf\xfa\xed\xfe" | b"\xca\xfe\xba\xbe" | b"\xca\xfe\xba\xbf"
            )
        } else {
            &magic == b"\x7fELF"
        };
        // A completion script may have the same basename as the program.
        if valid && bins.insert(bin.clone(), path.into()).is_some() {
            return Err(invalid(format!("ambiguous member {path}")));
        }
        Ok(())
    })?;
    if bins.is_empty() {
        return Err(invalid("no declared executable"));
    }
    Ok(bins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use zip::write::SimpleFileOptions;

    #[test]
    fn exact_regular_members_in_all_formats() -> io::Result<()> {
        let mut tar = tar::Builder::new(Vec::new());
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in [("rg", "wrong"), ("./rg", "right")] {
            let mut header = tar::Header::new_gnu();
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_size(5);
            header.set_cksum();
            tar.append(&header, data.as_bytes())?;
            zip.start_file(name, SimpleFileOptions::default())?;
            zip.write_all(data.as_bytes())?;
        }
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        tar.append_link(&mut link, "link", "rg")?;
        zip.add_symlink("link", "rg", SimpleFileOptions::default())?;
        let raw = tar.into_inner()?;
        let mut gzip = Vec::new();
        flate2::read::GzEncoder::new(raw.as_slice(), flate2::Compression::fast())
            .read_to_end(&mut gzip)?;
        let mut bz = Vec::new();
        bzip2::read::BzEncoder::new(raw.as_slice(), bzip2::Compression::fast())
            .read_to_end(&mut bz)?;
        let mut xz = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(0))?;
        xz.write_all(&raw)?;
        let zstd = ruzstd::encoding::compress_to_vec(
            raw.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        for (name, data) in [
            (".tgz", gzip.clone()),
            (".tar.gz", gzip),
            (".tar.xz", xz.finish()?),
            (".tar.bz2", bz),
            (".tar.zst", zstd),
            (".zip", zip.finish()?.into_inner()),
        ] {
            let mut out = Vec::new();
            extract(name, &data, "./rg", &mut out)?;
            assert_eq!(out, b"right");
            assert!(extract(name, &data, "link", &mut out).is_err());
            assert!(
                inspect(
                    name,
                    &data,
                    "x86_64-unknown-linux-musl",
                    "1.0.0",
                    &["rg".into()]
                )
                .is_err()
            );
        }
        Ok(())
    }
}
