use std::{fmt, io};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Usage = 64,
    Integrity = 65,
    NotFound = 66,
    NoPrebuilt = 67,
    VersionUnavailable = 68,
    ChoiceRequired = 69,
    Internal = 70,
    Unavailable = 74,
}

#[derive(Debug)]
pub struct Error(pub Kind, pub String);
pub type Result<T> = std::result::Result<T, Error>;

impl Kind {
    pub fn error(self, detail: impl ToString) -> Error {
        Error(self, detail.to_string())
    }
    fn label(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Integrity => "integrity failure",
            Self::NotFound => "not found",
            Self::NoPrebuilt => "no prebuilt executable",
            Self::VersionUnavailable => "version unavailable",
            Self::ChoiceRequired => "choice required",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bnx: {}: {}", self.0.label(), self.1)
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Kind::Internal.error(e)
    }
}

pub fn integrity(e: impl ToString) -> Error {
    Kind::Integrity.error(e)
}
