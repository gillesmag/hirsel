use super::*;
use crate::extent::projections::{Origins, Root};

/// What a caller must retain when a represented child spills a borrowed pointer.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Borrow {
    pub formal: usize,
    /// The child follows a holder or the backing pointer of a List.
    pub indirect: bool,
}

impl Origins {
    pub(super) fn require(
        &self,
        name: usize,
        homes: &[Option<u64>],
        child_indirect: Option<bool>,
        required: &mut BTreeSet<Borrow>,
    ) -> Result<bool, Refusal> {
        if child_indirect.is_none() && !self.projected[name] {
            return Ok(false);
        }
        let candidates = self.targets(name);
        if candidates.is_empty() {
            return Err(Refusal::LiveAddress);
        }
        for candidate in candidates {
            let target = candidate.as_ref().ok_or(Refusal::LiveAddress)?;
            let indirect = target.indirect || child_indirect == Some(true);
            // A child that follows the copy reaches what its source owns.
            let root = match target.held {
                Some(slot) if child_indirect != Some(true) => Root::Slot(slot),
                _ => target.root,
            };
            match root {
                Root::Slot(slot) if homes[slot.index()].is_some() => {}
                Root::Formal(formal) => {
                    required.insert(Borrow { formal, indirect });
                }
                // ReadStatic belongs to this activation. Its generation can
                // retain an inline field but cannot retain an arbitrary pointee.
                Root::Image(_) if !indirect => {}
                _ => return Err(Refusal::LiveAddress),
            }
        }
        Ok(true)
    }
}

/// Check every pointer spill against the homes the layout actually assigned.
/// A child lends its caller the same obligation until the root discharges it.
pub(super) fn verify(
    module: &Module,
    body: &Body,
    signature: &Signature,
    layout: &Shape,
    callees: &BTreeMap<usize, Shape>,
    origins: Option<Origins>,
) -> Result<BTreeSet<Borrow>, Refusal> {
    let mut origins = origins;
    let has_calls = body.calls.iter().any(|c| {
        let sig = &module.signatures[c.signature.index()];
        sig.dest.is_none() && !sig.anchors.is_empty()
    });
    let mut required = BTreeSet::new();
    let mut require = |name, child: Option<bool>| -> Result<(), Refusal> {
        if !has_calls && child.is_none() {
            return Ok(());
        }
        origins
            .get_or_insert_with(|| {
                Origins::new(
                    body,
                    module,
                    &module.signatures,
                    signature,
                    &crate::extent::projected_summaries(module),
                )
            })
            .require(name, &layout.slot_at, child, &mut required)?;
        Ok(())
    };
    let nv = body.values.len();
    for a in layout.saved_addresses.keys() {
        require(nv + a.index(), None)?;
    }
    for (&k, site) in &layout.sites {
        for v in &layout.kept[&k] {
            if matches!(body.values[v.index()], Ty::Ptr(_)) {
                require(v.index(), None)?;
            }
        }
        let (Site::Callee(g) | Site::Transfer(g)) = site else {
            continue;
        };
        let Inst::Call { call } = body.insts[k] else {
            unreachable!("callee and transfer sites are discovered from call instructions")
        };
        let call = &body.calls[call.index()];
        let args = call.args.get(&body.pools.args).unwrap();
        let skip = usize::from(module.signatures[call.signature.index()].dest.is_some());
        for borrow in &callees[&g.index()].required {
            if matches!(site, Site::Transfer(_)) {
                return Err(Refusal::LiveAddress);
            }
            let Arg::Address(a) = args[skip + borrow.formal] else {
                return Err(Refusal::LiveAddress);
            };
            require(nv + a.index(), Some(borrow.indirect))?;
        }
    }
    Ok(required)
}
