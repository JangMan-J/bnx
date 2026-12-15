//! The runner's own libc need not be the host's libc.
fn linux_is_musl() -> bool {
    std::process::Command::new("ldd")
        .arg("--version")
        .output()
        .map(|o| {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&o.stderr));
            text.to_lowercase().contains("musl")
        })
        .unwrap_or(cfg!(target_env = "musl"))
}

pub fn candidates() -> Vec<String> {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "linux" if linux_is_musl() => vec![format!("{arch}-unknown-linux-musl")],
        "linux" => vec![
            format!("{arch}-unknown-linux-gnu"),
            format!("{arch}-unknown-linux-musl"),
        ],
        "macos" => vec![format!("{arch}-apple-darwin")],
        "windows" => vec![format!("{arch}-pc-windows-msvc")],
        os => vec![format!("{arch}-unknown-{os}")],
    }
}
