//! Compute canonical group frames only for the closed part of the verified library.
use crate::code_admission::SlotContract;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::{CodeRow, builtin_semantics_number, code_groups};
use hirsel_core_ir::decode::{Debit, DecodeResult};
use hirsel_core_ir::normal::DecodedBody;
use hirsel_core_ir::{FuncId, Identity};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Contract {
    hash: ContentHash,
    signature: ContentHash,
    slots: Vec<SlotContract>,
}

impl Contract {
    pub(super) fn read(
        body: &mut DecodedBody,
        hash: ContentHash,
        budget: &Debit<'_>,
    ) -> DecodeResult<Self> {
        let signature = body.signature(FuncId(0), budget)?;
        let slots = SlotContract::read_all(body, budget)?;
        Ok(Self {
            hash,
            signature,
            slots,
        })
    }
}

pub(super) fn groups(
    bodies: &BTreeMap<Identity, Contract>,
) -> std::io::Result<Vec<(ContentHash, Vec<u8>)>> {
    let mut callers = BTreeMap::<&Identity, Vec<&Identity>>::new();
    let mut open = BTreeSet::new();
    for (identity, body) in bodies {
        for slot in &body.slots {
            let target = &slot.identity;
            match slot.signature {
                Some(signature) if bodies.get(target).is_some_and(|b| b.signature == signature) => {
                    callers.entry(target).or_default().push(identity);
                }
                None if !bodies.contains_key(target)
                    && builtin_semantics_number(&target.definition).is_some() => {}
                _ => {
                    open.insert(identity);
                }
            }
        }
    }
    // A caller of an application-dependent specialization remains application-dependent.
    let mut pending: Vec<_> = open.iter().copied().collect();
    while let Some(target) = pending.pop() {
        for &caller in callers.get(target).into_iter().flatten() {
            if open.insert(caller) {
                pending.push(caller);
            }
        }
    }
    let mut groups = Vec::new();
    code_groups(
        bodies.keys().filter(|id| !open.contains(*id)).cloned(),
        |id| {
            bodies.get(id).map(|body| CodeRow {
                body: body.hash,
                slots: body
                    .slots
                    .iter()
                    .map(|slot| slot.identity.clone())
                    .collect(),
                values: Vec::new(),
            })
        },
        |hash, bytes| {
            groups.push((hash, bytes));
        },
    )
    .ok_or_else(|| std::io::Error::other("incomplete prepared library group"))?;
    Ok(groups)
}
