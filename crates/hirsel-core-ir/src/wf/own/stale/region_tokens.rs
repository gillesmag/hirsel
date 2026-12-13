use super::*;
use std::collections::HashSet;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Query {
    Value(ValueId),
    Word { block: usize, end: usize, place: Pl },
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Word(usize, AddressId),
    Input(u32, Option<ValueId>),
}

pub(super) struct Origins {
    pub(super) by_value: HashMap<usize, Vec<usize>>,
}

impl Origins {
    pub(super) fn new(
        m: &Module,
        own: &Own<'_>,
        l: &Names,
        ctx: &Sources<'_>,
        sig: &Signature,
        scratch: &Debit<'_>,
    ) -> Result<Self, Error> {
        let b = own.b;
        let token = |v: usize| matches!(b.values.get(v), Some(Ty::Ptr(pt)) if m.pointees[pt.index()] == Pointee::Token(TokenKind::Region));
        let mut by_value = HashMap::new();
        if ctx.requirements.is_empty()
            && ctx.snapshots.is_empty()
            && !ctx.stores.iter().any(|&(_, v)| token(v))
        {
            return Ok(Self { by_value });
        }
        scratch.allocation::<usize>(own.slots)?;
        let entry = b
            .blocks
            .first()
            .and_then(|block| block.params.get(&b.pools.values))
            .unwrap_or_default();
        let mut formal_words = HashSet::new();
        for (i, p) in sig.params.iter().enumerate() {
            if matches!(p, Param::Address { place: PlaceTy::Value(Ty::Ptr(pt)), loan: Loan::Mut }
                if m.pointees[pt.index()] == Pointee::Token(TokenKind::Region))
            {
                formal_words.insert(own.slots + entry[i + usize::from(sig.dest.is_some())].index());
            }
        }
        let mut previous = Vec::new();
        scratch.reserve(&mut previous, b.blocks.len())?;
        previous.resize_with(b.blocks.len(), Vec::new);
        let mut reads = HashMap::new();
        let mut incoming = HashMap::<_, Vec<ValueId>>::new();
        let mut escaped = HashSet::new();
        for (bi, block) in b.blocks.iter().enumerate() {
            let start = block.insts.start as usize;
            let end = start + block.insts.len as usize;
            for k in start..end {
                let inst = &b.insts[k];
                if let Some(target) = inst.fail(b) {
                    scratch.reserve(&mut previous[target.index()], 1)?;
                    previous[target.index()].push((bi, k + 1));
                }
                if let Inst::Read {
                    result, address, ..
                } = *inst
                    && token(result.index())
                {
                    scratch.allocation::<(ValueId, (usize, usize, AddressId))>(1)?;
                    reads.insert(result, (bi, k, address));
                }
                if !matches!(inst, Inst::Address { .. }) {
                    crate::extent::visit_operands(
                        b,
                        inst,
                        |u| {
                            if let Some(ps) = l.vals.get(u) {
                                escaped.extend(
                                    ps.iter()
                                        .filter(|p| {
                                            p.root < own.slots || formal_words.contains(&p.root)
                                        })
                                        .cloned(),
                                );
                            }
                        },
                        |_| {},
                    );
                }
                if let Inst::Call { call } = *inst {
                    let site = &b.calls[call.index()];
                    let callee = &m.signatures[site.signature.index()];
                    let args = site.args.get(&b.pools.args).unwrap_or_default();
                    let env = usize::from(matches!(site.callee, Callee::Closure(_)));
                    for keep in &callee.anchors {
                        let (KeptFrom::Place(j) | KeptFrom::RegionOf(j)) = keep.from else {
                            continue;
                        };
                        let arg = (j as usize)
                            .checked_sub(env)
                            .and_then(|i| args.get(i + usize::from(callee.dest.is_some())));
                        if let Some(Arg::Address(a)) = arg {
                            escaped.extend(
                                l.addrs[a.index()]
                                    .iter()
                                    .filter(|p| {
                                        p.root < own.slots || formal_words.contains(&p.root)
                                    })
                                    .cloned(),
                            );
                        }
                    }
                }
            }
            for target in super::super::super::successors_of_terminator(b, bi) {
                scratch.reserve(&mut previous[target], 1)?;
                previous[target].push((bi, end));
            }
        }
        for e in &b.edges {
            if e.target.index() == 0 {
                continue;
            }
            for (arg, param) in ptr_args(b, e) {
                if token(param.index()) {
                    let xs = incoming.entry(param).or_default();
                    scratch.reserve(xs, 1)?;
                    push(xs, arg);
                }
            }
        }

        for original in ctx
            .stores
            .iter()
            .map(|&(_, v)| v)
            .chain(ctx.requirements.iter().map(|&(_, _, v)| v))
        {
            if original < b.values.len() && !token(original) || by_value.contains_key(&original) {
                continue;
            }
            let mut work = Vec::new();
            let mut seen = HashSet::new();
            let mut result = Vec::new();
            let mut acts = Vec::new();
            let exact = |p: &Pl| {
                (p.root < own.slots || formal_words.contains(&p.root))
                    && !escaped.iter().any(|q| overlap(p, q))
                    && !p.cut
                    && p.steps.iter().all(|&(k, ..)| k == 0)
            };
            let mut unknown = false;
            if let Some(k) = original.checked_sub(b.values.len()) {
                let (index, addr) = match ctx.snapshots[k] {
                    Source::Word(index, addr) => (index, addr),
                    Source::Input(_, witness) => {
                        scratch.allocation::<usize>(1)?;
                        by_value.insert(original, vec![witness.map_or(original, ValueId::index)]);
                        continue;
                    }
                };
                if let [p] = &l.addrs[addr.index()][..]
                    && exact(p)
                {
                    let block = b
                        .blocks
                        .iter()
                        .position(|k| {
                            (k.insts.start as usize..k.insts.start as usize + k.insts.len as usize)
                                .contains(&index)
                        })
                        .expect("call belongs to a block");
                    work.push(Query::Word {
                        block,
                        end: index,
                        place: p.clone(),
                    });
                } else {
                    unknown = true;
                }
            } else {
                work.push(Query::Value(ValueId(original as u32)));
            }
            while let Some(q) = work.pop() {
                scratch.check()?;
                if !seen.insert(q.clone()) {
                    continue;
                }
                scratch.allocation::<Query>(1)?;
                match q {
                    Query::Value(v) => {
                        if let Some(xs) = incoming.get(&v) {
                            scratch.reserve(&mut work, xs.len())?;
                            work.extend(xs.iter().copied().map(Query::Value));
                        } else if let Some(&(block, end, a)) = reads.get(&v) {
                            let [place] = &l.addrs[a.index()][..] else {
                                unknown = true;
                                break;
                            };
                            if !exact(place) {
                                unknown = true;
                                break;
                            }
                            work.push(Query::Word {
                                block,
                                end,
                                place: place.clone(),
                            });
                        } else {
                            scratch.reserve(&mut result, 1)?;
                            push(&mut result, v.index());
                        }
                    }
                    Query::Word { block, end, place } => {
                        let mut found = false;
                        for k in (b.blocks[block].insts.start as usize..end).rev() {
                            scratch.check()?;
                            let inst = &b.insts[k];
                            if matches!(inst, Inst::StorageLive {slot} | Inst::StorageDead {slot} if slot.index() == place.root)
                            {
                                unknown = true;
                                break;
                            }
                            if let Inst::Store { address, value } = *inst
                                && l.addrs[address.index()].as_slice()
                                    == std::slice::from_ref(&place)
                                && token(value.index())
                            {
                                work.push(Query::Value(value));
                                found = true;
                                break;
                            }
                            if let Inst::Copy {
                                to,
                                from,
                                len: CopyLen::Whole,
                                ..
                            } = *inst
                                && let [dest] = &l.addrs[to.index()][..]
                                && over(dest, &place)
                                && let [src] = &l.addrs[from.index()][..]
                            {
                                let src = extend(src, &place.steps[dest.steps.len()..], false);
                                if !exact(&src) {
                                    unknown = true;
                                    break;
                                }
                                work.push(Query::Word {
                                    block,
                                    end: k,
                                    place: src,
                                });
                                found = true;
                                break;
                            }
                            own.acts(m, inst, &mut acts);
                            if acts.iter().any(|a| match *a {
                                Act::Drop(a)
                                | Act::Mutate(a)
                                | Act::Refill(a)
                                | Act::Write(a)
                                | Act::Retag(a, _)
                                | Act::ResultWrite(a)
                                | Act::Invalidate(a) => {
                                    l.addrs[a.index()].iter().any(|p| overlap(p, &place))
                                }
                                _ => false,
                            }) {
                                unknown = true;
                                break;
                            }
                        }
                        if unknown {
                            break;
                        }
                        if !found {
                            if block == 0
                                && formal_words.contains(&place.root)
                                && place.steps.is_empty()
                            {
                                push(&mut result, place.root - own.slots);
                                continue;
                            }
                            if block == 0 || previous[block].is_empty() {
                                unknown = true;
                                break;
                            }
                            scratch.reserve(&mut work, previous[block].len())?;
                            work.extend(previous[block].iter().map(|&(block, end)| Query::Word {
                                block,
                                end,
                                place: place.clone(),
                            }));
                        }
                    }
                }
            }
            if unknown || result.is_empty() {
                result.clear();
                scratch.reserve(
                    &mut result,
                    b.values
                        .iter()
                        .enumerate()
                        .filter(|(v, _)| token(*v))
                        .count()
                        + 1,
                )?;
                result.extend((0..b.values.len()).filter(|&v| token(v)));
                result.push(b.values.len());
            }
            by_value.insert(original, result);
        }
        Ok(Self { by_value })
    }
}
