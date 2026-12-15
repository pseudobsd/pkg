//! pseudobsd-pkg: build and read FreeBSD pkg(8)-format package files.
//!
//! The format subset is specified in psshd `docs/records/package-tool-147.md`
//! (147.1). This crate is written from that description, not from pkg(8) source.

pub mod archive;
pub mod create;
pub mod db;
pub mod install;
pub mod manifest;
pub mod remove;

use std::fmt;

/// ABI string of a FreeBSD package built by default (the FreeBSD test host runs 14.x).
pub const DEFAULT_ABI: &str = "FreeBSD:14:amd64";
/// ABI string of a PS5 (PseudoBSD) package (psshd #147 Decision 6).
pub const PS5_ABI: &str = "PseudoBSD:1:amd64";

/// The one error type of the library: a message, optionally wrapping an I/O error.
#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error(format!("I/O error: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Shorthand for building an `Err(Error(..))`.
pub(crate) fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error(msg.into()))
}

impl From<std::str::Utf8Error> for Error {
    fn from(e: std::str::Utf8Error) -> Self {
        Error(format!("invalid UTF-8 in archive header: {e}"))
    }
}
