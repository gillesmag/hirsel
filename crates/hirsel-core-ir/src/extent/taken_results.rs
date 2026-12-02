//! A call that returns a whole taken input can run on a single owned place.
//! Keep the original entry for exports and indirect calls. At a direct call,
//! run the callee, then move its returned input into the result on success.
//! Ordinary slot coalescing proves whether the initialization needs a copy.
use super::*;
use hirsel_core_layout::RecipeRow;
use std::borrow::Cow;

pub(super) fn candidate(sig: &Signature) -> bool {
    sig.dest.is_some_and(|ty| {
        sig.results.is_empty()
            && !sig.never
            && sig.anchors.is_empty()
            && sig.params.contains(&Param::Address {
                loan: Loan::Take,
                place: PlaceTy::Declared(ty),
            })
    })
}

/// The destination is used solely to publish the same complete input on every
/// normal return. A snapshot only denotes that input after forward_body proves
/// its bytes stay equal. Preserve every instruction on the failure paths.
pub(super) fn private_body(
    m: &Module,
    recipes: &[RecipeRow],
    f: &Function,
) -> Option<(usize, Body)> {
    let sig = &m.signatures[f.signature.index()];
    let ty = sig.dest?;
    // A take that owns cleanup must retain its original failure obligations.
    if !candidate(sig) || !recipes[ty.index()].plain {
        return None;
    }
    let original = f.body.as_ref()?;
    if !original.parked_returns.is_empty()
        || !original.calls.is_empty()
        || original.edges.iter().any(|edge| edge.target.index() == 0)
    {
        return None;
    }
    let body = input_slots::forward_body(m, recipes, sig, original)
        .map_or(Cow::Borrowed(original), Cow::Owned);
    let returns = view_results::publications(m, recipes, f, &body)?;
    let params = body
        .blocks
        .first()?
        .params
        .get(&body.pools.values)?
        .to_vec();
    let dest = params[0];
    let mut pointers = vec![None; body.values.len()];
    for inst in &body.insts {
        if let Inst::Pointer { result, address } = *inst {
            pointers[result.index()] = Some(address);
        }
    }
    let first = returns.first()?;
    let AddressBase::Value(input) = return_slots::whole_base(&body, &pointers, first.source)?
    else {
        return None;
    };
    let param = params[1..].iter().position(|&value| value == input)?;
    if sig.params[param]
        != (Param::Address {
            loan: Loan::Take,
            place: PlaceTy::Declared(ty),
        })
        || returns.iter().skip(1).any(|r| {
            return_slots::whole_base(&body, &pointers, r.source) != Some(AddressBase::Value(input))
        })
        || !input_slots::read_only(&body, &m.signatures, input)
    {
        return None;
    }
    let mut body = body.into_owned();
    body.insts[first.publish] = Inst::Pointer {
        result: dest,
        address: first.source,
    };
    let omit: HashSet<_> = returns.into_iter().skip(1).map(|r| r.publish).collect();
    // The private parameter names both places. No destination use survives the
    // removed publication, and the original input still has its own SSA name.
    for a in &mut body.addresses {
        if a.base == AddressBase::Value(dest) {
            a.base = AddressBase::Value(input);
        }
    }
    body.blocks[0].params = PoolRange::push(&mut body.pools.values, params[1..].iter().copied());
    view_results::remove_instructions(&mut body, |k, _| omit.contains(&k));
    Some((param, body))
}

#[derive(Clone, Copy)]
struct Entry {
    function: FuncId,
    signature: SigId,
    param: usize,
}

pub(super) fn specialize(
    m: &mut Module,
    recipes: &[RecipeRow],
    imports: &ViewImports,
    mut symbols: Option<&mut Vec<String>>,
) {
    let count = m.functions.len();
    let mut entries = vec![None; count];
    for (i, entry) in entries.iter_mut().enumerate() {
        let id = FuncId(i as u32);
        let f = &m.functions[i];
        let (param, body) = if let Some((param, body)) = private_body(m, recipes, f) {
            (param, Some(body))
        } else if let Some(&param) = imports.taken.get(&id) {
            (param, None)
        } else {
            continue;
        };
        let mut twin = f.clone();
        twin.body = body;
        let mut sig = m.signatures[f.signature.index()].clone();
        let ty = sig.dest.take().unwrap();
        sig.params[param] = Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::View,
        };
        let signature = m
            .signatures
            .iter()
            .position(|s| *s == sig)
            .unwrap_or_else(|| {
                m.signatures.push(sig);
                m.signatures.len() - 1
            });
        twin.signature = SigId(signature as u32);
        let function = FuncId(m.functions.len() as u32);
        let symbol = symbols.as_ref().map_or_else(
            || crate::symbol(m.code_identity(id)),
            |names| names[i].clone(),
        );
        let hash = hirsel_core_ids::ContentHash::of_parts(
            "hirsel.native.in-place-take.v1",
            [symbol.as_bytes()],
        );
        m.code_variants.insert(function, hash);
        if let Some(names) = symbols.as_deref_mut() {
            names.push(crate::symbol(hash));
        }
        *entry = Some(Entry {
            function,
            signature: twin.signature,
            param,
        });
        m.functions.push(twin);
    }
    if entries.iter().all(Option::is_none) {
        return;
    }
    for f in &mut m.functions[..count] {
        if let Some(body) = &mut f.body {
            lower_calls(body, &m.signatures, &entries);
        }
    }
}

fn lower_calls(b: &mut Body, signatures: &[Signature], entries: &[Option<Entry>]) {
    let entry_for = |callee: &Callee| match callee {
        Callee::Direct(f) => entries.get(f.index()).copied().flatten(),
        _ => None,
    };
    if !b.calls.iter().any(|site| entry_for(&site.callee).is_some()) {
        return;
    }
    let facts = slot_facts(b, signatures);
    let mut pointers = vec![None; b.values.len()];
    for i in &b.insts {
        if let Inst::Pointer { result, address } = *i {
            pointers[result.index()] = Some(address);
        }
    }
    let unescaped_local =
        |index: usize| match return_slots::whole_base(b, &pointers, AddressId(index as u32)) {
            Some(AddressBase::Slot(slot)) => !facts.escapes[slot.index()],
            _ => false,
        };
    let local: Vec<_> = (0..b.addresses.len()).map(unescaped_local).collect();
    let mut moves = Vec::with_capacity(b.calls.len());
    for site in &mut b.calls {
        let movement = (|| {
            let entry = entry_for(&site.callee)?;
            let args = site.args.get(&b.pools.args)?;
            let (Arg::Address(to), Arg::Address(from)) = (args[0], args[entry.param + 1]) else {
                return None;
            };
            // The input remains in its unescaped caller frame through this
            // call. No other task can overwrite it between return and copy.
            if !local[from.index()] {
                return None;
            }
            let place = &b.addresses[to.index()];
            let (AddressBase::Slot(_), PlaceTy::Declared(t)) = (place.base, place.ty) else {
                return None;
            };
            if place.steps.len != 0 {
                return None;
            }
            let args = args[1..].to_vec();
            site.args = PoolRange::push(&mut b.pools.args, args);
            site.callee = Callee::Direct(entry.function);
            site.signature = entry.signature;
            Some((to, from, t))
        })();
        moves.push(movement);
    }
    if moves.iter().all(Option::is_none) {
        return;
    }
    let old = std::mem::take(&mut b.insts);
    let anchors = std::mem::take(&mut b.inst_anchors);
    for block in &mut b.blocks {
        let start = b.insts.len();
        for k in block.insts.start..block.insts.start + block.insts.len {
            let k = k as usize;
            b.insts.push(old[k].clone());
            b.inst_anchors.push(anchors[k]);
            if let Inst::Call { call } = old[k]
                && let Some((to, from, t)) = moves[call.index()]
            {
                let bytes = ValueId(b.values.len() as u32);
                b.values.push(Ty::Scalar(hirsel_core_layout::Scalar::U64));
                b.insts.extend([
                    Inst::LayoutConst {
                        result: bytes,
                        query: LayoutQuery::HeldSize(t),
                    },
                    Inst::Copy { to, from, bytes },
                ]);
                b.inst_anchors.extend([anchors[k]; 2]);
            }
        }
        block.insts = PoolRange::new(start as u32, (b.insts.len() - start) as u32);
    }
}
