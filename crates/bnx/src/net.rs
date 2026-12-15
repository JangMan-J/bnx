use crate::error::{Kind, Result};
use std::time::Duration;

pub struct Net {
    agent: ureq::Agent,
    pub offline: bool,
    pub failed: bool,
}

pub enum Response {
    Missing,
    Unchanged,
    Body(Vec<u8>, Option<String>),
}

impl Net {
    pub fn new(offline: bool) -> Self {
        let agent = ureq::Agent::config_builder()
            .user_agent(concat!(
                "bnx/",
                env!("CARGO_PKG_VERSION"),
                " (github.com/JangMan-J/bnx)"
            ))
            .https_only(!cfg!(feature = "test-endpoints"))
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .build()
            .into();
        Self {
            agent,
            offline,
            failed: false,
        }
    }
    pub fn get(
        &mut self,
        url: &str,
        limit: u64,
        seconds: u64,
        etag: Option<&str>,
    ) -> Result<Response> {
        if self.offline {
            return Err(Kind::Unavailable.error(format!("offline: {url}")));
        }
        let mut req = self.agent.get(url);
        if let Some(tag) = etag {
            req = req.header("If-None-Match", tag);
        }
        let result = (|| {
            let mut response = req
                .config()
                .timeout_global(Some(Duration::from_secs(seconds)))
                .build()
                .call()
                .map_err(|e| Kind::Unavailable.error(format!("{url}: {e}")))?;
            match response.status().as_u16() {
                304 if etag.is_some() => Ok(Response::Unchanged),
                404 => Ok(Response::Missing),
                200 => {
                    let tag = response
                        .headers()
                        .get("etag")
                        .and_then(|t| t.to_str().ok())
                        .map(String::from);
                    let body = response
                        .body_mut()
                        .with_config()
                        .limit(limit)
                        .read_to_vec()
                        .map_err(|e| Kind::Unavailable.error(format!("{url}: {e}")))?;
                    Ok(Response::Body(body, tag))
                }
                code => Err(Kind::Unavailable.error(format!("{url}: HTTP {code}"))),
            }
        })();
        if result.is_err() {
            self.failed = true;
            self.offline = true;
        }
        result
    }
    pub fn download(&mut self, url: &str, limit: u64, seconds: u64) -> Result<Vec<u8>> {
        match self.get(url, limit, seconds, None)? {
            Response::Body(bytes, _) => Ok(bytes),
            _ => Err(Kind::Unavailable.error(format!("not available: {url}"))),
        }
    }
}
