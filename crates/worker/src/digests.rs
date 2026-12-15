use crate::github::{Asset, Assets, Client};
use anyhow::Result;
use bnx::listing::valid_digest;
use std::collections::BTreeMap;

pub struct Digests<'a> {
    github: &'a Client,
    assets: &'a Assets,
    sums: BTreeMap<String, Option<String>>,
}

impl<'a> Digests<'a> {
    pub fn new(github: &'a Client, assets: &'a Assets) -> Self {
        Self {
            github,
            assets,
            sums: BTreeMap::new(),
        }
    }

    pub fn agrees(
        &mut self,
        asset: &Asset,
        actual: &str,
        inline: Option<&str>,
        sidecar: Option<&str>,
    ) -> Result<bool> {
        if let Some(published) = &asset.digest
            && !published
                .strip_prefix("sha256:")
                .is_some_and(|hash| hash.eq_ignore_ascii_case(actual))
        {
            return Ok(false);
        }
        if inline.is_some_and(|sum| !sum.eq_ignore_ascii_case(actual)) {
            return Ok(false);
        }
        let name = asset.name.to_ascii_lowercase();
        for file in self.assets.values() {
            let key = file.name.to_ascii_lowercase();
            let direct = sidecar == Some(file.name.as_str())
                || key.strip_prefix(&name).is_some_and(|ext| {
                    matches!(
                        ext,
                        ".sha256" | ".sha256sum" | ".sha256.txt" | ".sha256sum.txt"
                    )
                });
            if !direct
                && !matches!(
                    key.as_str(),
                    "sha256sums"
                        | "sha256sums.txt"
                        | "sha256sum"
                        | "sha256sum.txt"
                        | "sha256.sum"
                        | "sha256.txt"
                        | "checksums"
                        | "checksums.txt"
                        | "checksums.sha256"
                )
            {
                continue;
            }
            if !self.sums.contains_key(&key) {
                let text = self
                    .github
                    .bytes(&file.download_url, 4 << 20)?
                    .and_then(|data| String::from_utf8(data).ok());
                self.sums.insert(key.clone(), text);
            }
            let Some(text) = &self.sums[&key] else {
                return Ok(false);
            };
            if !check_lines(text, &asset.name, actual, direct) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn check_lines(text: &str, asset: &str, actual: &str, direct: bool) -> bool {
    let mut seen = false;
    for line in text.lines().map(str::trim) {
        let (hash, path) = match line
            .strip_prefix("SHA256 (")
            .and_then(|s| s.rsplit_once(") = "))
        {
            Some((path, hash)) => (hash.trim(), Some(path)),
            None => match line.split_once(char::is_whitespace) {
                Some((hash, path)) => (hash, Some(path.trim_start().trim_start_matches('*'))),
                None => (line, None),
            },
        };
        if path.is_some_and(|p| p.rsplit('/').next() == Some(asset))
            || direct && path.is_none() && valid_digest(&hash.to_ascii_lowercase())
        {
            seen = true;
            if !hash.eq_ignore_ascii_case(actual) {
                return false;
            }
        }
    }
    seen || !direct
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_matching_checksums_agree() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        assert!(check_lines(
            &format!("SHA256 (other) = {b}\n{a}  *./tool.zip\nSHA256 (tool.zip) = {a}"),
            "tool.zip",
            &a,
            false
        ));
        assert!(!check_lines(
            &format!("{a} tool.zip\n{b} tool.zip"),
            "tool.zip",
            &a,
            false
        ));
        assert!(check_lines(&a.to_ascii_uppercase(), "tool.zip", &a, true));
        assert!(!check_lines(
            &format!("{a} another.zip"),
            "tool.zip",
            &a,
            true
        ));
        assert!(check_lines(
            &format!("{b} another.zip"),
            "tool.zip",
            &a,
            false
        ));
    }
}
