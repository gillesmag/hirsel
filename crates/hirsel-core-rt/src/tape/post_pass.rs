//! Build options for deriving the CoreIR positions used by a tape.
//!
//! The payload starts with one flag byte (bits 0 through 6 as documented on
//! [`Options`], bit 7 reserved) and one coverage tag (0 off, 1 on). An enabled
//! scope carries a package count, then pairs of length-prefixed UTF-8 strings
//! (name, version), in strictly increasing [`PackageId`] order. Counts and
//! string lengths use canonical unsigned LEB128.

use super::format::{Corrupt, Cursor, put_varint};
use hirsel_core_ids::PackageId;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    /// Bit 0: the launcher alone enters the executable.
    pub closed_executable: bool,
    /// Bit 1: foreign grants require caller sites for bodyless functions.
    pub external_call_sites: bool,
    /// Coverage scope. An empty scope still selects a coverage build.
    pub coverage: Option<BTreeSet<PackageId>>,
    /// Bit 2: the build marks law observations for recording.
    pub recording: bool,
    /// Bit 3: the build rewrites the post-pass bodies for capture.
    pub capture: bool,
    /// Bit 4: `HIRSEL_NO_RETURNABLE` was set.
    pub no_returnable: bool,
    /// Bit 5: `HIRSEL_RETURNABLE_REPORT` was set.
    pub returnable_report: bool,
    /// Bit 6: the build ran the release test hook. A derivation must refuse
    /// this case unless it can supply the same test pass.
    pub release_pass_hook: bool,
}

impl Options {
    /// Encode the option payload for a caller to frame.
    pub fn encode(&self) -> Vec<u8> {
        let mut flags = 0;
        for (bit, enabled) in [
            self.closed_executable,
            self.external_call_sites,
            self.recording,
            self.capture,
            self.no_returnable,
            self.returnable_report,
            self.release_pass_hook,
        ]
        .into_iter()
        .enumerate()
        {
            flags |= u8::from(enabled) << bit;
        }
        let mut bytes = vec![flags, u8::from(self.coverage.is_some())];
        if let Some(scope) = &self.coverage {
            put_varint(&mut bytes, scope.len() as u64);
            for package in scope {
                for part in [&package.name, &package.version] {
                    put_varint(&mut bytes, part.len() as u64);
                    bytes.extend_from_slice(part.as_bytes());
                }
            }
        }
        bytes
    }

    /// Decode exactly one canonical option payload.
    pub fn decode(bytes: &[u8]) -> Result<Self, Corrupt> {
        let mut cursor = Cursor::new(bytes);
        let flags = cursor.u8()?;
        if flags & 0x80 != 0 {
            return Err(Corrupt);
        }
        let coverage = match cursor.u8()? {
            0 => None,
            1 => Some(decode_scope(&mut cursor)?),
            _ => return Err(Corrupt),
        };
        if !cursor.done() {
            return Err(Corrupt);
        }
        let enabled = |bit| flags & (1u8 << bit) != 0u8;
        Ok(Self {
            closed_executable: enabled(0),
            external_call_sites: enabled(1),
            coverage,
            recording: enabled(2),
            capture: enabled(3),
            no_returnable: enabled(4),
            returnable_report: enabled(5),
            release_pass_hook: enabled(6),
        })
    }
}

fn decode_scope(cursor: &mut Cursor<'_>) -> Result<BTreeSet<PackageId>, Corrupt> {
    let count = usize::try_from(cursor.varint()?).map_err(|_| Corrupt)?;
    // Each package takes at least two length bytes.
    if count > (cursor.bytes.len() - cursor.at) / 2 {
        return Err(Corrupt);
    }
    let mut scope = BTreeSet::new();
    for _ in 0..count {
        let name = std::str::from_utf8(cursor.bytes()?).map_err(|_| Corrupt)?;
        let version = std::str::from_utf8(cursor.bytes()?).map_err(|_| Corrupt)?;
        let package = PackageId {
            name: name.into(),
            version: version.into(),
        };
        if scope.last().is_some_and(|last| last >= &package) {
            return Err(Corrupt);
        }
        scope.insert(package);
    }
    Ok(scope)
}

#[cfg(test)]
#[path = "post_pass_tests.rs"]
mod tests;
