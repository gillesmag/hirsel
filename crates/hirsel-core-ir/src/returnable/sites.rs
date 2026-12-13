use super::{leaf, receive};
use crate::{Body, Callee, FuncId, Inst, RtOp};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Site {
    Leaf(RtOp),
    Callee(FuncId),
    Transfer(FuncId),
}

#[derive(Clone, Copy)]
pub(super) struct Calling<'a> {
    pub(super) ok: &'a [bool],
    pub(super) owned: &'a [bool],
    pub(super) transfers: &'a BTreeSet<usize>,
}

pub(super) fn sites_of(body: &Body, calling: Calling<'_>, receives: bool) -> BTreeMap<usize, Site> {
    let Calling {
        ok,
        owned,
        transfers,
    } = calling;
    let mut sites = BTreeMap::new();
    for (k, inst) in body.insts.iter().enumerate() {
        if let Inst::Call { call } = *inst {
            let c = &body.calls[call.index()];
            if let Some(op) = leaf(c.callee) {
                sites.insert(k, Site::Leaf(RtOp::Returnable(op)));
            } else if let Some(op) = receive(c.callee)
                && receives
            {
                sites.insert(k, Site::Leaf(op));
            } else if let Callee::Direct(g) = c.callee
                && ok[g.index()]
                && (receives || owned[g.index()])
            {
                sites.insert(
                    k,
                    if transfers.contains(&k) {
                        Site::Transfer(g)
                    } else {
                        Site::Callee(g)
                    },
                );
            }
        }
    }
    sites
}

pub(super) fn child_area<'a>(
    sites: impl Iterator<Item = &'a Site>,
    callee: &dyn Fn(FuncId) -> u64,
) -> (u64, BTreeMap<FuncId, u64>) {
    let callees: BTreeSet<FuncId> = sites
        .filter_map(|site| match *site {
            Site::Callee(g) => Some(g),
            Site::Leaf(_) | Site::Transfer(_) => None,
        })
        .collect();
    let mut at = BTreeMap::new();
    let mut size = 0;
    for g in callees {
        at.insert(g, super::CHILD + size);
        size += callee(g);
    }
    (size.max(8), at)
}
