//! Crate error and result types.

use std::fmt;
use std::io;

/// Result type used across the `pp` crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned by `pp` configuration, cache, and scanning operations.
#[derive(Debug)]
pub enum Error {
    /// Underlying filesystem or I/O failure.
    Io(io::Error),
    /// Could not resolve an XDG cache directory from the environment.
    CacheDirUnavailable,
    /// Cache file exists but has an invalid header, version, or payload.
    InvalidCache(String),
    /// Failure serializing or validating the `rkyv` cache archive.
    Archive(rkyv::rancor::Error),
}

impl Error {
    /// Whether this error represents a closed stdout pipe (`EPIPE`).
    #[must_use]
    pub fn is_broken_pipe(&self) -> bool {
        matches!(self, Self::Io(err) if err.kind() == io::ErrorKind::BrokenPipe)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => err.fmt(f),
            Self::CacheDirUnavailable => f.write_str("Could not determine cache directory"),
            Self::InvalidCache(msg) => f.write_str(msg),
            Self::Archive(err) => write!(f, "cache archive error: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Archive(err) => Some(err),
            Self::CacheDirUnavailable | Self::InvalidCache(_) => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<rkyv::rancor::Error> for Error {
    fn from(err: rkyv::rancor::Error) -> Self {
        Self::Archive(err)
    }
}
