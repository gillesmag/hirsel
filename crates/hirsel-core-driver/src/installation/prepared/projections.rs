//! The canonical group builder emits dependencies before their callers. Snapshot
//! their reachable groups in install-directory order for application export projection.
use super::*;
use hirsel_core_ir::address::{Binding, Group};

pub(super) fn write(records: &[(ContentHash, Vec<u8>)], index: &mut Vec<u8>) -> io::Result<()> {
    let positions: BTreeMap<_, _> = records
        .iter()
        .map(|(h, _)| *h)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(i, hash)| (hash, i))
        .collect();
    let mut members = BTreeMap::new();
    let mut closures = vec![Vec::<u32>::new(); records.len()];
    for (hash, bytes) in records {
        let here = positions[hash];
        let group = Group::decode(
            bytes,
            &crate::code_admission::limits::local_budget().debit(),
        )?;
        let mut reached = std::collections::BTreeSet::new();
        for (i, row) in group.members.iter().enumerate() {
            members.insert(Group::member_address(*hash, i as u32), here);
            for slot in &row.slots {
                if let Binding::External(address) = slot {
                    let child = *members.get(address).ok_or_else(|| {
                        io::Error::other("prepared group depends on an open member")
                    })?;
                    reached.extend(closures[child].iter().copied());
                }
            }
        }
        reached.insert(u32::try_from(here).map_err(io::Error::other)?);
        closures[here] = reached.into_iter().collect();
    }
    let mut offset = 0u64;
    for closure in &closures {
        index.extend_from_slice(&offset.to_le_bytes());
        offset = offset
            .checked_add(closure.len() as u64)
            .ok_or_else(|| io::Error::other("prepared projection too large"))?;
    }
    index.extend_from_slice(&offset.to_le_bytes());
    for entry in closures.into_iter().flatten() {
        index.extend_from_slice(&entry.to_le_bytes());
    }
    Ok(())
}
