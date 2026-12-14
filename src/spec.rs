//! Crate spec parsing: `name`, `name@1.2.3`, `name@latest`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    /// Exact version, or None for "latest stable".
    pub version: Option<String>,
}

impl Spec {
    pub fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let (name, version) = match s.split_once('@') {
            Some((n, v)) => {
                if v.is_empty() || v == "latest" {
                    (n, None)
                } else {
                    (n, Some(v.trim_start_matches('=').to_string()))
                }
            }
            None => (s, None),
        };
        if !Self::valid_name(name) {
            return Err(format!("invalid crate name in spec {s:?}"));
        }
        if let Some(v) = version.as_deref()
            && (v.is_empty()
                || v.starts_with('.')
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.')))
        {
            return Err(format!("invalid version in spec {s:?}"));
        }
        Ok(Spec {
            name: name.to_string(),
            version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs() {
        assert_eq!(
            Spec::parse("ripgrep").unwrap(),
            Spec {
                name: "ripgrep".into(),
                version: None
            }
        );
        assert_eq!(
            Spec::parse("roger-wilco@0.1.7").unwrap(),
            Spec {
                name: "roger-wilco".into(),
                version: Some("0.1.7".into())
            }
        );
        assert_eq!(
            Spec::parse("roger-wilco@latest").unwrap(),
            Spec {
                name: "roger-wilco".into(),
                version: None
            }
        );
        assert_eq!(
            Spec::parse("x@=1.0.0").unwrap().version,
            Some("1.0.0".into())
        );
        assert!(Spec::parse("bad name!").is_err());
        assert!(Spec::parse("@1.0").is_err());
    }
}
