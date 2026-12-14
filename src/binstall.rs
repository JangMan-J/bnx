//! Minimal cargo-binstall metadata support: read `[package.metadata.binstall]`
//! from the published manifest and render asset URLs / in-archive paths.
//!
//! Supported template variables: { name } { version } { repo } { target }
//! { archive-format } { bin } { binary-ext } { target-family }.

use anyhow::{Context, Result, bail};

const DEFAULT_PKG_URL: &str =
    "{ repo }/releases/download/{ version }/{ name }-{ version }-{ target }.{ archive-format }";
const DEFAULT_BIN_DIR: &str = "{ name }-{ version }-{ target }/{ bin }{ binary-ext }";

#[derive(Debug, Clone)]
pub struct PkgMeta {
    pub repo: Option<String>,
    pub pkg_url: Option<String>,
    pub pkg_fmt: Option<String>,
    pub bin_dir: Option<String>,
    pub overrides: Vec<(String, Override)>,
}

#[derive(Debug, Clone, Default)]
pub struct Override {
    pub pkg_url: Option<String>,
    pub pkg_fmt: Option<String>,
    pub bin_dir: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Rendered {
    pub url: String,
    pub fmt: String,
    pub bin_dir: String,
}

pub fn parse(manifest: &toml::Value) -> PkgMeta {
    let repo = manifest
        .get("package")
        .and_then(|p| p.get("repository"))
        .and_then(|r| r.as_str())
        .map(str::to_string);
    let meta = manifest
        .get("package")
        .and_then(|p| p.get("metadata"))
        .and_then(|m| m.get("bininstall").or_else(|| m.get("binstall")));

    let get = |key: &str| {
        meta.and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };

    let mut overrides = Vec::new();
    if let Some(table) = meta
        .and_then(|m| m.get("overrides"))
        .and_then(|o| o.as_table())
    {
        for (triple, ov) in table {
            overrides.push((
                triple.clone(),
                Override {
                    pkg_url: ov
                        .get("pkg-url")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    pkg_fmt: ov
                        .get("pkg-fmt")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    bin_dir: ov
                        .get("bin-dir")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                },
            ));
        }
    }

    PkgMeta {
        repo,
        pkg_url: get("pkg-url"),
        pkg_fmt: get("pkg-fmt"),
        bin_dir: get("bin-dir"),
        overrides,
    }
}

fn fmt_to_archive(fmt: &str) -> &str {
    match fmt {
        "tgz" => "tar.gz",
        "txz" => "tar.xz",
        "tbz2" => "tar.bz2",
        "tzst" => "tar.zst",
        "zip" => "zip",
        "bin" => "bin",
        other => other,
    }
}

fn infer_fmt(url: &str) -> Option<&'static str> {
    for (ext, fmt) in [
        (".tar.gz", "tgz"),
        (".tgz", "tgz"),
        (".tar.xz", "txz"),
        (".tar.bz2", "tbz2"),
        (".tar.zst", "tzst"),
        (".zip", "zip"),
    ] {
        if url.ends_with(ext) {
            return Some(fmt);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn render(
    template: &str,
    name: &str,
    version: &str,
    repo: &str,
    target: &str,
    archive_format: &str,
    bin: &str,
) -> String {
    let target_family = if target.contains("windows") {
        "windows"
    } else {
        "unix"
    };
    let binary_ext = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    template
        .replace("{ name }", name)
        .replace("{name}", name)
        .replace("{ version }", version)
        .replace("{version}", version)
        .replace("{ repo }", repo)
        .replace("{repo}", repo)
        .replace("{ target }", target)
        .replace("{target}", target)
        .replace("{ archive-format }", archive_format)
        .replace("{archive-format}", archive_format)
        .replace("{ bin }", bin)
        .replace("{bin}", bin)
        .replace("{ binary-ext }", binary_ext)
        .replace("{binary-ext}", binary_ext)
        .replace("{ target-family }", target_family)
        .replace("{target-family}", target_family)
}

/// Render candidate download URLs for one target triple and tag.
/// Candidates are returned in preference order; the caller probes each.
pub fn candidates(
    meta: &PkgMeta,
    name: &str,
    version: &str,
    target: &str,
    bin: &str,
) -> Result<Vec<Rendered>> {
    let repo = meta
        .repo
        .clone()
        .with_context(|| format!("crate {name} has no repository URL"))?;

    let ov = meta
        .overrides
        .iter()
        .find(|(t, _)| t == target)
        .map(|(_, o)| o);
    let pkg_url = ov
        .and_then(|o| o.pkg_url.clone())
        .or_else(|| meta.pkg_url.clone())
        .unwrap_or_else(|| DEFAULT_PKG_URL.to_string());
    let bin_dir = ov
        .and_then(|o| o.bin_dir.clone())
        .or_else(|| meta.bin_dir.clone())
        .unwrap_or_else(|| DEFAULT_BIN_DIR.to_string());

    let mut out = Vec::new();
    for tag in [format!("v{version}"), version.to_string()] {
        // pkg-fmt: override > base > infer from URL > tgz
        let fmt = ov
            .and_then(|o| o.pkg_fmt.clone())
            .or_else(|| meta.pkg_fmt.clone());
        let probe = render(
            &pkg_url,
            name,
            &tag,
            &repo,
            target,
            fmt.as_deref().map(fmt_to_archive).unwrap_or("tar.gz"),
            bin,
        );
        let fmt = fmt
            .or_else(|| infer_fmt(&probe).map(str::to_string))
            .unwrap_or_else(|| "tgz".into());
        let archive = fmt_to_archive(&fmt);
        let url = render(&pkg_url, name, &tag, &repo, target, archive, bin);
        let bin_path = render(&bin_dir, name, &tag, &repo, target, archive, bin);
        out.push(Rendered {
            url,
            fmt,
            bin_dir: bin_path,
        });
    }
    Ok(out)
}

/// Candidate bin names for a crate: explicit arg, else the crate's own name.
pub fn known_bins(manifest: &toml::Value, name: &str) -> Vec<String> {
    let mut bins = Vec::new();
    if let Some(array) = manifest.get("bin").and_then(|b| b.as_array()) {
        for b in array {
            if let Some(n) = b.get("name").and_then(|n| n.as_str()) {
                bins.push(n.to_string());
            }
        }
    }
    if bins.is_empty() {
        // No [[bin]] sections: cargo's implicit src/main.rs binary is the crate name.
        bins.push(name.to_string());
    }
    bins
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn verify_sha256sums(asset_name: &str, bytes: &[u8], sums: &str) -> Result<()> {
    for line in sums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(file)) = (parts.next(), parts.next()) else {
            continue;
        };
        if file.trim_start_matches('*') == asset_name {
            let actual = sha256_hex(bytes);
            if actual == hash {
                return Ok(());
            }
            bail!("SHA-256 mismatch for {asset_name} (expected {hash}, got {actual})");
        }
    }
    bail!("no SHA256SUMS entry for {asset_name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roger_manifest() -> toml::Value {
        toml::from_str(
            r#"
[package]
name = "roger-wilco"
repository = "https://github.com/JangMan-J/roger-wilco"

[package.metadata.binstall]
pkg-fmt = "tgz"
bin-dir = "{ bin }{ binary-ext }"

[package.metadata.binstall.overrides.x86_64-pc-windows-msvc]
pkg-fmt = "zip"

[[bin]]
name = "roger"

[[bin]]
name = "wilco"
"#,
        )
        .unwrap()
    }

    #[test]
    fn renders_roger_wilco_urls() {
        let manifest = roger_manifest();
        let meta = parse(&manifest);
        let c = candidates(
            &meta,
            "roger-wilco",
            "0.1.7",
            "x86_64-unknown-linux-gnu",
            "roger",
        )
        .unwrap();
        assert_eq!(
            c[0].url,
            "https://github.com/JangMan-J/roger-wilco/releases/download/v0.1.7/roger-wilco-v0.1.7-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(c[0].fmt, "tgz");
        assert_eq!(c[0].bin_dir, "roger");
        assert!(c[1].url.contains("/download/0.1.7/"));
    }

    #[test]
    fn windows_override_zip() {
        let manifest = roger_manifest();
        let meta = parse(&manifest);
        let c = candidates(
            &meta,
            "roger-wilco",
            "0.1.7",
            "x86_64-pc-windows-msvc",
            "wilco",
        )
        .unwrap();
        assert!(c[0].url.ends_with(".zip"));
        assert_eq!(c[0].bin_dir, "wilco.exe");
    }

    #[test]
    fn default_templates() {
        let manifest: toml::Value =
            toml::from_str("[package]\nname = \"x\"\nrepository = \"https://github.com/a/x\"\n")
                .unwrap();
        let meta = parse(&manifest);
        let c = candidates(&meta, "x", "1.0.0", "aarch64-apple-darwin", "x").unwrap();
        assert_eq!(
            c[0].url,
            "https://github.com/a/x/releases/download/v1.0.0/x-v1.0.0-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(c[0].bin_dir, "x-v1.0.0-aarch64-apple-darwin/x");
    }

    #[test]
    fn bins_from_manifest() {
        assert_eq!(
            known_bins(&roger_manifest(), "roger-wilco"),
            vec!["roger", "wilco"]
        );
        let m: toml::Value = toml::from_str("[package]\nname = \"ripgrep\"\n").unwrap();
        assert_eq!(known_bins(&m, "ripgrep"), vec!["ripgrep"]);
    }

    #[test]
    fn verifies_sums() {
        let bytes = b"hello";
        let sums = format!("{}  roger-wilco-v1-x.tar.gz\n", sha256_hex(bytes));
        verify_sha256sums("roger-wilco-v1-x.tar.gz", bytes, &sums).unwrap();
        assert!(verify_sha256sums("other.tar.gz", bytes, &sums).is_err());
        assert!(verify_sha256sums("roger-wilco-v1-x.tar.gz", b"tampered", &sums).is_err());
    }
}
