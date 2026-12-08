use super::*;

/// Rewrite scalar-sized copies before promoting places. Byte-run copies remain
/// byte-run copies; their byte count need not be one element's size.
pub(super) fn scalar_copies(module: &Module, recipes: &[RecipeRow], body: &mut Body) -> bool {
    let mut removed_drop = false;
    let constants: HashMap<_, _> = body
        .insts
        .iter()
        .filter_map(|i| match i {
            Inst::Const { result, bits } => Some((*result, *bits)),
            // A target read stays one until the build's target is selected (PROG-10).
            Inst::LayoutConst {
                query: hirsel_core_ir::LayoutQuery::Target,
                ..
            } => None,
            Inst::LayoutConst { result, query } => {
                Some((*result, query.native(&module.types, recipes)))
            }
            _ => None,
        })
        .collect();
    let old = std::mem::take(&mut body.insts);
    let anchors = std::mem::take(&mut body.inst_anchors);
    let mut c = Code {
        body,
        insts: Vec::with_capacity(old.len()),
        anchors: Vec::with_capacity(old.len()),
        anchor: None,
    };
    for bi in 0..c.body.blocks.len() {
        let range = c.body.blocks[bi].insts;
        let start = c.insts.len() as u32;
        for i in range.start as usize..(range.start + range.len) as usize {
            c.anchor = anchors[i];
            match old[i] {
                Inst::Copy { bytes, .. } if constants.get(&bytes) == Some(&0) => {}
                Inst::Copy { to, from, bytes }
                    if let Some(t) = place_scalar(module, c.body.addresses[to.index()].ty)
                        && place_scalar(module, c.body.addresses[from.index()].ty) == Some(t)
                        && constants.get(&bytes) == Some(&width(t)) =>
                {
                    let value = c.load(from, t);
                    c.store(to, value);
                }
                Inst::Case { result, address }
                    if let Some((ty, _)) =
                        direct_word_tag(module, recipes, c.body.addresses[address.index()].ty) =>
                {
                    if ty == Ty::Scalar(Scalar::U32) {
                        let at = c.field(address, ty);
                        c.emit(Inst::Read {
                            result,
                            address: at,
                            mode: ReadMode::Bits,
                        });
                    } else {
                        let operand = c.load(address, ty);
                        c.emit(Inst::Convert {
                            result,
                            flag: None,
                            operand,
                            mode: ConvertMode::Widen,
                        });
                    }
                }
                Inst::SetCase { address, case }
                    if let Some((ty, tag)) =
                        direct_word_tag(module, recipes, c.body.addresses[address.index()].ty) =>
                {
                    let value = c.value(ty);
                    c.emit(Inst::Const {
                        result: value,
                        bits: hirsel_core_layout::case_word(&tag, case).unwrap(),
                    });
                    c.store(address, value);
                }
                Inst::Drop { ty, .. } if recipes[ty.index()].drop.is_none() => removed_drop = true,
                Inst::Drop { address, ty, fail }
                    if let Some(t) = place_scalar(module, PlaceTy::Declared(ty))
                        && (c.body.addresses[address.index()].ty == PlaceTy::Value(t)
                            || matches!(
                                c.body.addresses[address.index()].base,
                                AddressBase::Value(v)
                                    if matches!(
                                        c.body.values[v.index()],
                                        Ty::Ptr(pt)
                                            if module.pointees.get(pt.index())
                                                == Some(&Pointee::Place(PlaceTy::Value(t)))
                                    )
                            )) =>
                {
                    let value = c.load(address, t);
                    let slot = SlotId(c.body.slots.len() as u32);
                    c.body.slots.push(PlaceTy::Declared(ty));
                    c.emit(Inst::StorageLive { slot });
                    let tmp = c.address(AddressBase::Slot(slot), &[], PlaceTy::Declared(ty));
                    c.store(tmp, value);
                    c.emit(Inst::Drop {
                        address: tmp,
                        ty,
                        fail,
                    });
                    c.emit(Inst::StorageDead { slot });
                }
                Inst::PromoteFrame { carrier }
                    if place_scalar(module, c.body.addresses[carrier.index()].ty).is_some() => {}
                _ => c.emit(old[i].clone()),
            }
        }
        c.body.blocks[bi].insts = PoolRange::new(start, c.insts.len() as u32 - start);
    }
    c.body.insts = c.insts;
    c.body.inst_anchors = c.anchors;
    removed_drop
}

struct Groups {
    parents: Vec<usize>,
    ranks: Vec<u8>,
}
impl Groups {
    fn root(&self, mut a: usize) -> usize {
        while self.parents[a] != a {
            a = self.parents[a]
        }
        a
    }
    fn union(&mut self, a: usize, b: usize) {
        let mut a = self.root(a);
        let mut b = self.root(b);
        if a == b {
            return;
        }
        if self.ranks[a] < self.ranks[b] {
            std::mem::swap(&mut a, &mut b)
        }
        self.parents[b] = a;
        if self.ranks[a] == self.ranks[b] {
            self.ranks[a] += 1
        }
    }
}

/// A view of a scalar is the scalar itself. Lift pointers and their joins together,
/// then replace a read through that view by the incoming scalar. A mutable/address
/// consumer keeps the group's pointers, preserving the original storage identity.
pub(super) fn scalar_views(module: &Module, body: &mut Body, aliases: &mut Vec<ValueId>) {
    let mut groups = Groups {
        parents: (0..body.values.len()).collect(),
        ranks: vec![0; body.values.len()],
    };
    let mut reachable = vec![false; body.blocks.len()];
    if !body.blocks.is_empty() {
        let mut work = vec![0usize];
        reachable[0] = true;
        while let Some(bi) = work.pop() {
            for inst in body.blocks[bi].insts.get(&body.insts).unwrap() {
                if let Some(fail) = inst.fail(body)
                    && !std::mem::replace(&mut reachable[fail.index()], true)
                {
                    work.push(fail.index());
                }
            }
            let mut visit = |target: BlockId| {
                if !std::mem::replace(&mut reachable[target.index()], true) {
                    work.push(target.index());
                }
            };
            match body.terminators[bi] {
                Terminator::Jump(e) => visit(body.edges[e.index()].target),
                Terminator::Branch { yes, no, .. } => {
                    visit(body.edges[yes.index()].target);
                    visit(body.edges[no.index()].target);
                }
                Terminator::Switch {
                    arms, otherwise, ..
                } => {
                    for arm in arms.get(&body.pools.arms).unwrap() {
                        visit(body.edges[arm.edge.index()].target);
                    }
                    visit(body.edges[otherwise.index()].target);
                }
                Terminator::Raise {
                    cleanup: Some(target),
                    ..
                } => visit(target),
                _ => {}
            }
        }
    }
    let mut union_edge = |e: EdgeId| {
        let edge = &body.edges[e.index()];
        for (&arg, &param) in edge.args.get(&body.pools.values).unwrap().iter().zip(
            body.blocks[edge.target.index()]
                .params
                .get(&body.pools.values)
                .unwrap(),
        ) {
            if matches!(body.values[arg.index()], Ty::Ptr(_))
                && matches!(body.values[param.index()], Ty::Ptr(_))
            {
                groups.union(param.index(), arg.index())
            }
        }
    };
    for (bi, term) in body.terminators.iter_mut().enumerate() {
        if !reachable[bi] {
            *term = Terminator::Unreachable;
            continue;
        }
        match *term {
            Terminator::Jump(e) => union_edge(e),
            Terminator::Branch { yes, no, .. } => {
                union_edge(yes);
                union_edge(no);
            }
            Terminator::Switch {
                arms, otherwise, ..
            } => {
                for arm in arms.get(&body.pools.arms).unwrap() {
                    union_edge(arm.edge);
                }
                union_edge(otherwise);
            }
            _ => {}
        }
    }
    let mut carried_pointer = vec![false; body.values.len()];
    for inst in &body.insts {
        if let Inst::Pointer { result, address } = inst
            && place_scalar(module, body.addresses[address.index()].ty).is_some()
        {
            carried_pointer[groups.root(result.index())] = true;
        }
    }
    for inst in &body.insts {
        if let Inst::Pointer { result, address } = inst
            && place_scalar(module, body.addresses[address.index()].ty).is_some()
        {
            let mut at = *address;
            loop {
                let a = &body.addresses[at.index()];
                if a.steps.len != 0 {
                    break;
                }
                match a.base {
                    AddressBase::Value(v) => {
                        if carried_pointer[groups.root(v.index())] {
                            groups.union(result.index(), v.index());
                            carried_pointer[groups.root(result.index())] = true;
                        }
                        break;
                    }
                    AddressBase::Address(parent) => at = parent,
                    AddressBase::Slot(_) => break,
                }
            }
        }
    }
    let mut types = vec![None; body.values.len()];
    for i in &body.insts {
        if let Inst::Pointer { result, address } = i
            && let Some(t) = place_scalar(module, body.addresses[address.index()].ty)
        {
            types[groups.root(result.index())] = Some(t);
        }
    }
    let constants: HashMap<_, _> = body
        .insts
        .iter()
        .filter_map(|i| {
            if let Inst::Const { result, bits } = i {
                Some((*result, *bits))
            } else {
                None
            }
        })
        .collect();
    let mut of_address = vec![None; body.addresses.len()];
    for (i, a) in body.addresses.iter().enumerate() {
        let from = match a.base {
            AddressBase::Value(v) => Some(v),
            AddressBase::Address(a) => of_address[a.index()],
            _ => None,
        };
        if let Some(v) = from
            && let Some(t) = types[groups.root(v.index())]
            && place_scalar(module, a.ty) == Some(t)
            && a.steps
                .get(&body.pools.steps)
                .unwrap()
                .iter()
                .all(|s| match s {
                    Step::Field(0) => true,
                    Step::Byte(v) | Step::Index(v) => constants.get(v) == Some(&0),
                    _ => false,
                })
        {
            of_address[i] = Some(v);
        }
    }
    for inst in &body.insts {
        if let Inst::Pointer { result, address } = *inst
            && let Some(v) = of_address[address.index()]
        {
            groups.union(result.index(), v.index());
        }
    }
    let mut types = vec![None; body.values.len()];
    let mut escaped = vec![false; body.values.len()];
    for i in &body.insts {
        if let Inst::Pointer { result, address } = i
            && let Some(t) = place_scalar(module, body.addresses[address.index()].ty)
        {
            let r = groups.root(result.index());
            if let Some(prev) = types[r]
                && prev != t
            {
                escaped[r] = true;
            }
            types[r] = Some(t);
        }
    }
    let mut escape = |v: ValueId| {
        escaped[groups.root(v.index())] = true;
    };
    // Entry pointer parameters already have their fixed convention: notably mut T.
    for &v in body.blocks[0].params.get(&body.pools.values).unwrap() {
        if matches!(body.values[v.index()], Ty::Ptr(_)) {
            escape(v)
        }
    }
    for inst in &body.insts {
        if !matches!(inst, Inst::Pointer { .. }) {
            let (_, defs) = hirsel_core_ir::extent::operands(body, inst);
            for d in defs {
                if d < body.values.len() && matches!(body.values[d], Ty::Ptr(_)) {
                    escape(ValueId(d as u32));
                }
            }
        }
    }
    for (i, a) in body.addresses.iter().enumerate() {
        if of_address[i].is_none() {
            match a.base {
                AddressBase::Value(v) => escape(v),
                AddressBase::Address(parent) => {
                    if let Some(v) = of_address[parent.index()] {
                        escape(v);
                    }
                }
                AddressBase::Slot(_) => {}
            }
        }
    }
    let mut read_through = vec![false; body.values.len()];
    for inst in &mut body.insts {
        values(inst, false, &mut |v| escape(*v));
        match inst {
            Inst::Address { .. } | Inst::Pointer { .. } => {}
            Inst::Read { address, .. } => {
                if let Some(v) = of_address[address.index()] {
                    read_through[groups.root(v.index())] = true;
                }
            }
            _ => {
                remap::addresses(inst, &mut |a| {
                    if let Some(v) = of_address[a.index()] {
                        escape(v);
                    }
                });
            }
        }
    }
    for call in &body.calls {
        match call.callee {
            Callee::Indirect(v) | Callee::PackExport(v) => escape(v),
            Callee::Closure(a) => {
                if let Some(v) = of_address[a.index()] {
                    escape(v);
                }
            }
            Callee::Direct(_) | Callee::Runtime(_) => {}
        }
        for &a in call.args.get(&body.pools.args).unwrap() {
            match a {
                Arg::Value(v) => escape(v),
                Arg::Address(a) => {
                    if let Some(v) = of_address[a.index()] {
                        escape(v)
                    }
                }
            }
        }
    }
    for term in &body.terminators {
        match term {
            Terminator::Raise { cause, .. } => {
                for address in cause.addresses() {
                    if let Some(value) = of_address[address.index()] {
                        escape(value);
                    }
                }
            }
            Terminator::Return(vals) => {
                for &v in vals.get(&body.pools.values).unwrap() {
                    escape(v);
                }
            }
            _ => {}
        }
    }
    for i in 0..body.values.len() {
        let root = groups.root(i);
        if !read_through[root] {
            escaped[root] = true;
        }
    }
    let old = std::mem::take(&mut body.insts);
    let anchors = std::mem::take(&mut body.inst_anchors);
    for (i, t) in body.values.iter_mut().enumerate() {
        if let Some(s) = types[groups.root(i)]
            && !escaped[groups.root(i)]
        {
            *t = s
        }
    }
    let mut c = Code {
        body,
        insts: Vec::with_capacity(old.len()),
        anchors: Vec::with_capacity(old.len()),
        anchor: None,
    };
    for bi in 0..c.body.blocks.len() {
        let range = c.body.blocks[bi].insts;
        let start = c.insts.len() as u32;
        for i in range.start as usize..(range.start + range.len) as usize {
            c.anchor = anchors[i];
            match old[i] {
                Inst::Pointer { result, address }
                    if let Some(v) = of_address[address.index()]
                        && !escaped[groups.root(v.index())] =>
                {
                    aliases[result.index()] = v
                }
                Inst::Pointer { result, address }
                    if let Some(t) = types[groups.root(result.index())]
                        && !escaped[groups.root(result.index())] =>
                {
                    let address = c.field(address, t);
                    c.emit(Inst::Read {
                        result,
                        address,
                        mode: ReadMode::Bits,
                    });
                }
                Inst::Read {
                    result, address, ..
                } if let Some(v) = of_address[address.index()]
                    && !escaped[groups.root(v.index())] =>
                {
                    aliases[result.index()] = v
                }
                _ => c.emit(old[i].clone()),
            }
        }
        c.body.blocks[bi].insts = PoolRange::new(start, c.insts.len() as u32 - start);
    }
    c.body.insts = c.insts;
    c.body.inst_anchors = c.anchors;
}

/// Only the direct tag occupying the entire carrier can be read as its ordinal.
/// A niche variant still goes through Case, including its dataful case.
fn direct_word_tag(
    module: &Module,
    recipes: &[RecipeRow],
    place: PlaceTy,
) -> Option<(Ty, hirsel_core_layout::Tag)> {
    let PlaceTy::Declared(row) = place else {
        return None;
    };
    let ty = place_scalar(module, place)?;
    let Layout::Fixed(fixed) = &recipes[row.index()].layout else {
        return None;
    };
    let tag = fixed.tag?;
    (tag.encoding == hirsel_core_layout::Encoding::Direct
        && tag.offset == 0
        && tag.width == width(ty))
    .then_some((ty, tag))
}
