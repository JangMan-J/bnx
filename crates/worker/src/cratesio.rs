use crate::{accept::Candidate, http::Http};
use anyhow::{Result, ensure};
use bnx::listing::valid_name;
use jiff::Timestamp;
use semver::Version;
use serde::Deserialize;
use std::{
    thread,
    time::{Duration, Instant},
};

pub struct Client {
    http: Http,
    base: String,
    next: Option<Instant>,
}

impl Client {
    pub fn new(http: Http, base: String) -> Self {
        Self {
            http,
            base,
            next: None,
        }
    }

    pub fn version(&mut self, name: &str, version: &Version) -> Result<Option<Candidate>> {
        #[derive(Deserialize)]
        struct Reply {
            version: Row,
        }
        #[derive(Deserialize)]
        struct Row {
            #[serde(rename = "crate")]
            name: String,
            num: Version,
            repository: Option<String>,
            bin_names: Option<Vec<String>>,
            yanked: bool,
            created_at: Timestamp,
        }
        ensure!(valid_name(name), "invalid crates.io name");
        if let Some(next) = self.next {
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        self.next = Some(Instant::now() + Duration::from_secs(1));
        let url = format!("{}/{name}/{version}", self.base);
        let Some(body) = self.http.bytes(&url, 2 << 20)? else {
            return Ok(None);
        };
        let Row {
            name: actual,
            num,
            repository,
            bin_names,
            yanked,
            created_at,
        } = serde_json::from_slice::<Reply>(&body)?.version;
        ensure!(
            actual == name && num == *version,
            "crates.io response names a different release"
        );
        Ok(Some(Candidate {
            name: actual,
            version: num,
            repository: repository.unwrap_or_default(),
            bins: bin_names.unwrap_or_default(),
            yanked,
            published: created_at,
            registry_checksum: None,
        }))
    }
}
