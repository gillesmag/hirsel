//! The ELF emitted for a Place's revision carriers contains one fixed-width
//! revision per named carrier. With the same target and ordered symbols, the
//! revision words are the only variable inputs to that emission.
use super::*;
use hirsel_core_layout::Target;
use object::{Object, ObjectSection, ObjectSymbol};
use std::collections::HashMap;

pub(super) struct Carriers {
    target: Target,
    rows: Vec<(Identity, ContentHash, usize)>,
    bytes: Vec<u8>,
}

type Emission = (Vec<(String, [u8; 32])>, Vec<u8>);

pub(super) fn emit(
    target: Target,
    addresses: &[(Identity, ContentHash)],
) -> Result<Emission, NativeStop> {
    let revisions: Vec<_> = addresses
        .iter()
        .map(|(id, address)| {
            (
                hirsel_core_ir::revision_symbol(id.digest()),
                hirsel_core_ir::code_revision(*address).0,
            )
        })
        .collect();
    let bytes = crate::native_entry::emit_revision_carriers(target, &revisions)
        .map_err(|error| NativeStop::Module(error.to_string()))?;
    Ok((revisions, bytes))
}

impl Carriers {
    pub(super) fn capture(
        target: Target,
        addresses: &[(Identity, ContentHash)],
    ) -> Result<Self, NativeStop> {
        let (revisions, bytes) = emit(target, addresses)?;
        let invalid = || NativeStop::Module("invalid emitted revision carrier".into());
        let file = object::File::parse(bytes.as_slice()).map_err(|_| invalid())?;
        let mut wanted: HashMap<_, _> = revisions
            .iter()
            .enumerate()
            .map(|(i, (name, _))| (name.as_bytes(), i))
            .collect();
        let mut offsets = vec![0; revisions.len()];
        for symbol in file.symbols() {
            let Some(index) = wanted.remove(symbol.name_bytes().map_err(|_| invalid())?) else {
                continue;
            };
            let section = file
                .section_by_index(symbol.section_index().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            let (start, size) = section.file_range().ok_or_else(invalid)?;
            let offset = symbol
                .address()
                .checked_sub(section.address())
                .ok_or_else(invalid)?;
            if symbol.size() != 40 || offset.checked_add(40).is_none_or(|end| end > size) {
                return Err(invalid());
            }
            let at = usize::try_from(start.checked_add(offset).ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            let row = bytes
                .get(at..at.checked_add(40).ok_or_else(invalid)?)
                .ok_or_else(invalid)?;
            if row[..8] != 32u64.to_le_bytes() || row[8..] != revisions[index].1 {
                return Err(invalid());
            }
            offsets[index] = at + 8;
        }
        if !wanted.is_empty() {
            return Err(invalid());
        }
        let rows = addresses
            .iter()
            .zip(offsets)
            .map(|((id, address), at)| (id.clone(), *address, at))
            .collect();
        Ok(Self {
            target,
            rows,
            bytes,
        })
    }

    /// Unchanged identities have the same symbols. Only a changed address
    /// needs a new revision word. Check all identities before patching any.
    pub(super) fn replace(
        &mut self,
        target: Target,
        addresses: &[(Identity, ContentHash)],
    ) -> Option<bool> {
        if self.target != target
            || self.rows.len() != addresses.len()
            || self
                .rows
                .iter()
                .zip(addresses)
                .any(|((id, _, _), (next, _))| id != next)
        {
            return None;
        }
        let mut changed = false;
        for ((_, old, at), (_, address)) in self.rows.iter_mut().zip(addresses) {
            if old != address {
                *old = *address;
                self.bytes[*at..*at + 32]
                    .copy_from_slice(&hirsel_core_ir::code_revision(*address).0);
                changed = true;
            }
        }
        Some(changed)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_revision_carriers_matches_independent_emission() {
        for triple in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            let target = Target::from_triple(triple).unwrap();
            let mut revisions = vec![
                (
                    Identity::plain(DefPath::from_full("app@1/main/first").unwrap()),
                    ContentHash([1; 32]),
                ),
                (
                    Identity::plain(DefPath::from_full("app@1/main/second").unwrap()),
                    ContentHash([2; 32]),
                ),
            ];
            let emit = |rows: &[(Identity, ContentHash)]| {
                let symbols: Vec<_> = rows
                    .iter()
                    .map(|(id, address)| {
                        (
                            hirsel_core_ir::revision_symbol(id.digest()),
                            hirsel_core_ir::code_revision(*address).0,
                        )
                    })
                    .collect();
                crate::native_entry::emit_revision_carriers(target, &symbols).unwrap()
            };
            let mut carriers = Carriers::capture(target, &revisions).unwrap();
            for value in [0, 7, 255, 2] {
                revisions[1].1 = ContentHash([value; 32]);
                assert_eq!(carriers.replace(target, &revisions), Some(true));
                assert_eq!(carriers.bytes(), emit(&revisions));
            }
            assert_eq!(carriers.replace(target, &revisions), Some(false));
            revisions.swap(0, 1);
            assert_eq!(carriers.replace(target, &revisions), None);
        }
    }
}
