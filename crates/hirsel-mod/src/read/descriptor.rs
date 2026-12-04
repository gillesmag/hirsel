//! Read PROG-9 metadata before relocation, while all offsets still name file bytes.
use super::{Malformed, Module};
use crate::{DESCRIPTOR, Entry, NO_DESCRIPTOR};

/// The source identity and optional release revision of a native export.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Descriptor<'a> {
    pub identity: &'a [u8],
    pub revision: Option<&'a [u8; 32]>,
}

/// The private members of a serving image, pinned by the admitted recipe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServingRecipe {
    pub root: hirsel_core_ids::ContentHash,
    pub registration: PinnedDescriptor,
    pub factory: PinnedDescriptor,
    pub install: InstallEntry,
    pub prepare: InstallEntry,

    pub schema: hirsel_core_ids::ContentHash,
}

/// Checked startup contract for one invocation of a Packed root's Prepare entry.
#[derive(Clone, Debug)]
pub struct PrepareRecipe {
    pub root: hirsel_core_ids::ContentHash,
    pub factory: PinnedDescriptor,
    pub entry: InstallEntry,
}

impl ServingRecipe {
    pub fn prepare_recipe(&self) -> PrepareRecipe {
        PrepareRecipe {
            root: self.root,
            factory: self.factory.clone(),
            entry: self.prepare.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallEntry {
    pub member: hirsel_core_ids::ContentHash,
    pub signature: hirsel_core_ids::ContentHash,
    pub descriptor: PinnedDescriptor,
    pub waits: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedDescriptor {
    pub identity: Vec<u8>,
    pub revision: hirsel_core_ids::ContentHash,
}

impl PinnedDescriptor {
    pub fn descriptor(&self) -> Descriptor<'_> {
        Descriptor {
            identity: &self.identity,
            revision: Some(&self.revision.0),
        }
    }
}

impl Descriptor<'_> {
    /// Fingerprint the full checked identity and the implementation selected by
    /// a Store schema StaticFn. A revisionless descriptor cannot bind a schema.
    pub fn schema_fingerprint(&self) -> Option<hirsel_core_ids::ContentHash> {
        Some(hirsel_core_ids::ContentHash::of_parts(
            "hirsel.pack-place-schema.v1",
            [self.identity, self.revision?.as_slice()],
        ))
    }
}

impl<'a> Module<'a> {
    /// Read the descriptor from the module file without following native pointers.
    pub fn descriptor(&self, entry: &Entry) -> Result<Option<Descriptor<'a>>, Malformed> {
        if entry.descriptor == NO_DESCRIPTOR {
            return Ok(None);
        }
        let at = entry.descriptor as usize;
        if !self.literals().contains(&at) || !at.is_multiple_of(8) {
            return Err(Malformed::Entries);
        }
        let word = |offset: usize| -> Result<usize, Malformed> {
            let bytes = self.fixed_data(offset, 8)?.first_chunk().unwrap();
            usize::try_from(u64::from_le_bytes(*bytes)).map_err(|_| Malformed::Entries)
        };
        let start = at.checked_add(DESCRIPTOR).ok_or(Malformed::Entries)?;
        let len = word(at + 8)?;
        let identity = self.fixed_data(start, len)?;
        if identity.first() != Some(&hirsel_core_ids::CODE_IDENTITY_VERSION) {
            return Err(Malformed::Entries);
        }
        // The revision word is the distance from the descriptor to its carrier:
        // a length word, 0 or 32, then that many revision bytes.
        let distance = self.fixed_data(at + 16, 8)?.first_chunk().unwrap();
        let carrier = (at as i64)
            .checked_add(i64::from_le_bytes(*distance))
            .and_then(|carrier| usize::try_from(carrier).ok())
            .filter(|carrier| self.literals().contains(carrier))
            .ok_or(Malformed::Entries)?;
        let length = self.fixed_data(carrier, 8)?.first_chunk().unwrap();
        let revision = match u64::from_le_bytes(*length) {
            0 => None,
            32 => {
                let bytes = carrier.checked_add(8).ok_or(Malformed::Entries)?;
                Some(self.fixed_data(bytes, 32)?.first_chunk().unwrap())
            }
            _ => return Err(Malformed::Entries),
        };
        Ok(Some(Descriptor { identity, revision }))
    }

    /// Metadata read before installation must have the same bytes after relocation.
    fn fixed_data(&self, start: usize, len: usize) -> Result<&'a [u8], Malformed> {
        let end = start.checked_add(len).ok_or(Malformed::Entries)?;
        let data = self.data().get(start..end).ok_or(Malformed::Entries)?;
        if !data.is_empty() {
            let fixups = self.sections[4].as_chunks::<{ crate::FIXUP }>().0;
            // Every data fixup occupies exactly eight bytes.
            let next =
                fixups.partition_point(|r| u64::from(super::u32_at(r, 0)) + 8 <= start as u64);
            if fixups
                .get(next)
                .is_some_and(|r| (super::u32_at(r, 0) as usize) < end)
            {
                return Err(Malformed::Entries);
            }
        }
        Ok(data)
    }
}
