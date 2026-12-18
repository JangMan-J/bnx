use anyhow::{Result, ensure};
use std::{fmt, io::Read, time::Duration};
use ureq::{Agent, Body, http::Response};

pub const USER_AGENT: &str = "bnx-worker (github.com/JangMan-J/bnx)";

#[derive(Debug)]
pub struct RateLimited(pub String);

impl fmt::Display for RateLimited {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RateLimited {}

#[derive(Clone)]
pub struct Http(Agent);

impl Http {
    pub fn new() -> Self {
        Self(
            Agent::config_builder()
                .user_agent(USER_AGENT)
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_body(Some(Duration::from_secs(120)))
                .build()
                .into(),
        )
    }

    pub fn get(&self, url: &str) -> Result<Option<Body>> {
        get(self.0.get(url).call()?, url)
    }

    pub fn dump(&self, url: &str) -> Result<Option<Body>> {
        get(
            self.0
                .get(url)
                .config()
                .timeout_recv_body(Some(Duration::from_secs(8 * 60)))
                .build()
                .call()?,
            url,
        )
    }

    pub fn bytes(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        self.get(url)?.map(|b| read(b, limit)).transpose()
    }

    pub fn graphql(&self, url: &str, token: &str, query: &str) -> Result<Vec<u8>> {
        let response = self
            .0
            .post(url)
            .header("Authorization", format!("Bearer {token}"))
            .send_json(serde_json::json!({"query": query}))?;
        let status = response.status();
        if status.is_success() {
            return read(response.into_body(), 16 << 20);
        }

        let (parts, body) = response.into_parts();
        let header = |name: &str| {
            parts
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-")
        };
        let remaining = header("x-ratelimit-remaining");
        let reset = header("x-ratelimit-reset");
        let retry = header("retry-after");
        let mut bytes = Vec::new();
        body.into_reader().take(8192).read_to_end(&mut bytes)?;
        let json = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default();
        let message = json["message"]
            .as_str()
            .or_else(|| json["errors"][0]["message"].as_str())
            .unwrap_or("no GitHub error message");
        let detail = format!(
            "GitHub GraphQL returned HTTP {status}: {message:?} (remaining={remaining}, reset={reset}, retry-after={retry})"
        );
        if status == 429
            || (status == 403
                && (remaining == "0"
                    || retry != "-"
                    || message.to_ascii_lowercase().contains("rate limit")))
        {
            return Err(RateLimited(detail).into());
        }
        anyhow::bail!(detail)
    }
}

fn get(response: Response<Body>, url: &str) -> Result<Option<Body>> {
    let status = response.status();
    if status == 404 {
        return Ok(None);
    }
    ensure!(status.is_success(), "HTTP {status} from {url}");
    Ok(Some(response.into_body()))
}

fn read(body: Body, limit: u64) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    body.into_reader().take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "response exceeds {limit} bytes");
    Ok(data)
}
