//! Select one release, one archive per target, and inspect before recording it.
use crate::{
    digests::Digests,
    github::{Assets, Client, Repo},
    store::{Decision, decision},
};
use anyhow::Result;
use bnx::{
    archive,
    listing::{self, EXTENSIONS, Target},
};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TARGETS: [&str; 8] = [
    "x86_64-unknown-linux-gnu",
    "x86_64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc",
];
pub const ARCHIVE_LIMIT: u64 = 256 << 20;

#[derive(Clone, Deserialize, Serialize)]
pub struct Candidate {
    pub name: String,
    pub version: Version,
    pub repository: String,
    pub bins: Vec<String>,
    pub yanked: bool,
    pub published: jiff::Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_checksum: Option<String>,
}

impl Candidate {
    pub fn repo(&self) -> Option<Repo> {
        if self.yanked
            || !self.version.pre.is_empty()
            || !listing::valid_name(&self.name)
            || self.bins.is_empty()
            || !self.bins.iter().all(|name| listing::valid_name(name))
            || !(self.repository.starts_with("https://") || self.repository.starts_with("http://"))
        {
            return None;
        }
        Repo::parse(&self.repository)
    }

    pub fn tags(&self) -> Vec<String> {
        let (p, v) = (&self.name, &self.version);
        vec![
            format!("{p}-v{v}"),
            format!("{p}-{v}"),
            format!("{p}/v{v}"),
            format!("{p}/{v}"),
            format!("v{v}"),
            v.to_string(),
        ]
    }
}

pub fn names(package: &Candidate, target: &str) -> impl Iterator<Item = String> {
    let v = package.version.to_string();
    std::iter::once(&package.name)
        .chain(package.bins.iter().filter(|b| *b != &package.name))
        .flat_map(move |n| {
            [
                format!("{n}-{target}-v{v}"),
                format!("{n}-{target}-{v}"),
                format!("{n}-{v}-{target}"),
                format!("{n}-v{v}-{target}"),
                format!("{n}_{target}_v{v}"),
                format!("{n}_{target}_{v}"),
                format!("{n}_{v}_{target}"),
                format!("{n}_v{v}_{target}"),
                format!("{n}-{target}"),
                format!("{n}_{target}"),
            ]
        })
        .flat_map(|base| EXTENSIONS.map(|ext| format!("{base}{ext}")))
}

#[derive(Deserialize)]
struct Manifest {
    releases: Vec<Application>,
    artifacts: BTreeMap<String, Artifact>,
}
#[derive(Deserialize)]
struct Application {
    app_name: String,
    app_version: Version,
    artifacts: Vec<String>,
}
#[derive(Deserialize)]
struct Artifact {
    kind: String,
    #[serde(default)]
    target_triples: Vec<String>,
    checksum: Option<String>,
    #[serde(default)]
    checksums: BTreeMap<String, String>,
}

pub fn accept(
    github: &Client,
    package: &Candidate,
    repo: &Repo,
    assets: &Assets,
) -> Result<Option<Decision>> {
    inspect(github, package, repo, assets, None)
}

/// Backfill narrows name-based discovery to the names derived from the newest release.
/// A matching dist manifest still controls the release as usual.
pub fn inspect(
    github: &Client,
    package: &Candidate,
    repo: &Repo,
    assets: &Assets,
    derived: Option<&BTreeMap<String, String>>,
) -> Result<Option<Decision>> {
    let manifest = if let Some(file) = assets.get("dist-manifest.json") {
        if repo.asset_tag(&file.download_url).is_none() {
            return Ok(None);
        }
        let Some(data) = github.bytes(&file.download_url, 16 << 20)? else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_slice::<Manifest>(&data) else {
            eprintln!(
                "{} {}: malformed dist-manifest.json",
                package.name, package.version
            );
            return Ok(None);
        };
        Some(parsed)
    } else {
        None
    };
    let app = manifest.as_ref().and_then(|m| {
        m.releases
            .iter()
            .find(|r| r.app_name == package.name && r.app_version == package.version)
    });
    let mut sums = Digests::new(github, assets);
    let mut accepted = decision(repo.to_string(), BTreeMap::new());
    accepted.published = Some(package.published);
    for triple in TARGETS {
        let (name, artifact) = if let (Some(manifest), Some(app)) = (&manifest, app) {
            let Some((name, artifact)) = app.artifacts.iter().find_map(|name| {
                let artifact = manifest.artifacts.get(name)?;
                (artifact.kind == "executable-zip"
                    && artifact.target_triples.iter().any(|t| t == triple)
                    && EXTENSIONS.iter().any(|ext| name.ends_with(ext)))
                .then_some((name, artifact))
            }) else {
                continue;
            };
            (name.clone(), Some(artifact))
        } else {
            let Some(name) = names(package, triple).find(|n| {
                derived.is_none_or(|names| names.get(triple) == Some(n)) && assets.contains_key(n)
            }) else {
                continue;
            };
            (name, None)
        };
        let Some(asset) = assets.get(&name) else {
            continue;
        };
        if repo.asset_tag(&asset.download_url).is_none() || asset.size > ARCHIVE_LIMIT {
            continue;
        }
        let Some(bytes) = github.bytes(&asset.download_url, ARCHIVE_LIMIT)? else {
            continue;
        };
        let sha256 = listing::sha256(&bytes);
        let inline = artifact
            .and_then(|a| a.checksums.get("sha256"))
            .map(String::as_str);
        let sidecar = artifact.and_then(|a| a.checksum.as_deref());
        if !sums.agrees(asset, &sha256, inline, sidecar)? {
            eprintln!(
                "{} {}: published digest disagrees for {name}",
                package.name, package.version
            );
            continue;
        }
        match archive::inspect(
            &name,
            &bytes,
            triple,
            &package.version.to_string(),
            &package.bins,
        ) {
            Ok(bins) => {
                accepted.release.targets.insert(
                    triple.into(),
                    Target {
                        url: asset.download_url.clone(),
                        sha256,
                        bins,
                    },
                );
                accepted.assets.insert(triple.into(), asset.stamp());
            }
            Err(e) => eprintln!(
                "{} {}: rejecting {name}: {e}",
                package.name, package.version
            ),
        }
    }
    Ok((!accepted.release.targets.is_empty()).then_some(accepted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Http;
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn release_order_and_inspection_at_http_boundary() -> Result<()> {
        let package = Candidate {
            name: "foo".into(),
            version: Version::new(1, 2, 0),
            repository: "https://github.com/Example/Tools.git/".into(),
            bins: vec!["foo".into(), "missing".into()],
            yanked: false,
            published: jiff::Timestamp::UNIX_EPOCH,
            registry_checksum: None,
        };
        let repo = package.repo().unwrap();
        let valid = TARGETS[0];
        let bad_header = TARGETS[1];
        let bad_digest = TARGETS[2];
        let asset_name = |target| format!("foo-{target}.tar.gz");
        let archive = |target: &str, magic: &[u8]| -> Result<Vec<u8>> {
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            let mut h = tar::Header::new_gnu();
            h.set_size(magic.len() as u64);
            h.set_cksum();
            tar.append_data(&mut h, format!("foo-{target}"), magic)?;
            Ok(tar.into_inner()?.finish()?)
        };
        let mut routes = BTreeMap::new();
        let mut nodes = Vec::new();
        for (target, bytes) in [
            (valid, archive(valid, b"\x7fELF")?),
            (bad_header, archive(bad_header, b"text")?),
            (bad_digest, archive(bad_digest, b"\xcf\xfa\xed\xfe")?),
        ] {
            let name = asset_name(target);
            let path = format!("/Example/Tools/releases/download/foo-v1.2.0/{name}");
            let digest = listing::sha256(&bytes);
            nodes.push(json!({"name":name,"downloadUrl":format!("https://github.com{path}"),"size":bytes.len(),"digest":format!("sha256:{digest}"),"updatedAt":"2026-01-01T00:00:00Z"}));
            routes.insert(path, bytes);
        }
        let gateway = format!("foo-{}-gateway.tar.gz", TARGETS[5]);
        nodes.push(json!({"name":gateway,"downloadUrl":format!("https://github.com/Example/Tools/releases/download/foo-v1.2.0/{gateway}"),"size":123,"digest":null,"updatedAt":"2026-01-01T00:00:00Z"}));
        let sum_path = "/Example/Tools/releases/download/foo-v1.2.0/SHA256SUMS";
        let sum_bytes = format!("{}  {}\n", "a".repeat(64), asset_name(bad_digest)).into_bytes();
        nodes.push(json!({"name":"SHA256SUMS","downloadUrl":format!("https://github.com{sum_path}"),"size":sum_bytes.len(),"digest":null,"updatedAt":"2026-01-01T00:00:00Z"}));
        routes.insert(sum_path.into(), sum_bytes);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = thread::spawn(move || -> Result<()> {
            for stream in listener.incoming().take(6) {
                let mut stream = stream?;
                let mut reader = BufReader::new(&stream);
                let mut request = String::new();
                reader.read_line(&mut request)?;
                let path = request.split_whitespace().nth(1).unwrap();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line)?;
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = value.trim().parse()?;
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body)?;
                let body = if path == "/graphql" {
                    let query: serde_json::Value = serde_json::from_slice(&body)?;
                    let query = query["query"].as_str().unwrap();
                    let release = |id| json!({"id":id,"isDraft":false,"isPrerelease":false});
                    if query.contains("repository(") {
                        assert!(query.contains("t0:release(tagName:\"foo-v1.2.0\")"));
                        json!({"data":{"r0":{"isPrivate":false,"t0":release("package-release"),"t4":release("wrong-shared-release")}}}).to_string().into_bytes()
                    } else {
                        assert!(query.contains("node(id:\"package-release\")"));
                        json!({"data":{"r0":{"releaseAssets":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":nodes}}}}).to_string().into_bytes()
                    }
                } else {
                    routes[path].clone()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )?;
                stream.write_all(&body)?;
            }
            Ok(())
        });
        let mut github = Client::new(Http::new(), "fixture".into(), format!("{base}/graphql"));
        github.downloads = Some(base);
        let mut replies = github.releases(&[(&repo, &package.tags())])?;
        let assets = replies.pop().flatten().unwrap();
        let accepted = accept(&github, &package, &repo, &assets)?.unwrap();
        assert_eq!(
            accepted
                .release
                .targets
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [valid]
        );
        assert_eq!(
            accepted.release.targets[valid].bins["foo"],
            format!("foo-{valid}")
        );
        server.join().unwrap()?;
        Ok(())
    }
}
