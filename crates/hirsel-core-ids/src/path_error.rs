//! An I/O failure on a path the request named, reported with that path.
use std::{
    fmt, io,
    path::{Path, PathBuf},
};

/// The failed path and its OS error. The wrapping `io::Error` keeps the
/// error's kind, and the OS error stays reachable as the source.
#[derive(Debug)]
pub struct PathError {
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.source)
    }
}

impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Name `path` in an I/O error on it: `.map_err(path_error::at(path))`.
pub fn at(path: &Path) -> impl FnOnce(io::Error) -> io::Error + '_ {
    move |source| {
        io::Error::new(
            source.kind(),
            PathError {
                path: path.to_owned(),
                source,
            },
        )
    }
}
