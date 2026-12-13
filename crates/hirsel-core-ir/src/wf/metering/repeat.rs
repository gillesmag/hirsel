use super::*;
use bulk::Bytes;
use hirsel_core_ids::work_steps::{Work, table};
use hirsel_core_layout::storage::StorageBytes;
use hirsel_core_layout::{FieldTy, RecipeRow};

pub(super) struct Layouts<'s, 'b> {
    scratch: &'s Debit<'b>,
    rows: Option<Vec<RecipeRow>>,
}

impl<'s, 'b> Layouts<'s, 'b> {
    pub(super) fn new(scratch: &'s Debit<'b>) -> Self {
        Self {
            scratch,
            rows: None,
        }
    }

    pub(super) fn logical(&mut self, m: &Module, t: TypeId) -> Result<Option<u64>, Error> {
        let rows = self.rows(m)?;
        Ok(hirsel_core_layout::charge::held(
            m.types[t.index()].repr,
            &rows[t.index()],
        ))
    }

    pub(super) fn storage(
        &mut self,
        m: &Module,
        form: &FieldTy,
    ) -> Result<Option<StorageBytes>, Error> {
        let rows = self.rows(m)?;
        Ok(StorageBytes::of(
            hirsel_core_layout::PhysicalLayout::Native64,
            &m.types,
            rows,
            form,
        ))
    }

    fn rows(&mut self, m: &Module) -> Result<&[RecipeRow], Error> {
        if self.rows.is_none() {
            self.rows = Some(crate::wf::own_names::layouts(m, self.scratch)?);
        }
        Ok(self.rows.as_deref().unwrap_or_default())
    }
}

pub(super) fn paid_repeats(
    m: &Module,
    body: &Body,
    facts: &bulk::Facts<'_>,
    layouts: &mut Layouts<'_, '_>,
    refuse: bool,
    budget: &Debit<'_>,
) -> Result<Vec<bool>, Error> {
    let mut paid = Vec::new();
    budget.reserve(&mut paid, body.blocks.len())?;
    paid.resize(body.blocks.len(), false);
    for (bi, term) in body.terminators.iter().enumerate() {
        budget.check()?;
        if let Terminator::Jump(edge) = term
            && let Some(latch) = repeat(
                m,
                body,
                facts,
                layouts,
                bi,
                &body.edges[edge.index()],
                refuse,
                budget,
            )?
        {
            paid[latch] = true;
        }
    }
    Ok(paid)
}

const MAX_LATCH: usize = 8;

fn unit(
    m: &Module,
    body: &Body,
    facts: &bulk::Facts<'_>,
    layouts: &mut Layouts<'_, '_>,
    rows: &[Inst],
    index: ValueId,
    next: ValueId,
    budget: &Debit<'_>,
) -> Result<Option<(u64, Work)>, Error> {
    if rows.len() > MAX_LATCH {
        return Ok(None);
    }
    let mut found = None;
    let mut increment = false;
    for row in rows {
        budget.check()?;
        let write = match *row {
            Inst::Store { address, .. } => Some((
                address,
                match body.addresses[address.index()].ty {
                    PlaceTy::Value(Ty::Scalar(s)) => s.size(),
                    PlaceTy::Value(Ty::Vector(v)) => v.size(),
                    _ => return Ok(None),
                },
            )),
            Inst::Copy { to, len, .. } => Some((
                to,
                match (body.addresses[to.index()].ty, len) {
                    (PlaceTy::Declared(t), CopyLen::Whole) => match layouts.logical(m, t)? {
                        Some(bytes) => bytes,
                        None => return Ok(None),
                    },
                    (PlaceTy::Value(Ty::Scalar(s)), CopyLen::Whole) => s.size(),
                    (PlaceTy::Value(Ty::Ptr(_)), CopyLen::Whole) => 8,
                    (PlaceTy::Value(Ty::Vector(v)), CopyLen::Whole) => v.size(),
                    (PlaceTy::Declared(t), CopyLen::Bytes(bytes))
                        if matches!(
                            facts.definition(bytes),
                            Some(Inst::LayoutConst {
                                query: LayoutQuery::HeldSize(held),
                                ..
                            }) if *held == t
                        ) =>
                    {
                        match layouts.logical(m, t)? {
                            Some(bytes) => bytes,
                            None => return Ok(None),
                        }
                    }
                    _ => return Ok(None),
                },
            )),
            Inst::Binary {
                result,
                op: BinaryOp::Add,
                left,
                right,
                ..
            }
            | Inst::IntArith {
                result,
                op: ArithOp::Add,
                mode: ArithMode::Wrapping,
                left,
                right,
                ..
            } if result == next => {
                if left != index || facts.constant(right) != Some(1) {
                    return Ok(None);
                }
                increment = true;
                None
            }
            Inst::IntArith {
                op: ArithOp::Mul,
                mode: ArithMode::Wrapping,
                left,
                ..
            } if left == index => None,
            Inst::Const { .. } | Inst::Address { .. } | Inst::LayoutConst { .. } => None,
            _ => return Ok(None),
        };
        if let Some((to, write)) = write {
            if found.is_some() {
                return Ok(None);
            }
            let addr = &body.addresses[to.index()];
            let column = matches!(addr.base, AddressBase::Address(base)
                if matches!(closed_edge(&m.types, body.addresses[base.index()].ty), Some(FieldTy::Columns(_))))
                && matches!(addr.steps.get(&body.pools.steps),
                    Some([Step::Deref, Step::Field(0), Step::Index(i)]) if *i == index);
            found = Some(if column {
                (write.saturating_add(1), table::COLUMNS_FILL)
            } else {
                (write, table::COPY)
            });
        }
    }
    Ok(found.filter(|&(units, _)| increment && units > 0))
}

struct Repeat {
    latch: usize,
    needed: Bytes,
    after: Option<ValueId>,
    work: Work,
}

fn repeat(
    m: &Module,
    body: &Body,
    facts: &bulk::Facts<'_>,
    layouts: &mut Layouts<'_, '_>,
    pre: usize,
    entry: &Edge,
    refuse: bool,
    budget: &Debit<'_>,
) -> Result<Option<usize>, Error> {
    let Some(Repeat {
        latch,
        needed,
        after,
        work,
    }) = repeat_shape(m, body, facts, layouts, pre, entry, budget)?
    else {
        return Ok(None);
    };
    if !facts.prepaid(
        body,
        pre,
        body.blocks[pre].insts.len as usize,
        needed,
        after,
        work,
        budget,
    )? {
        if !refuse {
            return Ok(None);
        }
        return Err(Error::Invalid(format!(
            "b{}: element repeat lacks matching MEM-30 precharge",
            entry.target.index()
        )));
    }
    Ok(Some(latch))
}

fn repeat_shape(
    m: &Module,
    body: &Body,
    facts: &bulk::Facts<'_>,
    layouts: &mut Layouts<'_, '_>,
    pre: usize,
    entry: &Edge,
    budget: &Debit<'_>,
) -> Result<Option<Repeat>, Error> {
    let head = entry.target.index();
    let params = |b: usize| {
        body.blocks[b]
            .params
            .get(&body.pools.values)
            .unwrap_or_default()
    };
    let instructions = |b: usize| body.blocks[b].insts.get(&body.insts).unwrap_or_default();
    let [initial] = entry.args.get(&body.pools.values).unwrap_or_default() else {
        return Ok(None);
    };
    let [index] = params(head) else {
        return Ok(None);
    };
    let [
        Inst::Compare {
            result,
            op: CompareOp::Lt,
            left,
            right: bound,
        },
    ] = instructions(head)
    else {
        return Ok(None);
    };
    let Terminator::Branch { condition, yes, no } = body.terminators[head] else {
        return Ok(None);
    };
    let latch = body.edges[yes.index()].target.index();
    if head == latch
        || pre == head
        || pre == latch
        || facts.incoming(head) != 2
        || facts.incoming(latch) != 1
        || condition != *result
        || left != index
        || body.edges[no.index()].target.index() == latch
        || body.values[index.index()] != Ty::Scalar(Scalar::U64)
        || !params(latch).is_empty()
    {
        return Ok(None);
    }
    let Terminator::Jump(back) = body.terminators[latch] else {
        return Ok(None);
    };
    let back = &body.edges[back.index()];
    let [next] = back.args.get(&body.pools.values).unwrap_or_default() else {
        return Ok(None);
    };
    if back.target.index() != head {
        return Ok(None);
    }
    let Some((unit, work)) = unit(
        m,
        body,
        facts,
        layouts,
        instructions(latch),
        *index,
        *next,
        budget,
    )?
    else {
        return Ok(None);
    };
    let elements = |count: ValueId| match facts.constant(count) {
        Some(n) => Bytes::Fixed(n.saturating_mul(unit)),
        None => Bytes::Exact(count, unit),
    };
    let (needed, after) = match (facts.definition(*bound), facts.constant(*initial)) {
        (
            Some(Inst::IntArith {
                op: ArithOp::Add,
                mode: ArithMode::Wrapping | ArithMode::Checked,
                left,
                right: count,
                ..
            }),
            _,
        ) if left == initial => (elements(*count), Some(*bound)),
        (_, Some(0)) => (elements(*bound), None),
        _ => return Ok(None),
    };
    Ok(Some(Repeat {
        latch,
        needed,
        after,
        work,
    }))
}

pub(crate) fn fixed_fill(m: &Module, b: &Body, pre: usize) -> Option<(usize, u64)> {
    let built = crate::decode::DecodeBudget::built();
    let budget = built.debit();
    let facts = bulk::Facts::new(b, &budget).ok()?;
    let mut layouts = Layouts::new(&budget);
    let Terminator::Jump(e) = b.terminators[pre] else {
        return None;
    };
    let Repeat {
        latch,
        needed: Bytes::Fixed(bytes),
        after: None,
        work: table::COPY,
    } = repeat_shape(
        m,
        b,
        &facts,
        &mut layouts,
        pre,
        &b.edges[e.index()],
        &budget,
    )
    .ok()??
    else {
        return None;
    };
    Some((latch, bytes))
}
