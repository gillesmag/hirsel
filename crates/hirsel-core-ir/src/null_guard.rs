//! The null guard (COREIR-POINTER-PROVENANCE §10): which pointers an `address`
//! compares with null before its walk leaves them. A null one stops the run with
//! `Null` (FAIL-15) at the `address`, in step order with its `element` bounds
//! checks, in every engine. This module is the one statement of which origins
//! are guarded; the evaluator and each lowering ask it and restate nothing.
//!
//! Guarded: the pointer every `deref` step loads (the loaded word itself, before
//! a counted node's header is skipped), and a pointer-value base whose pointee is
//! a guarded origin (`Place`, `Node`, `Env`, `Static`, `Descriptor`, `Pack`) when
//! the value is not an address value (a by-address parameter's or the
//! destination's entry value, or a `pointer` result).
//!
//! Not guarded: slot bases, address bases (their parent was guarded when it was
//! formed), address values, and `Storage` bases (empty carriers legitimately hold
//! null data until slice 5 closes raw storage walks).

use crate::{AddressBase, AddressId, Body, Inst, Module, Param, Signature, Ty};

/// By address, whether its base pointer is compared with null. Every `deref`
/// step's loaded pointer is, so this answers only for the base.
#[derive(Clone, Debug, Default)]
pub struct NullGuard {
    bases: Vec<bool>,
}

impl NullGuard {
    /// The guard of `body` in `module`, whose signature is `sig`.
    pub fn new(module: &Module, body: &Body, sig: &Signature) -> Self {
        let mut address_value = vec![false; body.values.len()];
        if let Some(entry) = body.blocks.first() {
            let values = entry.params.get(&body.pools.values).unwrap_or(&[]);
            let skip = usize::from(sig.dest.is_some());
            if skip == 1
                && let Some(dest) = values.first()
            {
                address_value[dest.index()] = true;
            }
            for (param, v) in sig.params.iter().zip(values.iter().skip(skip)) {
                if matches!(param, Param::Address { .. }) {
                    address_value[v.index()] = true;
                }
            }
        }
        for inst in &body.insts {
            if let Inst::Pointer { result, .. } = *inst {
                address_value[result.index()] = true;
            }
        }
        let bases = body
            .addresses
            .iter()
            .map(|info| {
                let AddressBase::Value(v) = info.base else {
                    return false;
                };
                if address_value[v.index()] {
                    return false;
                }
                let Some(Ty::Ptr(pt)) = body.values.get(v.index()).copied() else {
                    return false;
                };
                module
                    .pointees
                    .get(pt.index())
                    .is_some_and(|p| p.is_guarded_origin())
            })
            .collect();
        NullGuard { bases }
    }

    /// Whether `a`'s base pointer is compared with null.
    pub fn base(&self, a: AddressId) -> bool {
        self.bases[a.index()]
    }
}
