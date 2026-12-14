use std::process::Command;

#[test]
fn links_are_local_and_version_specific() {
    let lookup = |name: &str| {
        Command::new(env!("CARGO_BIN_EXE_bnx"))
            .args(["links", name])
            .env("BNX_OFFLINE", "1")
            .output()
            .unwrap()
    };
    let result = lookup("ripgrep");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let urls = String::from_utf8(result.stdout).unwrap();
    assert!(urls.contains("https://github.com/BurntSushi/ripgrep/releases/download/"));
    assert!(urls.contains("x86_64-unknown-linux-gnu.tar.gz"));
    assert!(!urls.contains(".sha256"));
    assert!(!lookup("ripgrep@0.0.0").status.success());
    assert!(!lookup("not-in-curated-index").status.success());
}

#[test]
fn worker_links_are_cached_by_crate_and_match_exact_versions() {
    let root = std::env::temp_dir().join(format!("bnx-links-{}", std::process::id()));
    let dir = root.join(".locks/links");
    std::fs::create_dir_all(&dir).unwrap();
    let url = "https://github.com/watchexec/watchexec/releases/download/v1.0.0/watchexec-x86_64-unknown-linux-gnu.tar.gz";
    let links = serde_json::json!({"watchexec-cli": {"version":"1.0.0", "targets":{
        "x86_64-unknown-linux-gnu": {"url":url, "sha256":"ab".repeat(32), "bins":{"watchexec":"bin/watchexec"}}
    }}});
    std::fs::write(dir.join("25.json"), links.to_string()).unwrap();
    let lookup = |name| {
        Command::new(env!("CARGO_BIN_EXE_bnx"))
            .args(["links", name])
            .env_remove("BNX_INDEX")
            .env("BNX_CACHE_DIR", &root)
            .env("BNX_OFFLINE", "1")
            .output()
            .unwrap()
    };
    assert_eq!(
        String::from_utf8(lookup("watchexec-cli").stdout)
            .unwrap()
            .trim(),
        url
    );
    assert!(lookup("watchexec-cli@1.0.0").status.success());
    assert!(!lookup("watchexec-cli@1.0.1").status.success());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn offline_cache_miss_does_not_download() {
    let result = Command::new(env!("CARGO_BIN_EXE_bnx"))
        .args(["ripgrep@0.0.0", "--version"])
        .env("BNX_OFFLINE", "1")
        .env("BNX_NO_BUILD", "1")
        .env(
            "BNX_CACHE_DIR",
            std::env::temp_dir().join(format!("bnx-miss-{}", std::process::id())),
        )
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("BNX_OFFLINE"));
}
