use crate::{github::Client, http::Http, store::Store, sweep};
use anyhow::Result;
use flate2::{Compression, write::GzEncoder};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    thread,
};

fn dump(path: &Path) -> Result<()> {
    let mut tar = tar::Builder::new(GzEncoder::new(fs::File::create(path)?, Compression::fast()));
    for (name, contents) in [
        ("metadata.json", r#"{"timestamp":"2026-12-18T02:00:00Z"}"#),
        ("crates.csv", "id,name\n6478,ripgrep\n"),
        ("deleted_crates.csv", "id,name\n6478,trunkver\n"),
        (
            "versions.csv",
            "crate_id,created_at,num,bin_names,repository,yanked\n6478,2026-11-22 23:02:08+00,16.0.0,{rg},https://github.com/BurntSushi/ripgrep,f\n",
        ),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, name, contents.as_bytes())?;
    }
    tar.into_inner()?.finish()?;
    Ok(())
}

#[test]
fn deletion_row_id_is_not_a_crate_id() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("dump.tar.gz");
    dump(&path)?;
    let mut store = Store::open(dir.path().into())?;
    let pkg = store.package("ripgrep");
    pkg.crate_id = Some(6478);
    pkg.releases.insert(
        "16.0.0".parse()?,
        crate::store::decision(
            "BurntSushi/ripgrep".into(),
            serde_json::from_value(serde_json::json!({"x86_64-unknown-linux-gnu":{
                "url":"https://github.com/BurntSushi/ripgrep/releases/download/16.0.0/rg.zip",
                "sha256":"a".repeat(64),"bins":{"rg":"rg"}
            }}))?,
        ),
    );
    store.package("gone").crate_id = Some(42);
    store.flush()?;
    sweep::reconcile(&mut store, &Http::new(), Some(&path), false)?;
    let persisted = Store::open(dir.path().into())?;
    assert!(persisted.records().contains_key("ripgrep"));
    assert!(!persisted.packages.contains_key("gone"));
    Ok(())
}

fn weekly(status: &str, headers: &str, body: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("dump.tar.gz");
    dump(&path)?;
    let mut store = Store::open(dir.path().into())?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/graphql", listener.local_addr()?);
    let response = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let server = thread::spawn(move || -> Result<()> {
        let (mut stream, _) = listener.accept()?;
        let mut reader = BufReader::new(&stream);
        let mut length = 0;
        for line in reader.by_ref().lines() {
            let line = line?;
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse()?;
            }
        }
        reader.read_exact(&mut vec![0; length])?;
        stream.write_all(response.as_bytes())?;
        Ok(())
    });
    let http = Http::new();
    let client = Client::new(http.clone(), "fixture".into(), url);
    let result = sweep::weekly(&mut store, &http, &client, Some(&path), false);
    server.join().unwrap()?;
    assert!(
        !dir.path().join("state/sweeps.json").exists(),
        "advanced past an incomplete batch"
    );
    result
}

#[test]
fn weekly_defers_on_quota_exhaustion_without_advancing() -> Result<()> {
    weekly(
        "403 Forbidden",
        "Retry-After: 60\r\n",
        r#"{"message":"secondary rate limit"}"#,
    )?;
    weekly(
        "200 OK",
        "",
        r#"{"data":{"rateLimit":{"remaining":2,"resetAt":"2026-12-18T20:00:00Z"}}}"#,
    )?;
    weekly(
        "200 OK",
        "",
        r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#,
    )
}

#[test]
fn other_forbidden_responses_fail_with_github_diagnostics() {
    let error = weekly(
        "403 Forbidden",
        "X-RateLimit-Remaining: 420\r\nX-RateLimit-Reset: 1234\r\n",
        r#"{"message":"Resource not accessible by integration"}"#,
    )
    .unwrap_err()
    .to_string();
    for detail in [
        "403",
        "Resource not accessible by integration",
        "420",
        "1234",
    ] {
        assert!(error.contains(detail), "{error}");
    }
}
