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
