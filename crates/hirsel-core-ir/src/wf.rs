use crate::decode::{Debit, DecodeBudget, DecodeLimit};
use crate::*;

mod carrier;

mod alloc_size;
mod available;
mod closed;
mod columns;
use columns::field_wf;
mod constant;
mod descriptor;
mod entry;
pub use entry::{entry_params, entry_params_mut};
mod error;
use error::refuse;
pub use error::{Error, Refusal, RefusalKind};
pub(crate) mod facts;
mod frame;
mod frozen_locator;
#[cfg(test)]
pub(crate) mod guard_kill;
mod ledger;
pub mod metering;
mod own;
pub(crate) mod own_flow;
mod own_names;
mod permission;
pub(crate) mod places;
pub mod private_kernel;
mod raised;
mod roots;
mod signatures;
mod simd;
mod writers;
mod written;

type R = Result<(), String>;

#[cfg_attr(test, track_caller)]
fn need(ok: bool, msg: impl FnOnce() -> String) -> R {
    #[cfg(test)]
    let ok = ok || guard_kill::silenced(std::panic::Location::caller());
    if ok { Ok(()) } else { Err(msg()) }
}

pub use metering::{metering_strict_with_budget, metering_with_budget, module, specialized_unit};
pub use metering::{metering_with_budget as module_with_budget, specialized_module};

fn structural(m: &Module, budget: &Debit<'_>, specialized: bool) -> Result<(), Error> {
    let scratch = budget.scratch();
    scratch.check()?;
    scratch.allocation::<(&String, usize)>(m.types.len().saturating_mul(2))?;
    let mut closed = std::collections::HashMap::new();
    let mut duplicates = Vec::new();
    for (row, shape) in m
        .types
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.name.contains('$'))
    {
        scratch.check()?;
        if let Some(first) = closed.insert(&shape.name, row) {
            scratch.reserve(&mut duplicates, 1)?;
            duplicates.push(format!("t{first}/t{row} {}", shape.name));
        }
    }
    need(duplicates.is_empty(), || {
        format!("duplicate closed type rows: {}", duplicates.join("; "))
    })
    .map_err(Error::Invalid)?;
    let mut failures = None;
    for (i, t) in m.types.iter().enumerate() {
        scratch.check()?;
        let scoped = t.repr == hirsel_core_layout::Repr::Scoped;
        if let hirsel_core_layout::Carried::Value(Ty::Ptr(pt)) = t.carried {
            let p = m.pointees.get(pt.index()).ok_or_else(|| {
                Error::Invalid(format!("t{i}: unknown carried pointee p{}", pt.0))
            })?;
            need(!p.is_static(), || {
                format!("t{i}: static pointee p{} is not allowed in carried", pt.0)
            })
            .map_err(Error::Invalid)?;
        }
        let fields = match &t.body {
            hirsel_core_layout::Body::Record(f) => f.iter().collect::<Vec<_>>(),
            hirsel_core_layout::Body::Variant(c) => c.iter().flat_map(|c| &c.fields).collect(),
        };
        for field in fields {
            field_wf(
                &m.types,
                m.signatures.len(),
                &m.pointees,
                scoped,
                &field.ty,
                &scratch,
            )?;
        }
        if let Some(held) = &t.held {
            field_wf(
                &m.types,
                m.signatures.len(),
                &m.pointees,
                scoped,
                held,
                &scratch,
            )?;
        }
        if let Some(f) = t.finalizer {
            let params = signatures::unit_params(m, f.0);
            let resource = Pointee::Node(hirsel_core_layout::FieldTy::Inline(TypeRef(i as u32)));
            let place = PlaceTy::Declared(TypeId(i as u32));
            let sig_ok = if t.repr == hirsel_core_layout::Repr::Resource {
                matches!(params, Some([Param::Borrow { pt, loan: Loan::Mut }])
                    if m.pointees.get(pt.index()) == Some(&resource))
            } else {
                params
                    == Some(
                        &[Param::Address {
                            place,
                            loan: Loan::Mut,
                        }][..],
                    )
            };
            need(sig_ok, || {
                if t.repr == hirsel_core_layout::Repr::Resource {
                    format!(
                        "t{i}: finalizer signature does not match (borrow mut(node t{i})) -> ()"
                    )
                } else {
                    format!("t{i}: finalizer signature does not match (&mut t{i}) -> ()")
                }
            })
            .map_err(Error::Invalid)?;
            if t.repr != hirsel_core_layout::Repr::Resource
                && m.functions[f.0 as usize].body.is_some()
            {
                if failures.is_none() {
                    let values: usize = m
                        .functions
                        .iter()
                        .filter_map(|f| f.body.as_ref().map(|b| b.values.len()))
                        .sum();
                    scratch.allocation::<Option<u64>>(values)?;
                    scratch.allocation::<bool>(m.functions.len())?;
                    scratch.allocation::<usize>(m.functions.len().saturating_mul(4))?;
                    failures = Some(crate::failure::Failures::new(m));
                }
                let failures = failures.as_ref().unwrap();
                need(!failures.may_fail[f.0 as usize], || {
                    format!("t{i}: an own row's finalizer may fail; it must only move slots")
                })
                .map_err(Error::Invalid)?;
            }
        }
        if let Some(f) = t.clone {
            let place = PlaceTy::Declared(TypeId(i as u32));
            let [from, to] = [Loan::View, Loan::Mut].map(|loan| Param::Address { place, loan });
            let sig_ok = signatures::unit_params(m, f.0) == Some(&[from, to][..]);
            need(sig_ok, || {
                format!("t{i}: clone body signature does not match (&view t{i}, &mut t{i}) -> ()")
            })
            .map_err(Error::Invalid)?;
            need(t.repr == hirsel_core_layout::Repr::Own, || {
                format!("t{i}: a clone body sits on an own row")
            })
            .map_err(Error::Invalid)?;
        }
        for f in [t.codec, t.key_codec].into_iter().flatten() {
            let sig = m
                .functions
                .get(f.0 as usize)
                .and_then(|f| m.signatures.get(f.signature.index()));
            need(
                sig.is_some_and(|s| {
                    s.params.is_empty() && s.results.is_empty() && s.dest.is_some()
                }),
                || format!("t{i}: codec maker must return its codec and take no arguments"),
            )
            .map_err(Error::Invalid)?;
        }
    }
    let layout_scratch = scratch.scratch();
    let mut layouts = own_names::Layouts::new(m, &layout_scratch);
    signatures::check_signatures(m, layouts.recipes()?, &scratch, specialized)?;
    for (i, f) in m.functions.iter().enumerate() {
        scratch.check()?;
        need(f.instance.index() < m.instances.len(), || {
            format!("f{i}: unknown instance")
        })
        .map_err(Error::Invalid)?;
        need(f.signature.index() < m.signatures.len(), || {
            format!("f{i}: unknown signature")
        })
        .map_err(Error::Invalid)?;
        let k = &m.instances[f.instance.index()];
        let closed = !k.arguments.is_empty()
            && k.arguments.iter().all(|t| {
                m.types
                    .get(t.index())
                    .is_some_and(|t| !t.name.contains('$'))
            });
        let of = k.definition.package_is("std", "1")
            && k.definition.0.modules == ["codec"]
            && k.definition.0.name == "of";
        need(!(of && closed), || {
            format!("f{i}: `std.codec.of` is never an instance")
        })
        .map_err(Error::Invalid)?;
        if let Some(b) = &f.body {
            body_with_layouts(
                m,
                &m.signatures[f.signature.index()],
                b,
                &mut layouts,
                &scratch,
            )
            .map_err(|e| e.within(format_args!("f{i}")))?;
            if !crate::source::inherits_site(&m.instances[f.instance.index()]) {
                let in_core = |a: &Option<Anchor>| {
                    a.is_some_and(|a| m.items[a.item.index()].package_is("core", "1"))
                };
                let insts = b.insts.iter().zip(&b.inst_anchors);
                let raises = b.blocks.iter().zip(&b.terminators);
                need(
                    !insts.into_iter().any(|(x, a)| x.can_fail(b) && in_core(a))
                        && !raises.into_iter().any(|(k, t)| {
                            matches!(t, Terminator::Raise { .. }) && in_core(&k.anchor)
                        }),
                    || {
                        format!(
                            "f{i}: a failure point anchored in core in a body that does not \
                             inherit its caller's site (SITES 6(b))"
                        )
                    },
                )
                .map_err(Error::Invalid)?;
            }
        }
    }
    Ok(())
}

struct Ctx<'a> {
    m: &'a Module,
    b: &'a Body,
    recipes: &'a [hirsel_core_layout::RecipeRow],
    defined: Vec<u32>,
    views: Vec<(ValueId, Loan)>,
    roots: roots::Roots,
    ats: Vec<places::Walked>,
    disagrees: Vec<Option<String>>,
    null_consts: Vec<bool>,
}

impl Ctx<'_> {
    fn ty(&self, v: ValueId) -> Result<Ty, String> {
        self.b
            .values
            .get(v.index())
            .copied()
            .ok_or_else(|| format!("v{} out of range", v.0))
    }
    fn ptr_pointee(&self, v: ValueId) -> Result<&Pointee, String> {
        let Ty::Ptr(pt) = self.ty(v)? else {
            return Err(format!("v{} is not a pointer", v.0));
        };
        self.m
            .pointees
            .get(pt.index())
            .ok_or_else(|| format!("v{}: unknown pointee p{}", v.0, pt.0))
    }
    fn def(&mut self, v: ValueId) -> R {
        self.ty(v)?;
        self.defined[v.index()] += 1;
        Ok(())
    }
    fn block(&self, b: BlockId) -> R {
        need(b.index() < self.b.blocks.len(), || {
            format!("b{} out of range", b.0)
        })
    }
    fn fail(&self, f: Option<BlockId>, can_fail: bool) -> R {
        need(f.is_none() || can_fail, || {
            "failure block on an operation that cannot fail".into()
        })?;
        if let Some(f) = f {
            self.block(f)?;
            need(self.b.blocks[f.index()].params.len == 0, || {
                format!("failure block b{} has parameters", f.0)
            })?;
        }
        Ok(())
    }
    fn vals(&self, r: PoolRange<ValueId>) -> Result<&[ValueId], String> {
        r.get(&self.b.pools.values)
            .ok_or_else(|| "value range out of pool".into())
    }
    fn edge(&self, e: EdgeId) -> R {
        let edge = self
            .b
            .edges
            .get(e.index())
            .ok_or_else(|| format!("edge {} out of range", e.0))?;
        self.block(edge.target)?;
        let params = self.vals(self.b.blocks[edge.target.index()].params)?;
        let args = self.vals(edge.args)?;
        need(params.len() == args.len(), || {
            format!("edge to b{}: arity", edge.target.0)
        })?;
        for (p, a) in params.iter().zip(args) {
            need(self.ty(*p)? == self.ty(*a)?, || {
                format!("edge to b{}: v{} has the wrong type", edge.target.0, a.0)
            })?;
        }
        Ok(())
    }
    fn tid(&self, t: TypeId) -> R {
        need(t.index() < self.m.types.len(), || {
            format!("t{} out of range", t.0)
        })
    }
    fn is(&self, v: ValueId, t: Ty) -> R {
        need(self.ty(v)? == t, || format!("v{} is not {t:?}", v.0))
    }
    fn cases(&self, a: AddressId) -> Result<usize, String> {
        let ty = self
            .b
            .addresses
            .get(a.index())
            .map(|a| a.ty)
            .ok_or_else(|| format!("a{} out of range", a.0))?;
        let PlaceTy::Declared(t) = ty else {
            return Err(format!("a{}: case of a scalar place", a.0));
        };
        let walked = &self.ats[a.index()].at;
        let ok = match walked {
            places::At::Declared(w) => *w == t,
            _ => {
                self.place(a).is_ok()
                    && matches!(places::unwrap(self.m, walked.clone()), places::At::Declared(w) if w == t)
            }
        };
        need(ok, || {
            format!("a{}: case requires a declared variant payload", a.0)
        })?;
        let shape = self.m.types.get(t.index()).ok_or("unknown type")?;
        match (&shape.body, shape.repr) {
            (_, hirsel_core_layout::Repr::Compact(_)) => {
                Err(format!("a{}: compact variants are read through views", a.0))
            }
            (hirsel_core_layout::Body::Variant(c), _) => Ok(c.len()),
            _ => Err(format!("a{}: case of a record", a.0)),
        }
    }
    fn writes(&self, a: AddressId) -> R {
        need(!self.ats.get(a.index()).is_some_and(|w| w.readonly), || {
            format!("a{}: writes a read-only place", a.0)
        })?;
        let loan = match self.root(a) {
            Some((AddressBase::Value(v), path)) if !path.contains(&Step::Deref) => {
                self.views.iter().find(|&&(w, _)| w == v).map(|&(_, l)| l)
            }
            _ => None,
        };
        need(loan.is_none(), || {
            format!(
                "a{}: writes a {} parameter's place",
                a.0,
                crate::text::loan_word(loan.unwrap())
            )
        })
    }
    fn drops(&self, a: AddressId) -> R {
        match self.root(a) {
            Some((AddressBase::Value(v), _))
                if self.views.iter().any(|&(w, l)| w == v && l == Loan::Take) =>
            {
                Ok(())
            }
            _ => self.writes(a),
        }
    }
}

pub fn body(m: &Module, sig: &Signature, b: &Body) -> R {
    body_with_budget(m, sig, b, &DecodeBudget::built().debit()).map_err(|e| e.to_string())
}

pub fn body_with_budget(
    m: &Module,
    sig: &Signature,
    b: &Body,
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let layout_scratch = budget.scratch();
    let mut layouts = own_names::Layouts::new(m, &layout_scratch);
    body_with_layouts(m, sig, b, &mut layouts, budget)
}

fn body_with_layouts(
    m: &Module,
    sig: &Signature,
    b: &Body,
    layouts: &mut own_names::Layouts<'_, '_>,
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let scratch = budget.scratch();
    scratch.check()?;
    let entry_values = b
        .blocks
        .first()
        .and_then(|k| k.params.get(&b.pools.values))
        .unwrap_or_default();
    let skip = usize::from(sig.dest.is_some());
    scratch.allocation::<(ValueId, Loan)>(sig.params.len())?;
    let views = sig
        .params
        .iter()
        .zip(entry_values.iter().skip(skip))
        .filter_map(|(p, v)| match p {
            Param::Address {
                loan: loan @ (Loan::View | Loan::Take),
                ..
            } => Some((*v, *loan)),
            _ => None,
        })
        .collect();
    let recipes = layouts.recipes()?;
    let mut defined = Vec::new();
    scratch.reserve(&mut defined, b.values.len())?;
    defined.resize(b.values.len(), 0);
    let mut null_consts = Vec::new();
    scratch.reserve(&mut null_consts, b.values.len())?;
    null_consts.resize(b.values.len(), false);
    for inst in &b.insts {
        if let Inst::Const { result, bits: 0 } = *inst
            && let Some(slot) = null_consts.get_mut(result.index())
        {
            *slot = true;
        }
    }
    let mut c = Ctx {
        m,
        b,
        recipes,
        defined,
        views,
        roots: roots::Roots::default(),
        ats: Vec::new(),
        disagrees: Vec::new(),
        null_consts,
    };
    for (vi, ty) in b.values.iter().enumerate() {
        if let Ty::Ptr(pt) = *ty {
            need(pt.index() < m.pointees.len(), || {
                format!("v{vi}: unknown pointee p{}", pt.0)
            })
            .map_err(Error::Invalid)?;
        }
    }
    need(!b.blocks.is_empty(), || "no entry block".into()).map_err(Error::Invalid)?;
    need(b.terminators.len() == b.blocks.len(), || {
        "terminators not parallel to blocks".into()
    })
    .map_err(Error::Invalid)?;
    need(b.inst_anchors.len() == b.insts.len(), || {
        "anchors not parallel to instructions".into()
    })
    .map_err(Error::Invalid)?;
    let anchors = b
        .inst_anchors
        .iter()
        .chain(b.blocks.iter().map(|k| &k.anchor))
        .flatten();
    for a in anchors {
        need(a.item.index() < m.items.len() && a.start <= a.end, || {
            "bad anchor".into()
        })
        .map_err(Error::Invalid)?;
    }
    for (i, (k, t)) in b.blocks.iter().zip(&b.terminators).enumerate() {
        need(
            !k.decision
                || (k.anchor.is_some()
                    && matches!(t, Terminator::Branch { .. } | Terminator::Switch { .. })),
            || format!("b{i}: a decision without an anchored branch or switch"),
        )
        .map_err(Error::Invalid)?;
    }
    for t in &b.slots {
        match *t {
            PlaceTy::Declared(t) => {
                need(t.index() < m.types.len(), || "slot of unknown type".into())
                    .map_err(Error::Invalid)?;
            }
            PlaceTy::Value(Ty::Ptr(pt)) => {
                need(pt.index() < m.pointees.len(), || {
                    "slot of unknown pointee".into()
                })
                .map_err(Error::Invalid)?;
            }
            PlaceTy::Value(_) => {}
        }
    }
    let mut ats = Vec::new();
    scratch.reserve(&mut ats, b.addresses.len())?;
    for (i, a) in b.addresses.iter().enumerate() {
        scratch.check()?;
        match a.ty {
            PlaceTy::Declared(t) => {
                need(t.index() < m.types.len(), || {
                    format!("a{i}: unknown type t{}", t.0)
                })
                .map_err(Error::Invalid)?;
            }
            PlaceTy::Value(Ty::Ptr(pt)) => {
                need(pt.index() < m.pointees.len(), || {
                    format!("a{i}: unknown pointee p{}", pt.0)
                })
                .map_err(Error::Invalid)?;
            }
            PlaceTy::Value(_) => {}
        }
        match a.base {
            AddressBase::Slot(s) => {
                need(s.index() < b.slots.len(), || format!("a{i}: unknown slot"))
                    .map_err(Error::Invalid)?
            }
            AddressBase::Value(_) => {}
            AddressBase::Address(x) => need(x.index() < i, || {
                format!("a{i}: base address must come first")
            })
            .map_err(Error::Invalid)?,
        }
        places::address(m, b, &mut ats, i, a, |_, _, _| {}).map_err(Error::Invalid)?;
    }
    places::disagreements(m, b, &ats, &mut c.disagrees, &scratch)?;
    c.roots = roots::Roots::new(b, &ats, &scratch)?;
    c.ats = ats;
    c.chains(&scratch)?;
    let entry: Vec<Ty> = c
        .vals(b.blocks[0].params)
        .map_err(Error::Invalid)?
        .iter()
        .map(|v| c.ty(*v))
        .collect::<Result<_, _>>()
        .map_err(Error::Invalid)?;
    need(entry == entry_params(m, sig), || {
        "entry parameters differ from the signature".into()
    })
    .map_err(Error::Invalid)?;
    let mut next = 0u32;
    for (bi, block) in b.blocks.iter().enumerate() {
        scratch.check()?;
        need(block.insts.start == next, || {
            format!("b{bi}: instructions not contiguous")
        })
        .map_err(Error::Invalid)?;
        next += block.insts.len;
        for v in c.vals(block.params).map_err(Error::Invalid)?.to_vec() {
            c.def(v).map_err(Error::Invalid)?;
        }
        for inst in block
            .insts
            .get(&b.insts)
            .ok_or_else(|| Error::Invalid("instructions out of range".into()))?
        {
            if let Inst::Alloc {
                kind: AllocKind::Own { edge },
                ..
            } = inst
            {
                field_wf(
                    &m.types,
                    m.signatures.len(),
                    &m.pointees,
                    false,
                    edge,
                    &scratch,
                )?;
            }
            if let Inst::Carrier {
                to,
                kind: CarrierKind::StaticLocator { data, at },
            } = *inst
            {
                frozen_locator::check(&c, to, data, at, &scratch)?;
            }
            inst_wf(&mut c, inst).map_err(|e| Error::Invalid(format!("b{bi}: {e}")))?;
        }
        let insts = block.insts.get(&b.insts).unwrap_or_default();
        let never_at = insts.iter().position(|i| match i {
            Inst::Call { call } => b
                .calls
                .get(call.index())
                .and_then(|s| m.signatures.get(s.signature.index()))
                .is_some_and(|s| s.never),
            _ => false,
        });
        let unreachable = matches!(b.terminators[bi], Terminator::Unreachable);
        need(
            never_at.is_none_or(|i| i + 1 == insts.len() && unreachable),
            || format!("b{bi}: a never call must end its block, before unreachable"),
        )
        .map_err(Error::Invalid)?;
        match &b.terminators[bi] {
            Terminator::Jump(e) => c.edge(*e).map_err(Error::Invalid)?,
            Terminator::Branch { condition, yes, no } => {
                need(
                    c.ty(*condition).map_err(Error::Invalid)? == Ty::Scalar(Scalar::Bool),
                    || format!("b{bi}: branch on a non-bool"),
                )
                .map_err(Error::Invalid)?;
                c.edge(*yes).map_err(Error::Invalid)?;
                c.edge(*no).map_err(Error::Invalid)?;
            }
            Terminator::Switch {
                value,
                arms,
                otherwise,
            } => {
                need(
                    c.ty(*value).map_err(Error::Invalid)?.int().is_some(),
                    || format!("b{bi}: switch on a non-integer"),
                )
                .map_err(Error::Invalid)?;
                let arms = arms
                    .get(&b.pools.arms)
                    .ok_or_else(|| Error::Invalid("arms out of pool".into()))?;
                for (k, a) in arms.iter().enumerate() {
                    need(arms[..k].iter().all(|x| x.value != a.value), || {
                        format!("b{bi}: duplicate arm")
                    })
                    .map_err(Error::Invalid)?;
                    c.edge(a.edge).map_err(Error::Invalid)?;
                }
                c.edge(*otherwise).map_err(Error::Invalid)?;
            }
            Terminator::Raise { cause, cleanup } => c.raise(*cause, *cleanup, bi)?,
            Terminator::Propagate | Terminator::Unreachable => {}
            Terminator::Return(r) => {
                need(!sig.never, || format!("b{bi}: a never function returns"))
                    .map_err(Error::Invalid)?;
                let types: Vec<Ty> = c
                    .vals(*r)
                    .map_err(Error::Invalid)?
                    .iter()
                    .map(|v| c.ty(*v))
                    .collect::<Result<_, _>>()
                    .map_err(Error::Invalid)?;
                need(
                    types.iter().copied().eq(sig.results.iter().map(|r| r.ty())),
                    || format!("b{bi}: return differs from the signature"),
                )
                .map_err(Error::Invalid)?;
            }
        }
    }
    need(next as usize == b.insts.len(), || {
        "instructions outside every block".into()
    })
    .map_err(Error::Invalid)?;
    let twice = c.defined.iter().position(|n| *n != 1);
    need(twice.is_none(), || {
        let v = twice.unwrap_or_default();
        format!("v{v} defined {} times", c.defined[v])
    })
    .map_err(Error::Invalid)?;
    writers::body(m, sig, b, &scratch)?;
    let ats = c.ats;
    let roots = c.roots;
    drop(scratch);
    alloc_size::check(m, b, layouts.recipes()?, budget)?;
    no_catch(b, budget)?;
    available::check(b, budget)?;
    frame::obligations(m, b, budget)?;
    written::check(m, b, budget)?;
    let ledger = facts::check(m, sig, b, &ats, &roots, layouts.recipes()?, budget)?;
    own_flow::check(m, sig, b, &ats, layouts, budget)?;
    ledger::check(b, &ledger, budget)?;
    own_flow::ended(b, &m.signatures, budget)
}

#[cfg(test)]
pub(crate) fn ledger_of(
    m: &Module,
    sig: &Signature,
    b: &Body,
    ats: &[places::Walked],
    layouts: &mut own_names::Layouts<'_, '_>,
    budget: &Debit<'_>,
) -> Result<facts::Ledger, Error> {
    let roots = roots::Roots::new(b, ats, &budget.scratch())?;
    facts::check(m, sig, b, ats, &roots, layouts.recipes()?, budget)
}

fn handler(b: &Body, bi: usize) -> bool {
    let insts = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
    insts.iter().position(|i| catch(b, i)) == Some(0)
}
fn catch(b: &Body, i: &Inst) -> bool {
    matches!(*i, Inst::Call { call } if b.calls[call.index()].callee == Callee::Runtime(RtOp::IsolateCatch))
}

fn step_catch(b: &Body, bi: usize) -> Option<ValueId> {
    let Inst::Call { call } = *b.blocks[bi].insts.get(&b.insts)?.last()? else {
        return None;
    };
    let site = &b.calls[call.index()];
    (site.callee == Callee::Runtime(RtOp::StepCatch))
        .then(|| {
            site.results
                .get(&b.pools.values)
                .and_then(|v| v.first())
                .copied()
        })
        .flatten()
}

fn no_catch(b: &Body, budget: &Debit<'_>) -> Result<(), Error> {
    let scratch = budget.scratch();
    scratch.check()?;
    for bi in 0..b.blocks.len() {
        let insts = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        need(insts.iter().skip(1).all(|i| !catch(b, i)), || {
            format!("b{bi}: rt.isolate_catch is not the block's first instruction")
        })
        .map_err(Error::Invalid)?;
    }
    for e in &b.edges {
        need(!handler(b, e.target.index()), || {
            format!("b{}: a handler entered by an edge", e.target.0)
        })
        .map_err(Error::Invalid)?;
    }
    need(b.blocks.is_empty() || !handler(b, 0), || {
        "the entry block is a handler".into()
    })
    .map_err(Error::Invalid)?;
    let mut normal = Vec::new();
    scratch.reserve(&mut normal, b.blocks.len())?;
    normal.resize(b.blocks.len(), false);
    let mut ordinary = Vec::new();
    scratch.reserve(&mut ordinary, b.blocks.len())?;
    ordinary.push(BlockId(0));
    while let Some(block) = ordinary.pop() {
        scratch.check()?;
        if b.blocks.is_empty() || std::mem::replace(&mut normal[block.index()], true) {
            continue;
        }
        need(step_catch(b, block.index()).is_none(), || {
            format!("b{}: a step handler entered normally", block.0)
        })
        .map_err(Error::Invalid)?;
        if !matches!(b.terminators[block.index()], Terminator::Raise { .. }) {
            let next = successors_of_terminator(b, block.index());
            scratch.reserve(&mut ordinary, next.len())?;
            ordinary.extend(next.into_iter().map(|i| BlockId(i as u32)));
        }
    }
    let mut seen = Vec::new();
    scratch.reserve(&mut seen, b.blocks.len())?;
    seen.resize(b.blocks.len(), false);
    let mut work: Vec<BlockId> = Vec::new();
    for bi in 0..b.blocks.len() {
        scratch.check()?;
        let raise = match b.terminators[bi] {
            Terminator::Raise { cleanup, .. } => cleanup,
            _ => None,
        };
        let insts = b.blocks[bi].insts.get(&b.insts).unwrap_or_default();
        for f in insts.iter().filter_map(|i| i.fail(b)).chain(raise) {
            scratch.reserve(&mut work, 1)?;
            work.push(f);
        }
    }
    while let Some(k) = work.pop() {
        scratch.check()?;
        if std::mem::replace(&mut seen[k.index()], true) || handler(b, k.index()) {
            continue;
        }
        if let Some(result) = step_catch(b, k.index()) {
            let Terminator::Branch { condition, no, .. } = b.terminators[k.index()] else {
                return Err(Error::Invalid(format!(
                    "b{}: step catch must branch on its result",
                    k.0
                )));
            };
            need(condition == result, || {
                format!("b{}: step catch branches on another value", k.0)
            })
            .map_err(Error::Invalid)?;
            scratch.reserve(&mut work, 1)?;
            work.push(b.edges[no.index()].target);
            continue;
        }
        need(
            !matches!(b.terminators[k.index()], Terminator::Return(_)),
            || format!("failure path reaches the return of b{}", k.0),
        )
        .map_err(Error::Invalid)?;
        let next = successors(b, k.index());
        scratch.reserve(&mut work, next.len())?;
        work.extend(next);
    }
    Ok(())
}

fn inst_wf(c: &mut Ctx, inst: &Inst) -> R {
    let bool_ty = Ty::Scalar(Scalar::Bool);
    match *inst {
        Inst::Simd { .. }
        | Inst::SimdTernary { .. }
        | Inst::SimdShuffle { .. }
        | Inst::SimdExtract { .. }
        | Inst::PutLanes { .. } => simd::instruction(c, inst),
        Inst::Const { result, bits } => constant::constant(c, result, bits),
        Inst::LayoutConst { result, ref query } => {
            c.def(result)?;
            struct Check {
                types: usize,
                sigs: usize,
                pointees: usize,
                ok: bool,
            }
            impl hirsel_core_layout::RefMap for Check {
                fn ty(&mut self, t: TypeRef) -> TypeRef {
                    self.ok &= t.index() < self.types;
                    t
                }
                fn sig(&mut self, s: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
                    self.ok &= s.index() < self.sigs;
                    s
                }
                fn pointee(&mut self, p: hirsel_core_layout::PtRef) -> hirsel_core_layout::PtRef {
                    self.ok &= p.index() < self.pointees;
                    p
                }
            }
            let mut check = Check {
                types: c.m.types.len(),
                sigs: c.m.signatures.len(),
                pointees: c.m.pointees.len(),
                ok: true,
            };
            query.clone().map_refs(&mut check);
            need(check.ok && c.ty(result)? == Ty::Scalar(Scalar::U64), || {
                "bad layout constant".into()
            })
        }
        Inst::ReadStatic { result, data } => {
            c.def(result)?;
            need(
                data.index() < c.m.statics.len()
                    && *c.ptr_pointee(result)? == Pointee::Static(data),
                || "bad static read".into(),
            )
        }
        Inst::FunctionRef { result, function } => {
            c.def(result)?;
            let sig =
                c.m.functions
                    .get(function.index())
                    .map(|f| f.signature)
                    .ok_or_else(|| "bad function reference".to_string())?;
            let got = c.ptr_pointee(result)?;
            need(*got == Pointee::Function(sig), || {
                format!(
                    "bad function reference: f{} has g{} ({:?}), v{} has {:?}",
                    function.0,
                    sig.0,
                    c.m.signatures.get(sig.index()),
                    result.0,
                    got
                )
            })
        }
        Inst::DescriptorRef { .. } => descriptor::descriptor_ref(c, inst),
        Inst::CompactWidth { result, word, ty } => {
            c.def(result)?;
            need(c.m.types.get(ty.index()).is_some(), || {
                "unknown type".into()
            })?;
            c.is(word, Ty::Scalar(Scalar::U64))?;
            c.is(result, Ty::Scalar(Scalar::U64))
        }
        Inst::Unary {
            result,
            op,
            operand,
            fail,
        } => {
            c.def(result)?;
            let t = c.ty(operand)?;
            need(t == c.ty(result)?, || "unary result type".into())?;
            let ok = match op {
                UnaryOp::Not => t == bool_ty,
                UnaryOp::BitNot => t.int().is_some(),
                UnaryOp::Neg => t.is_float() || t.int().is_some_and(|(signed, _)| signed),
            };
            need(ok, || format!("{op:?} on {t:?}"))?;
            c.fail(fail, op == UnaryOp::Neg && t.int().is_some())
        }
        Inst::Binary {
            result,
            op,
            left,
            right,
            fail,
        } => {
            c.def(result)?;
            let t = c.ty(left)?;
            need(t == c.ty(right)? && t == c.ty(result)?, || {
                "binary operand types".into()
            })?;
            let integer = t.int().is_some();
            let ok = match op {
                BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => integer || t == bool_ty,
                BinaryOp::MinNumber | BinaryOp::MaxNumber => t.is_float(),
                BinaryOp::MulHigh => t == Ty::Scalar(Scalar::U64),
                BinaryOp::Min
                | BinaryOp::Max
                | BinaryOp::Add
                | BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div => integer || t.is_float(),
                _ => integer,
            };
            need(ok, || format!("{op:?} on {t:?}"))?;
            c.fail(fail, op.can_fail(t))
        }
        Inst::Compare {
            result,
            op,
            left,
            right,
        } => {
            c.def(result)?;
            let t = c.ty(left)?;
            need(t == c.ty(right)? && c.ty(result)? == bool_ty, || {
                "compare types".into()
            })?;
            need(
                !matches!(t, Ty::Vector(_))
                    && (!matches!(t, Ty::Ptr(_)) || matches!(op, CompareOp::Eq | CompareOp::Ne)),
                || "ordered pointer compare".into(),
            )
        }
        Inst::Convert {
            result,
            flag,
            operand,
            mode,
        } => {
            c.def(result)?;
            if let Some(f) = flag {
                c.def(f)?;
            }
            let (from, to) = (c.ty(operand)?, c.ty(result)?);
            let flag_ty = flag.map(|f| c.ty(f)).transpose()?;
            let (char_ty, u32_ty) = (Ty::Scalar(Scalar::Char), Ty::Scalar(Scalar::U32));
            let ok = match mode {
                _ if from == char_ty || to == char_ty => match mode {
                    ConvertMode::Widen => (from, to, flag_ty) == (char_ty, u32_ty, None),
                    ConvertMode::TryNarrow => {
                        (from, to, flag_ty) == (u32_ty, char_ty, Some(bool_ty))
                    }
                    _ => false,
                },
                ConvertMode::Widen | ConvertMode::Truncate => match (from.int(), to.int(), flag_ty)
                {
                    (Some((fs, a)), Some((ts, b)), None) if mode == ConvertMode::Widen => {
                        (fs == ts && a <= b) || (!fs && ts && a < b)
                    }
                    (Some(_), Some((_, b)), None) => b <= from.int().map_or(0, |(_, a)| a),
                    _ => false,
                },
                ConvertMode::TryNarrow => {
                    from.int().is_some() && to.int().is_some() && flag_ty == Some(bool_ty)
                }
                ConvertMode::FloatToInt => {
                    from.is_float() && to.int().is_some() && flag_ty == Some(Ty::Scalar(Scalar::U8))
                }
                ConvertMode::IntToFloat => {
                    from.int().is_some() && to.is_float() && flag_ty.is_none()
                }
                ConvertMode::FloatResize => {
                    from.is_float() && to.is_float() && from != to && flag_ty.is_none()
                }
                ConvertMode::Reinterpret => {
                    let pair = [(Scalar::F32, Scalar::U32), (Scalar::F64, Scalar::U64)];
                    flag_ty.is_none()
                        && pair.iter().any(|&(f, u)| {
                            (from, to) == (Ty::Scalar(f), Ty::Scalar(u))
                                || (from, to) == (Ty::Scalar(u), Ty::Scalar(f))
                        })
                }
                ConvertMode::PtrToInt => {
                    matches!(from, Ty::Ptr(pt) if !matches!(c.m.pointees[pt.index()], Pointee::Writer(_)))
                        && to == Ty::Scalar(Scalar::U64)
                        && flag_ty.is_none()
                }
            };
            need(ok, || format!("{mode:?} from {from:?} to {to:?}"))
        }
        Inst::IntArith {
            result,
            flag,
            op,
            mode,
            left,
            right,
        } => {
            need(op != ArithOp::Div || mode == ArithMode::Checked, || {
                "div is checked only".into()
            })?;
            c.def(result)?;
            if let Some(f) = flag {
                c.def(f)?;
                need(c.ty(f)? == bool_ty, || "checked flag is not bool".into())?;
            }
            let t = c.ty(left)?;
            need(
                t.int().is_some() && t == c.ty(right)? && t == c.ty(result)?,
                || "int arith types".into(),
            )?;
            need(flag.is_some() == (mode == ArithMode::Checked), || {
                "flag iff checked".into()
            })
        }
        Inst::MulAdd {
            result,
            left,
            right,
            addend,
        } => {
            c.def(result)?;
            let t = c.ty(result)?;
            need(
                t.is_float() && [left, right, addend].iter().all(|v| c.ty(*v) == Ok(t)),
                || "mul_add types".into(),
            )
        }
        Inst::ScalarUnary {
            result,
            op,
            operand,
        } => {
            c.def(result)?;
            let t = c.ty(operand)?;
            let kind = if op.is_float() {
                t.is_float()
            } else {
                t.int().is_some()
            };
            need(kind && t == c.ty(result)?, || format!("{op:?} on {t:?}"))
        }
        Inst::Address { address, fail } => {
            need(address.index() < c.b.addresses.len(), || {
                format!("a{} out of range", address.0)
            })?;
            c.fail(fail, inst.can_fail(c.b))
        }
        Inst::Read {
            result,
            address,
            mode,
        } => places::read(c, result, address, mode),
        Inst::Store { address, value } => {
            c.writes(address)?;
            let info = &c.b.addresses[address.index()];
            let steps = info.steps.get(&c.b.pools.steps).unwrap_or_default();
            let word = matches!(steps.last(), Some(Step::Seq(SeqWord::Data | SeqWord::Cap)));
            need(!word, || {
                format!(
                    "a{}: carrier data and cap words are written only by carrier or grow",
                    address.0
                )
            })?;
            need(c.place(address)? == PlaceTy::Value(c.ty(value)?), || {
                "store type".into()
            })
        }
        Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
            need(slot.index() < c.b.slots.len(), || "unknown slot".into())
        }
        Inst::UpdateMask {
            result,
            mask,
            field,
            initialized: _,
        } => {
            c.def(result)?;
            let t = c.ty(mask)?;
            let width = t.int().map_or(0, |(_, w)| w);
            need(t == c.ty(result)? && field < width, || {
                "mask field outside its word".into()
            })
        }
        Inst::Alloc {
            result,
            available,
            region_entry,
            ref kind,
            place,
            charge,
            overflow,
            size,
            align,
        } => {
            c.def(result)?;
            c.def(available)?;
            if let Some(token) = region_entry {
                need(matches!(place, AllocPlace::Region(_)), || {
                    "payer-entry output requires a region allocation".into()
                })?;
                c.def(token)?;
                c.is(token, Ty::Scalar(Scalar::U64))?;
            }
            c.is(size.value(), Ty::Scalar(Scalar::U64))?;
            c.is(available, Ty::Scalar(Scalar::U64))?;
            c.is(charge, Ty::Scalar(Scalar::U64))?;
            if let Some(flag) = overflow {
                need(!matches!(kind, AllocKind::Resource { .. }), || {
                    "resource allocation has a fixed charge".into()
                })?;
                c.is(flag, Ty::Scalar(Scalar::Bool))?;
            }
            use hirsel_core_layout::FieldTy as F;
            places::check_allocation_place(c, place)?;
            let edge = match kind {
                AllocKind::Own { edge } => Some(edge.as_ref()),
                _ => None,
            };
            if matches!(place, AllocPlace::LentFrame(_)) {
                need(matches!(edge, Some(F::Seq(_))), || {
                    "lent frame bytes back only sequence storage".into()
                })?;
            }
            places::check_byte_backing(place, align, edge, overflow)?;
            need(
                matches!(kind, AllocKind::Region) == matches!(place, AllocPlace::Region(_)),
                || "stable storage is exactly the storage allocated in a region".into(),
            )?;
            if let Some(edge) = edge {
                need(
                    matches!(
                        edge,
                        F::Box(_) | F::Rc(_) | F::Arc(_) | F::Seq(_) | F::Columns(_) | F::Map(..)
                    ),
                    || format!("allocation edge {edge:?} is not an own block's edge"),
                )?;
            }
            if let AllocKind::Environment { ty } = kind {
                need(
                    c.m.types.get(ty.index()).is_some_and(|t| {
                        t.repr == hirsel_core_layout::Repr::Own
                            && matches!(t.body, hirsel_core_layout::Body::Record(_))
                    }),
                    || format!("environment row {ty:?} is not an own record"),
                )?;
            }
            let want_pt = if place == AllocPlace::ConstantCharge {
                Pointee::Token(TokenKind::NoStorage)
            } else {
                match kind {
                    AllocKind::Own { edge } => match edge.as_ref() {
                        F::Box(_) | F::Rc(_) | F::Arc(_) | F::Shared(_) => {
                            Pointee::Node((**edge).clone())
                        }
                        F::Seq(_) | F::Columns(_) | F::Map(..) => {
                            Pointee::Storage((**edge).clone())
                        }
                        _ => Pointee::Token(TokenKind::NoStorage),
                    },
                    AllocKind::Environment { ty } => Pointee::Env(TypeId(ty.0)),
                    AllocKind::Resource { ty, .. } => Pointee::Node(F::Inline(*ty)),
                    AllocKind::Region => Pointee::Storage(F::Seq(Box::new(F::Scalar(Scalar::U8)))),
                }
            };
            need(*c.ptr_pointee(result)? == want_pt, || {
                format!("v{}: alloc result pointee does not match kind", result.0)
            })?;
            need(align.is_power_of_two(), || {
                "alignment is not a power of two".into()
            })
        }
        Inst::Grow {
            result,
            available,
            carrier,
            charge,
            overflow,
            align,
            capacity,
            moved,
            refund,
        } => {
            c.def(result)?;
            c.def(available)?;
            c.is(available, Ty::Scalar(Scalar::U64))?;
            for v in [charge, capacity, moved, refund] {
                c.is(v, Ty::Scalar(Scalar::U64))?;
            }
            if let Some(flag) = overflow {
                c.is(flag, Ty::Scalar(Scalar::Bool))?;
            }
            c.writes(carrier)?;
            let place = c.place(carrier)?;
            let Some(edge) = sequence_edge(&c.m.types, place) else {
                return Err(format!(
                    "a{}: grow of a place that is not a sequence carrier",
                    carrier.0
                ));
            };
            need(
                *c.ptr_pointee(result)? == Pointee::Storage(edge.clone()),
                || format!("v{}: grow result pointee does not match carrier", result.0),
            )?;
            need(align.is_power_of_two(), || {
                "alignment is not a power of two".into()
            })
        }
        Inst::Free { block, charge } => {
            need(
                matches!(
                    c.ptr_pointee(block)?,
                    Pointee::Node(_)
                        | Pointee::Env(_)
                        | Pointee::Storage(_)
                        | Pointee::Token(TokenKind::NoStorage)
                ),
                || format!("v{}: free requires a block pointer", block.0),
            )?;
            c.is(charge, Ty::Scalar(Scalar::U64))
        }
        Inst::FrameAdmit { .. } | Inst::FrameActive { .. } | Inst::FrameRefund { .. } => {
            frame::inst(c, inst)
        }
        Inst::PromoteFrame { carrier } => {
            c.writes(carrier)?;
            c.place(carrier).map(|_| ())
        }
        Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len } => {
            use hirsel_core_layout::FieldTy as F;
            c.writes(to)?;
            let is_move = matches!(inst, Inst::Move { .. });
            places::check_buffer_transfer(c, inst, to, from, len)?;
            match len {
                CopyLen::Whole => {
                    let to_ty = c.place(to)?;
                    let from_ty = c.place(from)?;
                    let to_at = places::unwrap(c.m, c.ats[to.index()].at.clone());
                    let from_at = places::unwrap(c.m, c.ats[from.index()].at.clone());
                    let compatible = to_ty == from_ty
                        || to_at == from_at
                        || matches!(
                            (&from_at, &to_at),
                            (
                                places::At::Field(F::OwnFn(g1)),
                                places::At::Field(F::ScopedFn(g2)),
                            ) if g1 == g2
                        );
                    need(compatible, || {
                        format!(
                            "copy whole: incompatible places a{} ({to_ty:?}) and a{} ({from_ty:?})",
                            to.0, from.0
                        )
                    })?;
                    if let PlaceTy::Declared(t) = to_ty
                        && !matches!(
                            c.m.types[t.index()].repr,
                            hirsel_core_layout::Repr::Resource | hirsel_core_layout::Repr::Region
                        )
                    {
                        need(
                            matches!(
                                c.recipes[t.index()].layout,
                                hirsel_core_layout::Layout::Fixed(_)
                            ),
                            || "copy whole requires a fixed-size place".into(),
                        )?;
                    }
                    Ok(())
                }
                CopyLen::Elements(n) => {
                    c.is(n, Ty::Scalar(Scalar::U64))?;
                    let to_ty = c.place(to)?;
                    let from_ty = c.place(from)?;
                    let to_at = places::unwrap(c.m, c.ats[to.index()].at.clone());
                    let from_at = places::unwrap(c.m, c.ats[from.index()].at.clone());
                    need(to_ty == from_ty || to_at == from_at, || {
                        format!(
                            "copy elements: element types differ (a{} vs a{})",
                            to.0, from.0
                        )
                    })?;
                    if is_move {
                        need(crate::ir::runtime_types::is_plain_place(c.m, to_ty), || {
                            "move elements requires a plain element type".into()
                        })?;
                    }
                    let elem_side = |a: AddressId| -> bool {
                        let info = &c.b.addresses[a.index()];
                        let steps = info.steps.get(&c.b.pools.steps).unwrap_or_default();
                        matches!(steps.last(), Some(Step::Index(_)))
                    };
                    need(elem_side(to) && elem_side(from), || {
                        "copy elements requires indexed array or storage places".into()
                    })
                }
                CopyLen::Bytes(n) => {
                    c.is(n, Ty::Scalar(Scalar::U64))?;
                    let check_plain_side = |a: AddressId| -> R {
                        let w = c
                            .ats
                            .get(a.index())
                            .ok_or_else(|| format!("a{} out of range", a.0))?;
                        if matches!(w.at, places::At::Static(_) | places::At::Descriptor(_)) {
                            return Ok(());
                        }
                        let info = &c.b.addresses[a.index()];
                        c.place(a)?;
                        let plain_at = match &w.at {
                            places::At::Value(Ty::Scalar(_) | Ty::Vector(_)) => true,
                            places::At::Declared(t) => c.recipes.get(t.index()).is_some_and(|r| {
                                r.plain
                                    && matches!(
                                        r.layout,
                                        hirsel_core_layout::Layout::Fixed(ref f) if f.tag.is_none()
                                    )
                                    && !matches!(
                                        c.m.types[t.index()].repr,
                                        hirsel_core_layout::Repr::Resource
                                            | hirsel_core_layout::Repr::Region
                                    )
                            }),
                            places::At::Array(e, _) => {
                                crate::ir::runtime_types::is_plain_field(c.m, e, 0)
                            }
                            _ => false,
                        };
                        need(
                            plain_at && crate::ir::runtime_types::is_plain_place(c.m, info.ty),
                            || "a typed place is copied whole".into(),
                        )
                    };
                    check_plain_side(to)?;
                    check_plain_side(from)
                }
            }
        }
        Inst::Case { result, address } => {
            c.def(result)?;
            c.is(result, Ty::Scalar(Scalar::U32))?;
            c.cases(address).map(|_| ())
        }
        Inst::SetCase { address, case } => {
            c.writes(address)?;
            let n = c.cases(address)?;
            need((case as usize) < n, || {
                format!("set_case {case} of {n} cases")
            })
        }
        Inst::RegionOpen { result } => {
            c.def(result)?;
            need(
                *c.ptr_pointee(result)? == Pointee::Token(TokenKind::Region),
                || format!("v{}: region_open must produce a region token", result.0),
            )
        }
        Inst::RegionClose { region } => need(
            *c.ptr_pointee(region)? == Pointee::Token(TokenKind::Region),
            || format!("v{}: region_close requires a region token", region.0),
        ),
        Inst::Trim {
            block,
            region,
            entry,
            previous,
            charge,
        } => {
            need(
                matches!(
                    c.ptr_pointee(block)?,
                    Pointee::Storage(_) | Pointee::Node(_)
                ),
                || format!("v{}: trim requires a storage or node pointer", block.0),
            )?;
            need(
                *c.ptr_pointee(region)? == Pointee::Token(TokenKind::Region),
                || format!("v{}: trim requires a region token", region.0),
            )?;
            c.is(entry, Ty::Scalar(Scalar::U64))?;
            c.is(previous, Ty::Scalar(Scalar::U64))?;
            c.is(charge, Ty::Scalar(Scalar::U64))
        }
        Inst::Pointer { result, address } => {
            c.def(result)?;
            let place = c.place(address)?;
            need(*c.ptr_pointee(result)? == Pointee::Place(place), || {
                format!(
                    "v{}: pointer result pointee does not match a{}'s place",
                    result.0, address.0
                )
            })
        }
        Inst::LimitEnter {
            admitted,
            available,
            bytes,
        } => {
            c.def(admitted)?;
            c.def(available)?;
            c.is(admitted, bool_ty)?;
            c.is(available, Ty::Scalar(Scalar::U64))?;
            c.is(bytes, Ty::Scalar(Scalar::U64))
        }
        Inst::LimitExit | Inst::LoopIteration => Ok(()),
        Inst::BuiltinUse { ref definition } => {
            need(crate::is_versioned_builtin(definition), || {
                "unknown builtin use".into()
            })
        }
        Inst::Step { fail } | Inst::StackCheck { fail } => c.fail(fail, true),
        Inst::Prefetch { data, offset } => {
            need(matches!(c.ty(data)?, Ty::Ptr(_)), || {
                format!("v{}: prefetch requires a pointer", data.0)
            })?;
            c.is(offset, Ty::Scalar(Scalar::U64))
        }
        Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::SeqTruncate { .. }
        | Inst::Exchange { .. } => closed::inst(c, inst),
        Inst::Drop { address, ty, fail } => {
            c.drops(address)?;
            c.tid(ty)?;
            need(c.place(address)? == PlaceTy::Declared(ty), || {
                "drop of a place of another type".into()
            })?;
            c.fail(fail, true)
        }
        Inst::Share { to, node, kind } => {
            use hirsel_core_layout::FieldTy as F;
            c.def(to)?;
            let ok = match (kind, c.ptr_pointee(node)?) {
                (Counted::Rc, Pointee::Node(F::Rc(_)))
                | (Counted::Arc, Pointee::Node(F::Arc(_))) => true,
                _ => false,
            };
            need(ok, || {
                format!("v{}: share requires matching counted node", node.0)
            })?;
            let node = c.ty(node)?;
            c.is(to, node)
        }
        Inst::Release { node, kind, ty } => {
            use hirsel_core_layout::FieldTy as F;
            c.tid(ty)?;
            let want = match kind {
                Counted::Rc => Pointee::Node(F::Rc(TypeRef(ty.0))),
                Counted::Arc => Pointee::Node(F::Arc(TypeRef(ty.0))),
            };
            need(*c.ptr_pointee(node)? == want, || {
                format!("v{}: release requires matching counted node", node.0)
            })
        }
        Inst::TryUnwrap { result, node, kind } => {
            use hirsel_core_layout::FieldTy as F;
            c.def(result)?;
            c.is(result, bool_ty)?;
            let ok = match (kind, c.ptr_pointee(node)?) {
                (Counted::Rc, Pointee::Node(F::Rc(_)))
                | (Counted::Arc, Pointee::Node(F::Arc(_))) => true,
                _ => false,
            };
            need(ok, || {
                format!("v{}: try_unwrap requires matching counted node", node.0)
            })
        }
        Inst::Closure { to, code, env } => {
            use hirsel_core_layout::{FieldTy as F, Repr};
            c.writes(to)?;
            c.place(to)?;
            let walked = places::unwrap(c.m, c.ats[to.index()].at.clone());
            let (owning, g_id) = match walked {
                places::At::Field(F::OwnFn(g)) => (true, SigId(g.0)),
                places::At::Field(F::ScopedFn(g)) => (false, SigId(g.0)),
                _ => {
                    return Err(format!(
                        "a{}: closure target must be OwnFn or ScopedFn",
                        to.0
                    ));
                }
            };
            let g =
                c.m.signatures
                    .get(g_id.index())
                    .ok_or("unknown closure signature")?;
            let Pointee::Function(f_id) = *c.ptr_pointee(code)? else {
                return Err(format!(
                    "v{}: closure code must be a function pointer",
                    code.0
                ));
            };
            let f =
                c.m.signatures
                    .get(f_id.index())
                    .ok_or("unknown closure code signature")?;
            need(
                !g.params.is_empty()
                    && g.params.len() == f.params.len()
                    && g.params[1..] == f.params[1..]
                    && g.results == f.results
                    && g.dest == f.dest
                    && g.anchors == f.anchors
                    && g.never == f.never,
                || {
                    format!(
                        "closure code signature g{} does not match g{}",
                        f_id.0, g_id.0
                    )
                },
            )?;
            let g_env_ok = matches!(
                g.params[0],
                Param::Borrow { pt, loan: Loan::View }
                    if c.m.pointees.get(pt.index()) == Some(&Pointee::Token(TokenKind::Env))
            );
            need(g_env_ok, || {
                format!(
                    "g{}: callable signature must take ptr(token env) first",
                    g_id.0
                )
            })?;
            let Param::Borrow {
                pt: f_env_pt,
                loan: Loan::View,
            } = f.params[0]
            else {
                return Err(format!(
                    "g{}: closure code must take an environment pointer first",
                    f_id.0
                ));
            };
            need(c.ty(env)? == Ty::Ptr(f_env_pt), || {
                format!(
                    "v{}: closure env type does not match code parameter 0",
                    env.0
                )
            })?;
            let env_pt = c.ptr_pointee(env)?;
            let env_ok = match env_pt {
                Pointee::Token(TokenKind::Env) => {
                    c.null_consts.get(env.index()).copied().unwrap_or(false)
                }
                Pointee::Env(_) => owning,
                Pointee::Place(PlaceTy::Declared(t)) => {
                    !owning
                        && c.m
                            .types
                            .get(t.index())
                            .is_some_and(|r| r.repr == Repr::Scoped)
                }
                _ => false,
            };
            need(env_ok, || {
                format!(
                    "v{}: closure env pointee is incompatible with {}",
                    env.0,
                    if owning { "ownfn" } else { "scopedfn" }
                )
            })
        }
        Inst::Carrier { to, kind } => carrier::check(c, to, kind),
        Inst::Call { call } => {
            let site = c.b.calls.get(call.index()).ok_or("call out of range")?;
            let sig =
                c.m.signatures
                    .get(site.signature.index())
                    .ok_or("unknown signature")?;
            c.fail(
                site.fail,
                !matches!(site.callee, Callee::Runtime(op) if !op.fails()),
            )?;
            match site.callee {
                Callee::Direct(f) => {
                    let f = c.m.functions.get(f.index()).ok_or("unknown callee")?;
                    need(f.signature == site.signature, || {
                        "direct call through another signature".into()
                    })?;
                }
                Callee::Indirect(v) => need(
                    *c.ptr_pointee(v)? == Pointee::Function(site.signature),
                    || "indirect call needs a function of its signature".into(),
                )?,
                Callee::PackExport(v) => {
                    need(
                        *c.ptr_pointee(v)? == Pointee::PackEntry(site.signature),
                        || "pack_export callee must be a pack_entry of its signature".into(),
                    )?;
                    need(sig.results.is_empty(), || {
                        "pack_export call must have empty immediate results".into()
                    })?;
                }
                Callee::Closure(a) => {
                    use hirsel_core_layout::FieldTy as F;
                    c.place(a)?;
                    let walked = places::unwrap(c.m, c.ats[a.index()].at.clone());
                    let ok_sig = match walked {
                        places::At::Field(F::OwnFn(g) | F::ScopedFn(g)) => {
                            SigId(g.0) == site.signature
                        }
                        _ => false,
                    };
                    need(ok_sig, || {
                        format!(
                            "a{}: call closure requires an ownfn or scopedfn of signature g{}",
                            a.0, site.signature.0
                        )
                    })?;
                    let env_first = matches!(
                        sig.params.first(),
                        Some(&Param::Borrow { pt, loan: Loan::View })
                            if c.m.pointees.get(pt.index())
                                == Some(&Pointee::Token(TokenKind::Env))
                    );
                    need(env_first, || {
                        format!(
                            "g{}: closure signature must take ptr(token env) first",
                            site.signature.0
                        )
                    })?;
                }
                Callee::Runtime(op) => {
                    for t in op.types() {
                        c.tid(t)?;
                    }
                    if let RtOp::GluePush { frame } | RtOp::GluePop { frame } = op {
                        let shape = &c.m.types[frame.index()];
                        let fixed_ok = c.recipes.get(frame.index()).is_some_and(|r| {
                            matches!(
                                r.layout,
                                hirsel_core_layout::Layout::Fixed(ref f) if f.size <= 32
                            )
                        });
                        need(
                            shape.repr == hirsel_core_layout::Repr::Scoped && fixed_ok,
                            || {
                                format!(
                                    "t{}: glue worklist frame must be a scoped row of at most 32 bytes",
                                    frame.0
                                )
                            },
                        )?;
                    }
                    need(op.check_call_sig(c.m, c.recipes, sig), || {
                        format!("{op:?} through another signature")
                    })?;
                }
            }
            let args = site.args.get(&c.b.pools.args).ok_or("args out of pool")?;
            let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
            let expected_len = usize::from(sig.dest.is_some()) + sig.params.len() - skip;
            need(args.len() == expected_len, || "call arity".into())?;
            let params = sig
                .dest
                .map(|ty| Param::Address {
                    place: PlaceTy::Declared(ty),
                    loan: Loan::Mut,
                })
                .into_iter()
                .chain(sig.params.iter().skip(skip).copied());
            for (a, p) in args.iter().zip(params) {
                let ok = match (a, p) {
                    (Arg::Value(v), p) if p.value().is_some() => Some(c.ty(*v)?) == p.value(),
                    (Arg::Address(a), Param::Address { place, loan }) => {
                        if loan == Loan::Mut {
                            c.writes(*a)?;
                        }
                        c.place(*a)? == place
                    }
                    _ => false,
                };
                need(ok, || "call argument differs from the signature".into())?;
            }
            let results = c.vals(site.results)?.to_vec();
            for v in &results {
                c.def(*v)?;
            }
            let types: Vec<Ty> = results.iter().map(|v| c.ty(*v)).collect::<Result<_, _>>()?;
            need(
                types.iter().copied().eq(sig.results.iter().map(|r| r.ty())),
                || "call results differ from the signature".into(),
            )
        }
    }
}

use successors::successors_of_terminator;
mod successors;
