//! Internal interface shared by the runner and listing worker.
#[doc(hidden)]
pub mod archive;
#[doc(hidden)]
pub mod listing;

// Member names are compared literally; in particular, published archives have `./` prefixes.
fn safe_member(path: &str) -> bool {
    !path.starts_with('/')
        && !path.contains(['\\', ':', '\0'])
        && !path.split('/').any(|part| part == "..")
        && !matches!(path.rsplit('/').next(), Some("" | "."))
}
