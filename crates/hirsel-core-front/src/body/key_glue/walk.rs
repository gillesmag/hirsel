use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Walk {
    Equal(KeyOp),
    Order,
    Fold,
}

struct Machine {
    walk: Walk,
    members: Vec<TypeId>,
    starts: Vec<BlockId>,
    resumes: Vec<BlockId>,
    cases: Vec<PtId>,
    frame_ty: TypeId,
    frame_addr: AddressId,
    dispatch: BlockId,
    fail: Option<BlockId>,
    state: ValueId,
}

fn named(field: &FieldTy, out: &mut Vec<TypeId>) {
    match field {
        FieldTy::Inline(t)
        | FieldTy::Box(t)
        | FieldTy::Rc(t)
        | FieldTy::Arc(t)
        | FieldTy::Shared(t)
        | FieldTy::RegionRef(t) => out.push(TypeId(t.0)),
        FieldTy::Seq(item) | FieldTy::Array(item, _) | FieldTy::View(item) | FieldTy::Mut(item) => {
            named(item, out)
        }
        _ => {}
    }
}

fn edges(module: &Module, ty: TypeId) -> Vec<TypeId> {
    let mut out = vec![];
    match &module.types[ty.index()].body {
        ShapeBody::Record(fs) => fs.iter().for_each(|f| named(&f.ty, &mut out)),
        ShapeBody::Variant(cs) => cs
            .iter()
            .flat_map(|c| c.fields.iter())
            .for_each(|f| named(&f.ty, &mut out)),
    }
    out
}

fn reach(module: &Module, ty: TypeId) -> Vec<bool> {
    let mut seen = vec![false; module.types.len()];
    let mut work = edges(module, ty);
    while let Some(t) = work.pop() {
        if !std::mem::replace(&mut seen[t.index()], true) {
            work.extend(edges(module, t));
        }
    }
    seen
}

pub(super) fn component(module: &Module, ty: TypeId) -> Vec<TypeId> {
    let from = reach(module, ty);
    if !from[ty.index()] {
        return vec![];
    }
    let mut members = vec![ty];
    for (i, _) in from.iter().enumerate().filter(|(_, r)| **r) {
        let u = TypeId(i as u32);
        if u != ty && reach(module, u)[ty.index()] {
            members.push(u);
        }
    }
    members
}

impl Derive<'_> {
    pub(super) fn walk(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        op: KeyOp,
        ps: [ValueId; 2],
    ) -> Result<Option<ValueId>, &'static str> {
        let walk = match op {
            KeyOp::Equal | KeyOp::CandidateEqual => Walk::Equal(op),
            KeyOp::Order => Walk::Order,
            KeyOp::Fold => Walk::Fold,
            _ => unreachable!("only Equal, Order and Fold walk"),
        };
        let members = component(self.module, ty);
        let frame_ty = self.reserve_glue_frame(ty, "walk");
        let frame_slot = SlotId(c.body.slots.len() as u32);
        c.body.slots.push(PlaceTy::Declared(frame_ty));
        c.inst(Inst::StorageLive { slot: frame_slot });
        let frame_addr = c.addr_at(
            AddressBase::Slot(frame_slot),
            &[],
            PlaceTy::Declared(frame_ty),
        );
        let mark = self.runtime(c, RtOp::GlueMark, &[]).unwrap();
        let fail = match walk {
            Walk::Equal(_) => Some(c.block(&[])),
            Walk::Order => Some(c.block(&[Ty::Scalar(Scalar::I8)])),
            Walk::Fold => None,
        };
        let finish = c.block(&[]);
        let dispatch = c.block(&[]);
        let stop = c.block(&[]);
        c.unwind = Some(stop);
        let starts = members
            .iter()
            .map(|&u| {
                let pty = decl_ptr(self.module, u);
                c.block(&[pty, pty])
            })
            .collect();
        let (b, state) = match walk {
            Walk::Fold => (ps[0], ps[1]),
            _ => (ps[1], ps[0]),
        };
        let mut m = Machine {
            walk,
            members,
            starts,
            resumes: vec![],
            cases: vec![],
            frame_ty,
            frame_addr,
            dispatch,
            fail,
            state,
        };
        c.jump(m.starts[0], &[ps[0], b]);
        for i in 0..m.members.len() {
            c.start(m.starts[i]);
            let [a, b] = c.params(m.starts[i]);
            if op != KeyOp::CandidateEqual {
                c.inst(Inst::Step { fail: Some(stop) });
            }
            let u = m.members[i];
            self.walk_type(c, &mut m, u, a, b)?;
        }
        self.finish_glue_frame(m.frame_ty, &m.cases, m.walk != Walk::Fold)?;
        c.start(dispatch);
        if m.resumes.is_empty() {
            c.jump(finish, &[]);
        } else {
            self.pop_glue_frame(
                c,
                m.frame_ty,
                frame_slot,
                &m.cases,
                m.walk != Walk::Fold,
                mark,
                &m.resumes,
                finish,
            );
        }
        c.unwind = None;
        c.start(stop);
        self.runtime(c, RtOp::GlueCut, &[mark]);
        c.end(Terminator::Propagate);
        c.start(finish);
        Ok(match walk {
            Walk::Fold => None,
            Walk::Equal(_) => {
                let yes = c.boolean(true);
                let returns = PoolRange::push(&mut c.body.pools.values, [yes]);
                c.end(Terminator::Return(returns));
                c.start(fail.unwrap());
                self.runtime(c, RtOp::GlueCut, &[mark]);
                Some(c.boolean(false))
            }
            Walk::Order => {
                let zero = c.typed_constant(Scalar::I8, 0);
                c.jump(fail.unwrap(), &[zero]);
                c.start(fail.unwrap());
                self.runtime(c, RtOp::GlueCut, &[mark]);
                Some(c.params(fail.unwrap())[0])
            }
        })
    }

    pub(in crate::body) fn reserve_glue_frame(&mut self, ty: TypeId, tag: &str) -> TypeId {
        let id = TypeId(self.module.types.len() as u32);
        self.module
            .types
            .push(hirsel_core_layout::Row::new(hirsel_core_layout::Shape {
                presentation: Default::default(),
                name: format!("$glue_frame_{tag}_{}_{}", ty.0, id.0),
                repr: LRepr::Scoped,
                carried: Carried::Address,
                body: ShapeBody::Variant(vec![hirsel_core_layout::Case {
                    name: "c0".into(),
                    fields: vec![],
                }]),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            }));
        id
    }

    pub(in crate::body) fn finish_glue_frame(
        &mut self,
        frame_ty: TypeId,
        cases: &[PtId],
        pair: bool,
    ) -> Result<(), &'static str> {
        let name = self.module.types[frame_ty.index()].name.clone();
        let body = if cases.is_empty() {
            ShapeBody::Variant(vec![hirsel_core_layout::Case {
                name: "c0".into(),
                fields: vec![],
            }])
        } else {
            ShapeBody::Variant(
                cases
                    .iter()
                    .enumerate()
                    .map(|(k, pt)| hirsel_core_layout::Case {
                        name: format!("c{k}"),
                        fields: ["a", "b"][..1 + usize::from(pair)]
                            .iter()
                            .map(|name| hirsel_core_layout::Field {
                                name: (*name).into(),
                                ty: FieldTy::Ptr(hirsel_core_layout::PtRef(pt.0)),
                            })
                            .chain(std::iter::once(hirsel_core_layout::Field {
                                name: "i".into(),
                                ty: FieldTy::Scalar(Scalar::U64),
                            }))
                            .collect(),
                    })
                    .collect(),
            )
        };
        self.module.types[frame_ty.index()] =
            hirsel_core_layout::Row::new(hirsel_core_layout::Shape {
                presentation: Default::default(),
                name,
                repr: LRepr::Scoped,
                carried: Carried::Address,
                body,
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            });
        self.recipes = hirsel_core_layout::compute(&self.module.types)
            .map_err(|_| "glue frame layout is not built")?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::body) fn pop_glue_frame(
        &mut self,
        c: &mut Code,
        frame_ty: TypeId,
        frame_slot: SlotId,
        cases: &[PtId],
        pair: bool,
        mark: ValueId,
        arms: &[BlockId],
        empty: BlockId,
    ) {
        if arms.is_empty() {
            c.jump(empty, &[]);
            return;
        }
        c.inst(Inst::StorageDead { slot: frame_slot });
        c.inst(Inst::StorageLive { slot: frame_slot });
        let frame_addr = c.addr_at(
            AddressBase::Slot(frame_slot),
            &[],
            PlaceTy::Declared(frame_ty),
        );
        let ok = self
            .runtime_args(
                c,
                RtOp::GluePop { frame: frame_ty },
                &[Arg::Value(mark), Arg::Address(frame_addr)],
            )
            .unwrap();
        let popped = c.block(&[]);
        c.branch(ok, popped, empty);
        c.start(popped);
        let tag = c.value(Ty::Scalar(Scalar::U32));
        c.inst(Inst::Case {
            result: tag,
            address: frame_addr,
        });
        let mut switch_arms = Vec::with_capacity(arms.len());
        let mut unpacks = Vec::with_capacity(arms.len());
        for i in 0..arms.len() {
            let b = c.block(&[]);
            unpacks.push(b);
            switch_arms.push(hirsel_core_ir::SwitchArm {
                value: i as u64,
                edge: c.edge(b, &[]),
            });
        }
        let otherwise = switch_arms.last().unwrap().edge;
        let range = PoolRange::push(
            &mut c.body.pools.arms,
            switch_arms[..switch_arms.len() - 1].iter().copied(),
        );
        c.end(Terminator::Switch {
            value: tag,
            arms: range,
            otherwise,
        });
        for (i, ((&unpack, &target), &pt)) in unpacks.iter().zip(arms).zip(cases).enumerate() {
            c.start(unpack);
            let k = i as u32;
            let pty = Ty::Ptr(pt);
            let a0 = c.sub_addr(
                frame_addr,
                &[Step::CaseField { case: k, field: 0 }],
                PlaceTy::Value(pty),
            );
            let w0 = c.read_at(a0, pty);
            let w1 = if pair {
                let a1 = c.sub_addr(
                    frame_addr,
                    &[Step::CaseField { case: k, field: 1 }],
                    PlaceTy::Value(pty),
                );
                c.read_at(a1, pty)
            } else {
                w0
            };
            let a2 = c.sub_addr(
                frame_addr,
                &[Step::CaseField {
                    case: k,
                    field: 1 + u32::from(pair),
                }],
                PlaceTy::Value(Ty::Scalar(Scalar::U64)),
            );
            let w2 = c.read_at(a2, Ty::Scalar(Scalar::U64));
            c.jump(target, &[w0, w1, w2]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::body) fn push_glue_frame(
        &mut self,
        c: &mut Code,
        frame_ty: TypeId,
        frame_addr: AddressId,
        case_idx: u32,
        a: ValueId,
        b: Option<ValueId>,
        i: ValueId,
    ) {
        let pty = c.body.values[a.index()];
        c.inst(Inst::SetCase {
            address: frame_addr,
            case: case_idx,
        });
        let f0 = c.sub_addr(
            frame_addr,
            &[Step::CaseField {
                case: case_idx,
                field: 0,
            }],
            PlaceTy::Value(pty),
        );
        c.store_at(f0, a);
        if let Some(b) = b {
            let f1 = c.sub_addr(
                frame_addr,
                &[Step::CaseField {
                    case: case_idx,
                    field: 1,
                }],
                PlaceTy::Value(pty),
            );
            c.store_at(f1, b);
        }
        let f2 = c.sub_addr(
            frame_addr,
            &[Step::CaseField {
                case: case_idx,
                field: 1 + u32::from(b.is_some()),
            }],
            PlaceTy::Value(Ty::Scalar(Scalar::U64)),
        );
        c.store_at(f2, i);
        self.runtime_args(
            c,
            RtOp::GluePush { frame: frame_ty },
            &[Arg::Address(frame_addr)],
        );
    }

    fn walk_type(
        &mut self,
        c: &mut Code,
        m: &mut Machine,
        u: TypeId,
        mut a: ValueId,
        mut b: ValueId,
    ) -> Result<(), &'static str> {
        if m.walk == Walk::Order {
            if matches!(self.recipes[u.index()].layout, Layout::Compact(_)) {
                let target = FieldTy::Inline(TypeRef(u.0));
                let xa = c.address(a, PlaceTy::Declared(u));
                let xb = c.address(b, PlaceTy::Declared(u));
                self.order_located(c, &target, xa, xb, m.fail.unwrap())?;
                c.jump(m.dispatch, &[]);
                return Ok(());
            }
            if super::super::ordered_codec::is_desc_row(&self.module.types[u.index()].name) {
                (a, b) = (b, a);
            }
        }
        match self.module.types[u.index()].body.clone() {
            ShapeBody::Record(fs) => {
                let count = if is_seq_index_row(&self.module.types[u.index()]) {
                    1
                } else {
                    fs.len()
                };
                let fields = fs.into_iter().take(count).map(|f| f.ty).collect::<Vec<_>>();
                self.walk_fields(c, m, u, None, &fields, a, b)
            }
            ShapeBody::Variant(cs) => {
                let mut tags = [ValueId(0); 2];
                for (i, p) in [a, b].into_iter().enumerate() {
                    if i == 1 && m.walk == Walk::Fold {
                        tags[1] = tags[0];
                        break;
                    }
                    let at = c.payload_addr(self.module, p, u);
                    tags[i] = c.value(Ty::Scalar(Scalar::U32));
                    c.inst(Inst::Case {
                        result: tags[i],
                        address: at,
                    });
                }
                match m.walk {
                    Walk::Equal(_) => {
                        let on = c.compare(CompareOp::Eq, tags[0], tags[1]);
                        c.require(on, m.fail.unwrap());
                    }
                    Walk::Order => self.order_scalars(c, tags[0], tags[1], m.fail.unwrap()),
                    Walk::Fold => {}
                }
                let mut arms = vec![];
                for i in 0..cs.len() {
                    let block = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(block, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tags[0],
                    arms: range,
                    otherwise,
                });
                for (i, case) in cs.into_iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    let fields = case.fields.into_iter().map(|f| f.ty).collect::<Vec<_>>();
                    self.walk_fields(c, m, u, Some(i as u32), &fields, a, b)?;
                }
                Ok(())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_fields(
        &mut self,
        c: &mut Code,
        m: &mut Machine,
        u: TypeId,
        case: Option<u32>,
        fields: &[FieldTy],
        mut a: ValueId,
        mut b: ValueId,
    ) -> Result<(), &'static str> {
        let mut idx = 0;
        let mut hash_tag = (m.walk == Walk::Fold).then_some(case).flatten();
        while idx < fields.len() {
            let mut end = idx;
            while end < fields.len() {
                let rec = self.leads_in(m, &fields[end]);
                end += 1;
                if rec {
                    break;
                }
            }
            let mut addrs = Vec::with_capacity(end - idx);
            for (j, field) in fields[idx..end].iter().enumerate() {
                let field_i = (idx + j) as u32;
                let x = c.field_addr(self.module, &mut self.recipes, a, u, case, field_i, field)?;
                let y = if m.walk == Walk::Fold {
                    x
                } else {
                    c.field_addr(self.module, &mut self.recipes, b, u, case, field_i, field)?
                };
                addrs.push((idx + j, field, x, y));
            }
            if let Some(tag) = hash_tag.take() {
                let word = c.constant(u64::from(tag));
                self.runtime(c, RtOp::MapHashAddWord, &[m.state, word]);
            }
            for (j, field, x, y) in addrs {
                if !self.leads_in(m, field) {
                    self.field_once(c, m, field, x, y)?;
                    continue;
                }
                if j + 1 == fields.len() {
                    self.walk_field(c, m, field, x, y, None)?;
                    return Ok(());
                }
                let zero = c.constant(0);
                let [ra, rb, _] = self
                    .walk_field(c, m, field, x, y, Some([a, b, zero]))?
                    .unwrap();
                (a, b) = (ra, rb);
                if let Some(k) = case {
                    let want = c.typed_constant(Scalar::U32, u64::from(k));
                    let at_a = c.payload_addr(self.module, a, u);
                    let ta = c.value(Ty::Scalar(Scalar::U32));
                    c.inst(Inst::Case {
                        result: ta,
                        address: at_a,
                    });
                    let ok_a = c.compare(CompareOp::Eq, ta, want);
                    let next_a = c.block(&[]);
                    c.branch(ok_a, next_a, m.dispatch);
                    c.start(next_a);
                    if m.walk != Walk::Fold {
                        let at_b = c.payload_addr(self.module, b, u);
                        let tb = c.value(Ty::Scalar(Scalar::U32));
                        c.inst(Inst::Case {
                            result: tb,
                            address: at_b,
                        });
                        let ok_b = c.compare(CompareOp::Eq, tb, want);
                        let next_b = c.block(&[]);
                        c.branch(ok_b, next_b, m.dispatch);
                        c.start(next_b);
                    }
                }
            }
            idx = end;
        }
        if let Some(tag) = hash_tag.take() {
            let word = c.constant(u64::from(tag));
            self.runtime(c, RtOp::MapHashAddWord, &[m.state, word]);
        }
        c.jump(m.dispatch, &[]);
        Ok(())
    }

    fn leads_in(&self, m: &Machine, field: &FieldTy) -> bool {
        let mut out = vec![];
        named(field, &mut out);
        out.iter().any(|t| m.members.contains(t))
    }

    fn field_once(
        &mut self,
        c: &mut Code,
        m: &Machine,
        field: &FieldTy,
        x: AddressId,
        y: AddressId,
    ) -> Result<(), &'static str> {
        match m.walk {
            Walk::Equal(op) => self.equal_field(c, op, field, x, y, m.fail.unwrap()),
            Walk::Order => self.order_field(c, field, x, y, m.fail.unwrap()),
            Walk::Fold => self.fold_field(c, field, x, m.state),
        }
    }

    fn walk_field(
        &mut self,
        c: &mut Code,
        m: &mut Machine,
        field: &FieldTy,
        x: AddressId,
        y: AddressId,
        then: Option<[ValueId; 3]>,
    ) -> Result<Option<[ValueId; 3]>, &'static str> {
        let fold = m.walk == Walk::Fold;
        match field {
            FieldTy::Inline(t) | FieldTy::RegionRef(t) => {
                let px = c.pointer_of(self.module, x);
                let py = if fold {
                    px
                } else {
                    c.pointer_of(self.module, y)
                };
                Ok(self.descend(c, m, TypeId(t.0), px, py, then))
            }
            FieldTy::Box(t) | FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let nx = c.read_at(x, nty);
                let px_addr = c.node_payload(nx, field, TypeId(t.0));
                let px = c.pointer_of(self.module, px_addr);
                let py = if fold {
                    px
                } else {
                    let ny = c.read_at(y, nty);
                    let py_addr = c.node_payload(ny, field, TypeId(t.0));
                    c.pointer_of(self.module, py_addr)
                };
                Ok(self.descend(c, m, TypeId(t.0), px, py, then))
            }
            FieldTy::View(inner) | FieldTy::Mut(inner) => self.walk_field(c, m, inner, x, y, then),
            FieldTy::Seq(item) | FieldTy::Array(item, _) => {
                let array = match field {
                    FieldTy::Array(_, n) => Some(*n),
                    _ => None,
                };
                self.walk_sequence(c, m, field, item, array, x, y, then)
            }
            _ => unreachable!("only pointer, inline and sequence fields name a member"),
        }
    }

    fn descend(
        &mut self,
        c: &mut Code,
        m: &mut Machine,
        t: TypeId,
        x: ValueId,
        y: ValueId,
        then: Option<[ValueId; 3]>,
    ) -> Option<[ValueId; 3]> {
        let k = m.members.iter().position(|&u| u == t).unwrap();
        let resume = then.map(|[a, b, i]| self.push(c, m, a, b, i));
        c.jump(m.starts[k], &[x, y]);
        resume.map(|r| Self::resume(c, r))
    }

    fn push(
        &mut self,
        c: &mut Code,
        m: &mut Machine,
        a: ValueId,
        b: ValueId,
        i: ValueId,
    ) -> BlockId {
        let pty = c.body.values[a.index()];
        let Ty::Ptr(pt) = pty else {
            unreachable!("glue frame holds pointers");
        };
        let case_idx = m.cases.len() as u32;
        m.cases.push(pt);
        let r = c.block(&[pty, pty, Ty::Scalar(Scalar::U64)]);
        m.resumes.push(r);
        let b = (m.walk != Walk::Fold).then_some(b);
        self.push_glue_frame(c, m.frame_ty, m.frame_addr, case_idx, a, b, i);
        r
    }

    fn resume(c: &mut Code, r: BlockId) -> [ValueId; 3] {
        c.start(r);
        let ps = c.body.blocks[r.index()]
            .params
            .get(&c.body.pools.values)
            .unwrap();
        [ps[0], ps[1], ps[2]]
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_sequence(
        &mut self,
        c: &mut Code,
        m: &mut Machine,
        field: &FieldTy,
        item: &FieldTy,
        array: Option<u64>,
        x: AddressId,
        y: AddressId,
        then: Option<[ValueId; 3]>,
    ) -> Result<Option<[ValueId; 3]>, &'static str> {
        let fold = m.walk == Walk::Fold;
        let wrap = seq_wrapper_row(self.module, &mut self.recipes, field)?;
        let wrap_ty = decl_ptr(self.module, wrap);
        let xw = c.sub_addr(x, &[], PlaceTy::Declared(wrap));
        let hx_init = c.pointer_of(self.module, xw);
        let hy_init = if fold {
            hx_init
        } else {
            let yw = c.sub_addr(y, &[], PlaceTy::Declared(wrap));
            c.pointer_of(self.module, yw)
        };
        let length = |c: &mut Code, header: AddressId| match array {
            Some(n) => c.constant(n),
            None => c.read_seq_word(header, SeqWord::Len, Ty::Scalar(Scalar::U64)),
        };
        match m.walk {
            Walk::Equal(_) if array.is_none() => {
                let la = length(c, x);
                let lb = length(c, y);
                let on = c.compare(CompareOp::Eq, la, lb);
                c.require(on, m.fail.unwrap());
            }
            Walk::Fold => {
                let len = length(c, x);
                self.runtime(c, RtOp::MapHashAddWord, &[m.state, len]);
            }
            _ => {}
        }
        let owner = then.map(|[a, b, i]| self.push(c, m, a, b, i));
        let index = Ty::Scalar(Scalar::U64);
        let head = c.block(&[wrap_ty, wrap_ty, index]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        let zero = c.constant(0);
        c.jump(head, &[hx_init, hy_init, zero]);
        let [ha, hb, i] = Self::resume(c, head);
        let ha_addr = c.address(ha, PlaceTy::Declared(wrap));
        let hb_addr = if fold {
            ha_addr
        } else {
            c.address(hb, PlaceTy::Declared(wrap))
        };
        let la = length(c, ha_addr);
        let lb = if fold { la } else { length(c, hb_addr) };
        let more = c.compare(CompareOp::Lt, i, la);
        if m.walk == Walk::Order || (!fold && array.is_none()) {
            let check = c.block(&[]);
            c.branch(more, check, done);
            c.start(check);
            let more = c.compare(CompareOp::Lt, i, lb);
            c.branch(more, body, done);
        } else {
            c.branch(more, body, done);
        }
        c.start(body);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let (px, py) = if array.is_some() {
            let px = c.sub_addr(ha_addr, &[Step::Field(0), Step::Index(i)], place);
            let py = if fold {
                px
            } else {
                c.sub_addr(hb_addr, &[Step::Field(0), Step::Index(i)], place)
            };
            (px, py)
        } else {
            let px = c.sub_addr(ha_addr, &[Step::Deref, Step::Index(i)], place);
            let py = if fold {
                px
            } else {
                c.sub_addr(hb_addr, &[Step::Deref, Step::Index(i)], place)
            };
            (px, py)
        };
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        let back = self
            .walk_field(c, m, item, px, py, Some([ha, hb, next]))?
            .unwrap();
        c.jump(head, &back);
        c.start(done);
        if m.walk == Walk::Order {
            self.order_scalars(c, la, lb, m.fail.unwrap());
        }
        c.jump(m.dispatch, &[]);
        Ok(owner.map(|r| Self::resume(c, r)))
    }
}
