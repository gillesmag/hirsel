#[cfg(test)]
#[path = "collect_format_tests.rs"]
mod tests;

use super::{DEFAULT_CAPACITY, Owned, Store, owned};
use std::fs;
use std::io;
use std::path::Path;

/// Older versions are rebuilt on open; newer versions are refused so mixed compilers never thrash.
pub(super) const FORMAT_VERSION: u64 = 2;
const FORMAT_FAMILY: &[u8] = b"hirsel store ";
const CAPACITY_FIELD: &[u8] = b"capacity ";

fn format_bytes(capacity: u64) -> Vec<u8> {
    let mut bytes = FORMAT_FAMILY.to_vec();
    bytes.extend_from_slice(format!("{FORMAT_VERSION}\n").as_bytes());
    bytes.extend_from_slice(CAPACITY_FIELD);
    bytes.extend_from_slice(format!("{capacity}\n").as_bytes());
    bytes
}

fn decimal(digits: &[u8]) -> Option<u64> {
    if digits.is_empty()
        || (digits.len() > 1 && digits[0] == b'0')
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

pub(super) fn format_version(held: &[u8]) -> Option<(u64, &[u8])> {
    let line = held.strip_prefix(FORMAT_FAMILY)?;
    let end = line.iter().position(|&byte| byte == b'\n')?;
    Some((decimal(&line[..end])?, &line[end + 1..]))
}

pub(super) fn parse_format(held: &[u8]) -> Option<u64> {
    let (FORMAT_VERSION, rest) = format_version(held)? else {
        return None;
    };
    decimal(rest.strip_prefix(CAPACITY_FIELD)?.strip_suffix(b"\n")?)
}

pub(super) const FORMAT_BOUND: u64 =
    (FORMAT_FAMILY.len() + 20 + 1 + CAPACITY_FIELD.len() + 20 + 1) as u64 + 1;

pub(super) fn configured_capacity() -> io::Result<u64> {
    Ok(hirsel_config_schema::user_config::load()
        .map_err(io::Error::other)?
        .and_then(|c| c.store_capacity_bytes)
        .unwrap_or(DEFAULT_CAPACITY))
}
pub fn capacity(root: &Path) -> io::Result<u64> {
    Ok(match owned(root)? {
        Owned::Claimed(capacity) => capacity,
        _ => DEFAULT_CAPACITY,
    })
}

impl Store {
    pub fn set_capacity(&self, capacity: u64) -> io::Result<()> {
        let root = self.root();
        let directory = fs::File::open(root)?;
        super::super::lock(&directory, libc::LOCK_EX)?;
        if !matches!(owned(root)?, Owned::Claimed(_)) {
            return Err(io::Error::other(format!(
                "{} is not a claimed compiler store",
                root.display()
            )));
        }
        publish_format(self, capacity)
    }
}

/// Uses rename rather than linkat because confined `check_library` workers lack `linkat`.
pub(super) fn publish_format(store: &Store, capacity: u64) -> io::Result<()> {
    let scratch = store.scratch()?;
    let staged = scratch.path().join("FORMAT");
    fs::write(&staged, format_bytes(capacity))?;
    #[cfg(test)]
    super::step()?;
    #[expect(
        clippy::disallowed_methods,
        reason = "a cache claim: a lost or torn FORMAT re-claims the store, so a reader trusts nothing it publishes after a crash"
    )]
    fs::rename(&staged, store.root().join("FORMAT"))?;
    Ok(())
}
