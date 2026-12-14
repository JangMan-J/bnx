//! Host target-triple detection and candidate ordering.
//!
//! On Linux the libc is probed at runtime (`ldd --version`), because bnx
//! itself may be a static musl binary running on a glibc host. Musl assets
//! run on glibc systems, so musl is always a fallback candidate on Linux.

pub fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

fn linux_is_musl() -> bool {
    if cfg!(target_env = "musl") {
        return true;
    }
    std::process::Command::new("ldd")
        .arg("--version")
        .output()
        .map(|o| {
            let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&o.stderr));
            text.to_lowercase().contains("musl")
        })
        .unwrap_or(false)
}

/// Target triples to try, most preferred first.
pub fn candidates() -> Vec<String> {
    let arch = host_arch();
    match std::env::consts::OS {
        "linux" => {
            if linux_is_musl() {
                vec![format!("{arch}-unknown-linux-musl")]
            } else {
                vec![
                    format!("{arch}-unknown-linux-gnu"),
                    format!("{arch}-unknown-linux-musl"),
                ]
            }
        }
        "macos" => vec![format!("{arch}-apple-darwin")],
        "windows" => vec![format!("{arch}-pc-windows-msvc")],
        os => vec![format!("{arch}-unknown-{os}")],
    }
}

pub fn binary_ext() -> &'static str {
    if std::env::consts::OS == "windows" {
        ".exe"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_non_empty_and_host_first() {
        let c = candidates();
        assert!(!c.is_empty());
        assert!(c[0].contains(host_arch()));
    }
}
