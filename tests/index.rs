use std::process::Command;

#[test]
fn links_are_local_and_version_specific() {
    let root = std::env::temp_dir().join(format!("bnx-bundled-{}", std::process::id()));
    let lookup = |name: &str| {
        Command::new(env!("CARGO_BIN_EXE_bnx"))
            .args(["links", name])
            .env_remove("BNX_INDEX")
            .env("BNX_CACHE_DIR", &root)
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
    assert_eq!(String::from_utf8(lookup("rg").stdout).unwrap(), urls);
    assert!(!lookup("rg@0.0.0").status.success());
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
fn ambiguous_command_requires_a_provider_before_installing() {
    let root = std::env::temp_dir().join(format!("bnx-choice-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let index = root.join("links.json");
    let pin = serde_json::json!({"version":"1.0.0","targets":{
        "x86_64-unknown-linux-gnu":{"url":"https://example.com/test.tar.gz","sha256":"ab".repeat(32),"bins":{"grep":"grep"}}
    }});
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_bnx"))
            .args(args)
            .env("BNX_OFFLINE", "1")
            .env("BNX_INDEX", &index)
            .env("BNX_CACHE_DIR", &root)
            .output()
            .unwrap()
    };
    let mut links = serde_json::json!({"uu_grep":pin, "fastgrep":pin});
    std::fs::write(&index, links.to_string()).unwrap();
    let out = run(&["grep"]);
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("bnx fastgrep grep") && err.contains("bnx uu_grep grep"),
        "{err}"
    );
    let out = run(&["links", "grep@1.0.0"]);
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("bnx links fastgrep@1.0.0"));
    links["grep"] = pin;
    links["grep"]["targets"]["x86_64-unknown-linux-gnu"]["url"] = "exact".into();
    std::fs::write(&index, links.to_string()).unwrap();
    assert_eq!(run(&["links", "grep"]).stdout, b"exact\n");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn executable_name_selects_the_binary_and_keeps_the_first_argument() {
    let root = std::env::temp_dir().join(format!("bnx-alias-{}", std::process::id()));
    let target = format!("{}-unknown-linux-musl", std::env::consts::ARCH);
    let dir = root.join("tools/1.0.0").join(&target);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let index = root.join("links.json");
    let pin = serde_json::json!({"tools":{"version":"1.0.0","targets":{(target):{
        "url":"https://github.com/owner/tools/releases/download/v1.0.0/tools.tar.gz",
        "sha256":"ab".repeat(32), "bins":{"echo":"echo","false":"false"}
    }}}});
    std::fs::write(&index, pin.to_string()).unwrap();
    std::fs::write(dir.join("archive.sha256"), "ab".repeat(32)).unwrap();
    std::os::unix::fs::symlink("/bin/echo", dir.join("bin/echo")).unwrap();
    std::os::unix::fs::symlink("/bin/false", dir.join("bin/false")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bnx"))
        .args(["echo@1.0.0", "false", "argument"])
        .env("BNX_CACHE_DIR", &root)
        .env("BNX_INDEX", &index)
        .env("BNX_OFFLINE", "1")
        .output()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"false argument\n");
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
