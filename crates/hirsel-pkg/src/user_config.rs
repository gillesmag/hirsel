//! Shared discovery and bounded decoding of Hirsel's private configuration.
use hirsel_config_schema::{Config, Limits, user_v1};
use std::fs::File;
use std::io;
use std::path::PathBuf;

fn absolute(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub fn path() -> Option<PathBuf> {
    absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .map(|base| base.join("hirsel/config.hcfg"))
}

pub fn decode(input: impl io::Read) -> Result<user_v1::Config, String> {
    let bytes = hirsel_config_schema::read_bounded(input).map_err(|e| e.to_string())?;
    user_v1::Config::read(&bytes, Limits::default()).map_err(|e| e.to_string())
}

pub fn load() -> Result<Option<user_v1::Config>, String> {
    let Some(path) = path() else { return Ok(None) };
    match File::open(&path) {
        Ok(file) => decode(file)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn cache_root() -> io::Result<PathBuf> {
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
        .map(|base| base.join("hirsel"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Hirsel's user cache needs an absolute XDG_CACHE_HOME or HOME",
            )
        })
}

/// The compiler's store. A package store has its own verification and lifecycle.
pub fn compiler_store() -> io::Result<PathBuf> {
    match std::env::var_os("HIRSEL_CACHE_DIR") {
        Some(path) if PathBuf::from(&path).is_absolute() => Ok(path.into()),
        Some(_) => Err(io::Error::other("HIRSEL_CACHE_DIR must be absolute")),
        None => Ok(cache_root()?.join("store")),
    }
}
