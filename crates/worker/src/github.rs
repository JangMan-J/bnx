//! Authenticated GraphQL metadata; public downloads use a separate, token-free request.
use crate::http::{Http, RateLimited};
use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::BTreeMap, env, fmt};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Repo {
    owner: String,
    name: String,
}

impl Repo {
    pub fn parse(url: &str) -> Option<Self> {
        let url = url.trim().trim_end_matches('/');
        let url = if let Some(host) = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
        {
            if !host.get(..11)?.eq_ignore_ascii_case("github.com/") {
                return None;
            }
            host.get(11..)?
        } else {
            url
        };
        let (owner, name) = url.split_once('/')?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        let base = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
        if !owner.is_empty()
            && owner.bytes().all(base)
            && name.bytes().any(base)
            && name.bytes().all(|b| base(b) || b == b'.')
        {
            Some(Self {
                owner: owner.to_ascii_lowercase(),
                name: name.to_ascii_lowercase(),
            })
        } else {
            None
        }
    }

    pub fn asset_tag(&self, url: &str) -> Option<String> {
        let tail = url.strip_prefix("https://github.com/")?;
        let (repo, path) = tail.split_once("/releases/download/")?;
        if Self::parse(repo).as_ref() != Some(self) {
            return None;
        }
        let (tag, _) = path.rsplit_once('/')?;
        percent_decode(tag)
    }
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

pub fn asset_name(url: &str) -> Option<String> {
    percent_decode(url.rsplit('/').next()?)
}

fn percent_decode(text: &str) -> Option<String> {
    let mut data = Vec::new();
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        data.push(if b == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            ((high << 4) | low) as u8
        } else {
            b
        });
    }
    String::from_utf8(data).ok()
}

#[derive(Clone)]
pub struct Client {
    http: Http,
    token: String,
    graphql: String,
    quota_reserve: u64,
    #[cfg(test)]
    pub downloads: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Stamp {
    pub size: u64,
    pub digest: Option<String>,
    pub updated: Timestamp,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub name: String,
    pub download_url: String,
    pub digest: Option<String>,
    pub size: u64,
    pub updated_at: Timestamp,
}

impl Asset {
    pub fn stamp(&self) -> Stamp {
        Stamp {
            size: self.size,
            digest: self.digest.clone(),
            updated: self.updated_at,
        }
    }
}

pub type Assets = BTreeMap<String, Asset>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    id: String,
    is_draft: bool,
    is_prerelease: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoReleases {
    is_private: bool,
    #[serde(flatten)]
    releases: BTreeMap<String, Option<Release>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page_info: PageInfo,
    nodes: Vec<Asset>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleasePage {
    release_assets: Page,
}

impl Client {
    pub fn from_env(http: Http) -> Result<Self> {
        let token = env::var("GH_TOKEN")
            .or_else(|_| env::var("GITHUB_TOKEN"))
            .context("set GH_TOKEN or GITHUB_TOKEN")?;
        Ok(Self::new(
            http,
            token,
            "https://api.github.com/graphql".into(),
        ))
    }

    pub fn new(http: Http, token: String, graphql: String) -> Self {
        Self {
            http,
            token,
            graphql,
            quota_reserve: 20,
            #[cfg(test)]
            downloads: None,
        }
    }

    pub fn preserve_quota(&mut self, points: u64) {
        self.quota_reserve = points;
    }

    pub fn bytes(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        ensure!(
            url.starts_with("https://github.com/"),
            "asset URL isn't a GitHub release URL: {url}"
        );
        #[cfg(test)]
        if let Some(base) = &self.downloads {
            return self.http.bytes(
                &format!(
                    "{base}/{}",
                    url.strip_prefix("https://github.com/").unwrap()
                ),
                limit,
            );
        }
        self.http.bytes(url, limit)
    }

    fn query<T: DeserializeOwned>(&self, fields: &str) -> Result<T> {
        #[derive(Deserialize)]
        struct Envelope<T> {
            data: Option<T>,
            #[serde(default)]
            errors: Vec<Value>,
        }
        let query = format!("query {{ rateLimit {{ remaining resetAt }} {fields} }}");
        let mut reply: Envelope<BTreeMap<String, Value>> =
            serde_json::from_slice(&self.http.graphql(&self.graphql, &self.token, &query)?)?;
        for error in reply.errors {
            if error["type"] == "RATE_LIMITED" {
                return Err(RateLimited(format!("GitHub GraphQL: {error}")).into());
            }
            // Missing repositories or tags are negative results, not archive rejections on transport errors.
            ensure!(
                error.get("type").and_then(Value::as_str) == Some("NOT_FOUND"),
                "GitHub GraphQL: {error}"
            );
        }
        let mut data = reply
            .data
            .take()
            .context("GitHub GraphQL returned no data")?;
        if let Some(quota) = data.remove("rateLimit") {
            let remaining = quota["remaining"]
                .as_u64()
                .context("missing GraphQL remaining quota")?;
            if remaining < self.quota_reserve {
                return Err(RateLimited(format!(
                    "GitHub GraphQL quota reserve reached ({remaining} left); resets {}",
                    quota["resetAt"]
                ))
                .into());
            }
        }
        Ok(serde_json::from_value(serde_json::to_value(data)?)?)
    }

    /// Return the first published release for each lookup, with complete asset lists.
    pub fn releases(&self, lookups: &[(&Repo, &[String])]) -> Result<Vec<Option<Assets>>> {
        let mut result = Vec::with_capacity(lookups.len());
        for batch in lookups.chunks(40) {
            let mut fields = String::new();
            for (i, (repo, tags)) in batch.iter().enumerate() {
                fields += &format!(
                    "r{i}:repository(owner:{},name:{}){{isPrivate ",
                    quote(&repo.owner),
                    quote(&repo.name)
                );
                for (j, tag) in tags.iter().enumerate() {
                    fields += &format!(
                        "t{j}:release(tagName:{}){{id isDraft isPrerelease}} ",
                        quote(tag)
                    );
                }
                fields += "} ";
            }
            let mut repos: BTreeMap<String, Option<RepoReleases>> = self.query(&fields)?;
            let ids: Vec<_> = batch
                .iter()
                .enumerate()
                .map(|(i, (_, tags))| {
                    let repo = repos.remove(&format!("r{i}"))??;
                    if repo.is_private {
                        return None;
                    }
                    let mut releases = repo.releases;
                    (0..tags.len()).find_map(|j| {
                        let release = releases.remove(&format!("t{j}"))??;
                        (!release.is_draft && !release.is_prerelease).then_some(release.id)
                    })
                })
                .collect();
            result.extend(self.assets(ids)?);
        }
        Ok(result)
    }

    /// The asset sweep already knows the tag; read the usual single page in the lookup.
    pub fn tagged_assets(&self, lookups: &[(&Repo, &str)]) -> Result<Vec<Option<Assets>>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Tagged {
            is_private: bool,
            release: Option<TaggedRelease>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct TaggedRelease {
            #[serde(flatten)]
            release: Release,
            release_assets: Page,
        }
        let mut result = Vec::with_capacity(lookups.len());
        for batch in lookups.chunks(40) {
            let fields: String = batch.iter().enumerate().map(|(i, (repo, tag))| {
                format!("r{i}:repository(owner:{},name:{}){{isPrivate release(tagName:{}){{id isDraft isPrerelease releaseAssets(first:100){{pageInfo{{hasNextPage endCursor}} nodes{{name downloadUrl digest size updatedAt}}}}}}}} ", quote(&repo.owner), quote(&repo.name), quote(tag))
            }).collect();
            let mut replies: BTreeMap<String, Option<Tagged>> = self.query(&fields)?;
            let mut pages = Vec::new();
            let mut longer = Vec::new();
            for i in 0..batch.len() {
                let release = replies
                    .remove(&format!("r{i}"))
                    .flatten()
                    .filter(|r| !r.is_private)
                    .and_then(|r| r.release)
                    .filter(|r| !r.release.is_draft && !r.release.is_prerelease);
                let assets = if let Some(r) = release {
                    if r.release_assets.page_info.has_next_page {
                        longer.push((i, Some(r.release.id)));
                        None
                    } else {
                        Some(
                            r.release_assets
                                .nodes
                                .into_iter()
                                .map(|a| (a.name.clone(), a))
                                .collect(),
                        )
                    }
                } else {
                    None
                };
                pages.push(assets);
            }
            let (indices, ids): (Vec<_>, Vec<_>) = longer.into_iter().unzip();
            for (i, assets) in indices.into_iter().zip(self.assets(ids)?) {
                pages[i] = assets;
            }
            result.extend(pages);
        }
        Ok(result)
    }

    fn assets(&self, ids: Vec<Option<String>>) -> Result<Vec<Option<Assets>>> {
        let mut result = vec![None; ids.len()];
        let mut pending: Vec<_> = ids
            .into_iter()
            .enumerate()
            .filter_map(|(i, id)| Some((i, id?, None::<String>)))
            .collect();
        while !pending.is_empty() {
            let fields: String = pending.iter().map(|(i, id, after)| {
                let after = after.as_deref().map_or_else(String::new, |s| format!(",after:{}", quote(s)));
                format!("r{i}:node(id:{}){{... on Release{{releaseAssets(first:100{after}){{pageInfo{{hasNextPage endCursor}} nodes{{name downloadUrl digest size updatedAt}}}}}}}} ", quote(id))
            }).collect();
            let mut data: BTreeMap<String, Option<ReleasePage>> = self.query(&fields)?;
            let mut more = Vec::new();
            for (i, id, prior_cursor) in pending {
                let Some(Some(ReleasePage {
                    release_assets: page,
                })) = data.remove(&format!("r{i}"))
                else {
                    result[i] = None;
                    continue;
                };
                let found = result[i].get_or_insert_with(BTreeMap::new);
                for asset in page.nodes {
                    ensure!(
                        found.insert(asset.name.clone(), asset).is_none(),
                        "duplicate GitHub asset"
                    );
                }
                if page.page_info.has_next_page {
                    let next = page
                        .page_info
                        .end_cursor
                        .context("missing release asset cursor")?;
                    ensure!(
                        prior_cursor.as_ref() != Some(&next),
                        "GitHub asset pagination did not advance"
                    );
                    more.push((i, id, Some(next)));
                }
            }
            pending = more;
        }
        Ok(result)
    }
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).expect("string serialization")
}
