//! The ELF emitted for a Place's revision carriers contains one fixed-width
//! revision per named carrier. With the same target and ordered symbols, the
//! revision words are the only variable inputs to that emission.
use super::*;
use hirsel_core_layout::Target;
use object::{Object, ObjectSection, ObjectSymbol};
use std::collections::HashMap;

pub(super) struct Carriers {
    target: Target,
    rows: Vec<(String, usize)>,
    bytes: Vec<u8>,
}

impl Carriers {
    pub(super) fn capture(
        target: Target,
        revisions: &[(String, [u8; 32])],
        bytes: Vec<u8>,
    ) -> Result<Self, NativeStop> {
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
        let rows = revisions
            .iter()
            .zip(offsets)
            .map(|((name, _), at)| (name.clone(), at))
            .collect();
        Ok(Self {
            target,
            rows,
            bytes,
        })
    }

    /// Write `revisions` over the carriers of the same symbols and say
    /// whether a word changed. `None` when the target or a symbol differs.
    pub(super) fn replace(
        &mut self,
        target: Target,
        revisions: &[(String, [u8; 32])],
    ) -> Option<bool> {
        if self.target != target
            || self.rows.len() != revisions.len()
            || self
                .rows
                .iter()
                .zip(revisions)
                .any(|((name, _), (next, _))| name != next)
        {
            return None;
        }
        let mut changed = false;
        for ((_, at), (_, value)) in self.rows.iter().zip(revisions) {
            let row = &mut self.bytes[*at..*at + 32];
            if *row != value[..] {
                row.copy_from_slice(value);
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
                (String::from("h_first_revision"), [1; 32]),
                (String::from("h_second_revision"), [2; 32]),
            ];
            let emit = |rows: &[(String, [u8; 32])]| {
                crate::native_entry::emit_revision_carriers(target, rows).unwrap()
            };
            let mut carriers = Carriers::capture(target, &revisions, emit(&revisions)).unwrap();
            for value in [0, 7, 255, 2] {
                revisions[1].1 = [value; 32];
                assert_eq!(carriers.replace(target, &revisions), Some(true));
                assert_eq!(carriers.bytes(), emit(&revisions));
            }
            assert_eq!(carriers.replace(target, &revisions), Some(false));
            revisions.swap(0, 1);
            assert_eq!(carriers.replace(target, &revisions), None);
        }
    }
}
