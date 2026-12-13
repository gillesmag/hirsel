//! Addresses as `i64` byte offsets, checked against memory once per run.
//!
//! A run is the addresses and accesses one block makes at constant offsets
//! (Seq, Field, CaseField) from one root, with no instruction between them
//! that can fail, calls, or takes a step. Its one test is that the root lies
//! low enough for every member to fit, made at the run's first member; the
//! members then go unchecked. A run's stop may come before a member's
//! in-bounds store, never before a failure, call or step. A D function's slot
//! is an entry alloca, so an access to it within its extent needs no test.

use super::*;

#[derive(Clone)]
pub(super) enum WalkTy {
    Field(FieldTy),
    Node(TypeRef),
    Env(TypeRef),
    Storage(FieldTy),
    StorageRegion(FieldTy, u32),
    MapEntry(FieldTy, FieldTy),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Root {
    Value(u32),
    Address(u32),
    Slot(u32),
}

#[derive(Default)]
pub(super) struct Runs {
    covered: BTreeSet<usize>,
    tests: BTreeMap<usize, (u64, Option<u64>)>,
}

struct Run {
    first: usize,
    offset: u64,
    limit: i128,
    members: Vec<usize>,
}

impl Runs {
    fn close(&mut self, run: Run) {
        // One member keeps its own test: the run would only rename it.
        if run.members.len() < 2 {
            return;
        }
        let limit = u64::try_from(run.limit).ok();
        self.tests.insert(run.first, (run.offset, limit));
        self.covered.extend(run.members);
    }
}

/// Whether an instruction lets a run continue past it: it neither fails,
/// calls, takes a step nor touches budgets. An access it makes outside a run
/// keeps its own test, whose stop a run may reorder.
fn passes(inst: &Inst, body: &Body) -> bool {
    !inst.can_fail(body)
        && matches!(
            inst,
            Inst::Const { .. }
                | Inst::ReadStatic { .. }
                | Inst::Unary { .. }
                | Inst::Binary { .. }
                | Inst::Compare { .. }
                | Inst::Convert { .. }
                | Inst::IntArith { .. }
                | Inst::MulAdd { .. }
                | Inst::ScalarUnary { .. }
                | Inst::Address { .. }
                | Inst::Read { .. }
                | Inst::Store { .. }
                | Inst::StorageLive { .. }
                | Inst::StorageDead { .. }
                | Inst::UpdateMask { .. }
                | Inst::Pointer { .. }
                | Inst::Copy { .. }
                | Inst::Move { .. }
                | Inst::Case { .. }
                | Inst::SetCase { .. }
                | Inst::LayoutConst { .. }
                | Inst::CompactWidth { .. }
                | Inst::BuiltinUse { .. }
                | Inst::LoopIteration
                | Inst::Prefetch { .. }
        )
}

impl Dfn<'_, '_> {
    fn constant_steps(&self, id: AddressId) -> Option<u64> {
        let body = self.body;
        let info = &body.addresses[id.index()];
        let steps = info.steps.get(&body.pools.steps).unwrap();
        let mut ty = self.base_walk_ty(info, steps.is_empty())?;
        let mut offset = 0u64;
        for step in steps {
            let by = match *step {
                Step::Seq(w) => w.offset(),
                Step::Field(field) => match &ty {
                    Some(WalkTy::Node(_)) => match field {
                        0 => 0,
                        1 => 8,
                        _ => return None,
                    },
                    Some(WalkTy::Env(_)) => match field {
                        1 => 8,
                        _ => return None,
                    },
                    Some(WalkTy::Field(FieldTy::FrozenBytes)) => u64::from(field) * 8,
                    Some(WalkTy::MapEntry(k, v)) => {
                        let me = PHYSICAL.map_entry(&self.module().types, self.input.recipes, k, v);
                        match field {
                            0 => me.meta,
                            1 => me.key,
                            2 => me.value,
                            _ => return None,
                        }
                    }
                    Some(WalkTy::Field(FieldTy::Inline(row))) => {
                        let Layout::Fixed(layout) = &self.input.recipes[row.index()].layout else {
                            return None;
                        };
                        layout.offsets[0][field as usize]
                    }
                    _ => return None,
                },
                Step::CaseField { case, field } => {
                    let Some(WalkTy::Field(FieldTy::Inline(row))) = &ty else {
                        return None;
                    };
                    let Layout::Fixed(layout) = &self.input.recipes[row.index()].layout else {
                        return None;
                    };
                    layout.offsets[case as usize][field as usize]
                }
                Step::Deref | Step::Index(_) | Step::Byte(_) | Step::Element(_) => return None,
            };
            offset = offset.checked_add(by)?;
            ty = self.project(ty, *step, info.ty).ok()?;
        }
        Some(offset)
    }

    pub(super) fn runs(&self) -> Runs {
        let body = self.body;
        let mem = self.mem();
        let highest = mem.min(u64::from(u32::MAX));
        let own: Vec<Option<u64>> = (0..body.addresses.len())
            .map(|a| self.constant_steps(AddressId(a as u32)))
            .collect();
        // A D function's slot extents; an F function's slots are frame memory.
        let extents: Vec<Option<u64>> = body
            .slots
            .iter()
            .map(|&s| {
                (self.frame.is_none())
                    .then(|| self.place(s).ok().map(|p| p.0))
                    .flatten()
            })
            .collect();
        let mut runs = Runs::default();
        for block in &body.blocks {
            // The constant-step addresses this block evaluated whose root has
            // not moved since: each holds its root plus its offset.
            let mut valid: BTreeMap<u32, (Root, u64)> = BTreeMap::new();
            let mut open: BTreeMap<Root, Run> = BTreeMap::new();
            let insts = block.insts.get(&body.insts).unwrap();
            for (j, inst) in insts.iter().enumerate() {
                let i = block.insts.start as usize + j;
                let passes = passes(inst, body);
                if !passes {
                    for (_, run) in std::mem::take(&mut open) {
                        runs.close(run);
                    }
                }
                let (event, extent) = match *inst {
                    Inst::Address { address, .. } => {
                        let a = address.0;
                        // Re-evaluating an address moves what is rooted at it.
                        valid.retain(|&b, (root, _)| b != a && *root != Root::Address(a));
                        if let Some(run) = open.remove(&Root::Address(a)) {
                            runs.close(run);
                        }
                        let info = &body.addresses[address.index()];
                        let (Some(offset), true) = (own[address.index()], passes) else {
                            continue;
                        };
                        let root = match info.base {
                            AddressBase::Value(v) => Some((Root::Value(v.0), offset)),
                            AddressBase::Slot(s) => Some((Root::Slot(s.0), offset)),
                            AddressBase::Address(p) if own[p.index()].is_none() => {
                                Some((Root::Address(p.0), offset))
                            }
                            // A constant-step parent this block evaluated.
                            AddressBase::Address(p) => valid
                                .get(&p.0)
                                .and_then(|&(r, o)| Some((r, o.checked_add(offset)?))),
                        };
                        let Some(root) = root else { continue };
                        valid.insert(a, root);
                        (root, None)
                    }
                    Inst::Read {
                        result, address, ..
                    } if passes => match valid.get(&address.0) {
                        Some(&root) => (root, Some(wsize(self.vty(result)))),
                        None => continue,
                    },
                    Inst::Store { address, value } if passes => match valid.get(&address.0) {
                        Some(&root) => (root, Some(wsize(self.vty(value)))),
                        None => continue,
                    },
                    _ => continue,
                };
                let (root, offset) = event;
                // The address itself must lie in memory; an access, its extent.
                let (end, bound) = match extent {
                    Some(n) => (i128::from(offset) + i128::from(n), mem),
                    None => (i128::from(offset), highest),
                };
                if let Root::Slot(s) = root
                    && let Some(size) = extents[s as usize]
                {
                    if end <= i128::from(size) {
                        runs.covered.insert(i);
                    }
                    continue;
                }
                let limit = i128::from(bound) - end;
                let run = open.entry(root).or_insert(Run {
                    first: i,
                    offset,
                    limit,
                    members: Vec::new(),
                });
                run.limit = run.limit.min(limit);
                run.members.push(i);
            }
            for (_, run) in open {
                runs.close(run);
            }
        }
        runs
    }

    pub(super) fn reach(&mut self, p: &Value, n: u64) -> Value {
        if let Some(&(offset, limit)) = self.runs.tests.get(&self.at) {
            self.run_test(p, offset, limit);
        }
        if self.runs.covered.contains(&self.at) {
            self.cast(Cast::IntToPtr, &Type::I64, p, &Type::Ptr)
        } else {
            self.checked(p, n)
        }
    }
    fn run_test(&mut self, p: &Value, offset: u64, limit: Option<u64>) {
        let ok = self.label("in");
        match limit {
            None => self.br(STOP_ADDRESS),
            Some(limit) => {
                let root = self.bin(Binary::Sub, &Type::I64, p, &int(offset));
                let out = self.cmp(Predicate::Ugt, &Type::I64, &root, &int(limit));
                self.cond(&out, STOP_ADDRESS, ok);
            }
        }
        self.block(ok);
    }

    pub(super) fn checked(&mut self, p: &Value, n: u64) -> Value {
        let mem = self.mem();
        let ok = self.label("in");
        if n > mem {
            self.br(STOP_ADDRESS);
        } else {
            let out = self.cmp(Predicate::Ugt, &Type::I64, p, &int(mem - n));
            self.cond(&out, STOP_ADDRESS, ok);
        }
        self.block(ok);
        self.cast(Cast::IntToPtr, &Type::I64, p, &Type::Ptr)
    }
    pub(super) fn checked_span(&mut self, p: &Value, n: &Value) -> Value {
        let mem = self.mem();
        let long = self.cmp(Predicate::Ugt, &Type::I64, n, &int(mem));
        let room = self.bin(Binary::Sub, &Type::I64, &int(mem), n);
        let past = self.cmp(Predicate::Ugt, &Type::I64, p, &room);
        let out = self.bin(Binary::Or, &Type::I1, &long, &past);
        let ok = self.label("in");
        self.cond(&out, STOP_ADDRESS, ok);
        self.block(ok);
        self.cast(Cast::IntToPtr, &Type::I64, p, &Type::Ptr)
    }
    pub(super) fn load_at(&mut self, t: &Type, p: &Value, n: u64) -> Value {
        let at = self.checked(p, n);
        self.load(t, &at, 1)
    }
    pub(super) fn store_at(&mut self, t: &Type, v: &Value, p: &Value, n: u64) {
        let at = self.checked(p, n);
        self.store(t, v, &at, 1);
    }
    pub(super) fn pointer(&mut self, v: ValueId) -> Value {
        let (x, t) = self.typed(v);
        self.code.coerce(&x, &t, &Type::I64)
    }
    pub(super) fn word(&mut self, v: ValueId) -> Value {
        let (x, t) = self.typed(v);
        self.code.coerce(&x, &t, &Type::I64)
    }

    pub(super) fn place(&self, t: PlaceTy) -> Lower<(u64, u64)> {
        Ok(match t {
            PlaceTy::Value(Ty::Vector(v)) => (v.size(), v.lane().size()),
            PlaceTy::Value(t) => (wsize(t), wsize(t)),
            PlaceTy::Declared(t) => match self.module().types[t.index()].repr {
                Repr::Region | Repr::Resource => (4, 4),
                _ => match &self.input.recipes[t.index()].layout {
                    Layout::Fixed(f) => (f.size, f.align),
                    Layout::Compact(_) => return refuse("a compact place"),
                },
            },
        })
    }
    fn base_walk_ty(&self, info: &AddressInfo, empty_steps: bool) -> Option<Option<WalkTy>> {
        Some(match info.base {
            AddressBase::Slot(slot) => Self::place_walk(self.body.slots[slot.index()]),
            AddressBase::Address(parent) => self.projected_type(parent).ok()?,
            AddressBase::Value(v) => match self.body.values[v.index()] {
                Ty::Ptr(pt) => match self.module().pointees[pt.index()] {
                    Pointee::Storage(_) => {
                        if empty_steps {
                            Self::place_walk(info.ty)
                        } else {
                            None
                        }
                    }
                    _ => self.pointee_walk(pt),
                },
                _ => None,
            },
        })
    }
    fn pointee_walk(&self, pt: PtId) -> Option<WalkTy> {
        match &self.module().pointees[pt.index()] {
            Pointee::Place(p) => Self::place_walk(*p),
            Pointee::Node(FieldTy::Inline(t)) => Some(WalkTy::Field(FieldTy::Inline(*t))),
            Pointee::Node(FieldTy::Box(t)) => Some(WalkTy::Field(FieldTy::Inline(*t))),
            Pointee::Node(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
                Some(WalkTy::Node(*t))
            }
            Pointee::Env(t) => Some(WalkTy::Env(TypeRef(t.0))),
            Pointee::Static(d) => match &self.module().statics[d.index()] {
                Static::Aggregate { ty, .. } => Some(WalkTy::Field(FieldTy::Inline(TypeRef(ty.0)))),
                Static::Computed {
                    ty: FieldTy::Inline(t),
                    ..
                } => Some(WalkTy::Field(FieldTy::Inline(*t))),
                _ => None,
            },
            _ => None,
        }
    }
    fn place_walk(place: PlaceTy) -> Option<WalkTy> {
        match place {
            PlaceTy::Declared(t) => Some(WalkTy::Field(FieldTy::Inline(TypeRef(t.0)))),
            PlaceTy::Value(Ty::Ptr(pt)) => Some(WalkTy::Field(FieldTy::Ptr(pt))),
            PlaceTy::Value(_) => None,
        }
    }
    pub(super) fn projected_type(&self, mut id: AddressId) -> Lower<Option<WalkTy>> {
        let body = self.body;
        let mut chain = Vec::new();
        let mut ty = loop {
            let info = &body.addresses[id.index()];
            chain.push(id);
            match info.base {
                AddressBase::Slot(slot) => break Self::place_walk(body.slots[slot.index()]),
                AddressBase::Value(v) => {
                    break match body.values[v.index()] {
                        Ty::Ptr(pt) => match self.module().pointees[pt.index()] {
                            Pointee::Storage(_) => {
                                if info.steps.len == 0 {
                                    Self::place_walk(info.ty)
                                } else {
                                    None
                                }
                            }
                            _ => self.pointee_walk(pt),
                        },
                        _ => None,
                    };
                }
                AddressBase::Address(parent) => id = parent,
            }
        };
        for id in chain.into_iter().rev() {
            let info = &body.addresses[id.index()];
            for step in info.steps.get(&body.pools.steps).unwrap() {
                ty = self.project(ty, *step, info.ty)?;
            }
        }
        Ok(ty)
    }
    fn unwrap_walk_ty(&self, mut ty: Option<WalkTy>) -> Option<WalkTy> {
        let types = &self.module().types;
        for _ in 0..=types.len() {
            let Some(WalkTy::Field(FieldTy::Inline(row))) = ty else {
                break;
            };
            let shape = &types[row.index()];
            if matches!(shape.repr, Repr::Own | Repr::Scoped)
                && let hirsel_core_layout::Body::Record(fs) = &shape.body
                && fs.len() == 1
            {
                ty = Some(WalkTy::Field(fs[0].ty.projection_type(types).clone()));
                continue;
            }
            break;
        }
        ty
    }
    pub(super) fn project(
        &self,
        ty: Option<WalkTy>,
        step: Step,
        result: PlaceTy,
    ) -> Lower<Option<WalkTy>> {
        let types = &self.module().types;
        Ok(match step {
            Step::Seq(_) => None,
            Step::Byte(_) => Self::place_walk(result),
            Step::Index(_) => match ty {
                Some(WalkTy::Field(FieldTy::Array(item, _)))
                | Some(WalkTy::Storage(FieldTy::Seq(item))) => {
                    Some(WalkTy::Field(item.projection_type(types).clone()))
                }
                Some(WalkTy::StorageRegion(FieldTy::Columns(row), region)) => {
                    let cols = hirsel_core_layout::columns(types, &row);
                    Some(WalkTy::Field(
                        cols[region as usize].projection_type(types).clone(),
                    ))
                }
                Some(WalkTy::StorageRegion(FieldTy::Map(k, v), 0)) => {
                    Some(WalkTy::MapEntry(*k, *v))
                }
                Some(WalkTy::StorageRegion(FieldTy::Map(..), _)) => None,
                _ => Self::place_walk(result),
            },
            Step::Element(_) => match ty {
                Some(WalkTy::Field(FieldTy::Array(item, _))) => {
                    Some(WalkTy::Field(item.projection_type(types).clone()))
                }
                _ => return Err(Lowering("missing inline array layout".into())),
            },
            Step::Deref => match self.unwrap_walk_ty(ty) {
                Some(WalkTy::Field(
                    FieldTy::Box(t)
                    | FieldTy::Rc(t)
                    | FieldTy::Arc(t)
                    | FieldTy::Shared(t)
                    | FieldTy::RegionRef(t)
                    | FieldTy::Inline(t),
                )) => Some(WalkTy::Field(FieldTy::Inline(t))),
                Some(WalkTy::Field(
                    ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)),
                )) => Some(WalkTy::Storage(ft)),
                Some(WalkTy::Field(FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt))) => {
                    self.pointee_walk(pt)
                }
                _ => None,
            },
            Step::Field(field) => match ty {
                Some(WalkTy::Storage(ft)) => Some(WalkTy::StorageRegion(ft, field)),
                Some(WalkTy::MapEntry(k, v)) => match field {
                    0 => None,
                    1 => Some(WalkTy::Field(k.projection_type(types).clone())),
                    2 => Some(WalkTy::Field(v.projection_type(types).clone())),
                    _ => return Err(Lowering("map entry field out of range".into())),
                },
                Some(WalkTy::Node(t)) => match field {
                    0 => None,
                    1 => Some(WalkTy::Field(FieldTy::Inline(t))),
                    _ => return Err(Lowering("counted node field out of range".into())),
                },
                Some(WalkTy::Env(t)) => match field {
                    1 => Some(WalkTy::Field(FieldTy::Inline(t))),
                    _ => return Err(Lowering("env field out of range".into())),
                },
                Some(WalkTy::Field(FieldTy::FrozenBytes)) => None,
                Some(WalkTy::Field(FieldTy::Inline(row))) => Some(WalkTy::Field(
                    types[row.index()].fields(None).unwrap()[field as usize]
                        .ty
                        .projection_type(types)
                        .clone(),
                )),
                _ => return Err(Lowering("missing projected row".into())),
            },
            Step::CaseField { case, field } => {
                let Some(WalkTy::Field(FieldTy::Inline(row))) = ty else {
                    return Err(Lowering("missing projected row".into()));
                };
                Some(WalkTy::Field(
                    types[row.index()].fields(Some(case)).unwrap()[field as usize]
                        .ty
                        .projection_type(types)
                        .clone(),
                ))
            }
        })
    }

    pub(super) fn address(&mut self, id: AddressId, fail: Option<BlockId>) -> Lower<()> {
        let body = self.body;
        let info = &body.addresses[id.index()];
        let steps = info.steps.get(&body.pools.steps).unwrap();
        let (mut p, mut ty) = match info.base {
            AddressBase::Slot(slot) => {
                let home: Value = Local::Slot(slot.index()).into();
                (
                    self.code.coerce(&home, &Type::Ptr, &Type::I64),
                    Self::place_walk(body.slots[slot.index()]),
                )
            }
            AddressBase::Address(parent) => (self.addr(parent), self.projected_type(parent)?),
            AddressBase::Value(v) => {
                let p = self.pointer(v);
                if self.null_guard.base(id) {
                    self.null_check(&p);
                }
                let w = match body.values[v.index()] {
                    Ty::Ptr(pt) => match self.module().pointees[pt.index()] {
                        Pointee::Storage(_) => {
                            if steps.is_empty() {
                                Self::place_walk(info.ty)
                            } else {
                                None
                            }
                        }
                        _ => self.pointee_walk(pt),
                    },
                    _ => None,
                };
                (p, w)
            }
        };
        let max = int(u32::MAX);
        let mut carrier_cap: Option<Value> = None;
        for step in steps {
            match *step {
                Step::Seq(w) => p = self.offset_word(&p, w.offset()),
                Step::Deref => {
                    let uw = self.unwrap_walk_ty(ty.clone());
                    if let Some(WalkTy::Field(
                        ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)),
                    )) = uw
                    {
                        if matches!(ft, FieldTy::Columns(_) | FieldTy::Map(..)) {
                            let cap_at = self.offset_word(&p, 16);
                            carrier_cap = Some(self.load_at(&Type::I64, &cap_at, 8));
                        } else {
                            carrier_cap = None;
                        }
                        let target = self.load_at(&Type::I32, &p, 4);
                        p = self.zext(&Type::I32, &target, &Type::I64);
                    } else {
                        carrier_cap = None;
                        let counted = matches!(
                            uw,
                            Some(WalkTy::Field(
                                FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_)
                            ))
                        );
                        let target = self.load_at(&Type::I32, &p, 4);
                        p = self.zext(&Type::I32, &target, &Type::I64);
                        self.null_check(&p);
                        if counted {
                            p = self.offset_word(&p, 8);
                        }
                    }
                }
                Step::Index(index) | Step::Byte(index) | Step::Element(index) => {
                    let stride = match *step {
                        Step::Index(_) => match &ty {
                            Some(WalkTy::Field(FieldTy::Array(item, _)))
                            | Some(WalkTy::Storage(FieldTy::Seq(item))) => {
                                PHYSICAL
                                    .held_size(
                                        &self.module().types,
                                        self.input.recipes,
                                        Repr::Own,
                                        item,
                                    )
                                    .0
                            }
                            Some(WalkTy::StorageRegion(ft, region)) => {
                                let regions = hirsel_core_layout::storage::regions(
                                    PHYSICAL,
                                    &self.module().types,
                                    self.input.recipes,
                                    ft,
                                )
                                .expect("carrier regions");
                                regions[*region as usize].stride
                            }
                            _ => self.place(info.ty)?.0,
                        },
                        Step::Byte(_) => 1,
                        _ => {
                            let Some(WalkTy::Field(FieldTy::Array(item, n))) = &ty else {
                                return Err(Lowering("missing inline array layout".into()));
                            };
                            let (item, n) = (item.clone(), *n);
                            let i = self.word(index);
                            let outside = self.cmp(Predicate::Uge, &Type::I64, &i, &int(n));
                            self.branch_failure(&outside, fail, Some(1));
                            PHYSICAL
                                .held_size(
                                    &self.module().types,
                                    self.input.recipes,
                                    Repr::Own,
                                    &item,
                                )
                                .0
                        }
                    };
                    if stride != 0 {
                        let i = self.word(index);
                        let high = self.cmp(Predicate::Ugt, &Type::I64, &p, &max);
                        let room = self.bin(Binary::Sub, &Type::I64, &max, &p);
                        let room = self.bin(Binary::UDiv, &Type::I64, &room, &int(stride));
                        let far = self.cmp(Predicate::Ugt, &Type::I64, &i, &room);
                        let out = self.bin(Binary::Or, &Type::I1, &high, &far);
                        let ok = self.label("in");
                        self.cond(&out, STOP_ADDRESS, ok);
                        self.block(ok);
                        let by = self.bin(Binary::Mul, &Type::I64, &i, &int(stride));
                        p = self.bin(Binary::Add, &Type::I64, &p, &by);
                    }
                }
                Step::Field(field) => match &ty {
                    Some(WalkTy::Storage(ft)) => {
                        if field != 0 {
                            let cap = carrier_cap
                                .clone()
                                .expect("multi-region storage deref loads cap");
                            let regions = hirsel_core_layout::storage::regions(
                                PHYSICAL,
                                &self.module().types,
                                self.input.recipes,
                                ft,
                            )
                            .expect("carrier regions");
                            let off = regions[field as usize]
                                .lower_offset(&mut crate::core::build::Steps(self), &cap);
                            p = self.bin(Binary::Add, &Type::I64, &p, &off);
                        }
                    }
                    Some(WalkTy::MapEntry(k, v)) => {
                        let me = PHYSICAL.map_entry(&self.module().types, self.input.recipes, k, v);
                        let at = match field {
                            0 => me.meta,
                            1 => me.key,
                            2 => me.value,
                            _ => return Err(Lowering("map entry field out of range".into())),
                        };
                        p = self.offset_word(&p, at);
                    }
                    Some(WalkTy::Node(_)) => match field {
                        0 => {}
                        1 => p = self.offset_word(&p, 8),
                        _ => return Err(Lowering("counted node field out of range".into())),
                    },
                    Some(WalkTy::Env(_)) => match field {
                        1 => p = self.offset_word(&p, 8),
                        _ => return Err(Lowering("env field out of range".into())),
                    },
                    Some(WalkTy::Field(FieldTy::FrozenBytes)) => {
                        p = self.offset_word(&p, u64::from(field) * 8);
                    }
                    Some(WalkTy::Field(FieldTy::Inline(row))) => {
                        let Layout::Fixed(layout) = &self.input.recipes[row.index()].layout else {
                            return refuse("a field of a compact row");
                        };
                        let at = layout.offsets[0][field as usize];
                        p = self.offset_word(&p, at);
                    }
                    _ => return Err(Lowering("missing projected row".into())),
                },
                Step::CaseField { case, field } => {
                    let Some(WalkTy::Field(FieldTy::Inline(row))) = &ty else {
                        return Err(Lowering("missing projected row".into()));
                    };
                    let Layout::Fixed(layout) = &self.input.recipes[row.index()].layout else {
                        return refuse("a field of a compact row");
                    };
                    let at = layout.offsets[case as usize][field as usize];
                    p = self.offset_word(&p, at);
                }
            }
            ty = self.project(ty, *step, info.ty)?;
        }
        // The address itself must lie in memory; an access checks its extent.
        if let Some(&(offset, limit)) = self.runs.tests.get(&self.at) {
            self.run_test(&p, offset, limit);
        } else if !self.runs.covered.contains(&self.at) {
            let out = self.cmp(
                Predicate::Ugt,
                &Type::I64,
                &p,
                &int(self.mem().min(u64::from(u32::MAX))),
            );
            let ok = self.label("in");
            self.cond(&out, STOP_ADDRESS, ok);
            self.block(ok);
        }
        self.store(&Type::I64, &p, &Local::Address(id.index()).into(), 0);
        Ok(())
    }
    /// FAIL-15: stops with `Null` when `p`, a pointer the address is about to
    /// leave, is null; compared before any offset from it.
    fn null_check(&mut self, p: &Value) {
        let null = self.cmp(Predicate::Eq, &Type::I64, p, &int(0));
        let ok = self.label("in");
        self.cond(&null, STOP_NULL, ok);
        self.block(ok);
    }
    pub(super) fn load_word(&mut self, p: &Value, offset: u64) -> Value {
        let at = self.offset_word(p, offset);
        self.load_at(&Type::I64, &at, 8)
    }
    pub(super) fn offset_word(&mut self, p: &Value, n: u64) -> Value {
        if n == 0 {
            p.clone()
        } else {
            self.bin(Binary::Add, &Type::I64, p, &int(n))
        }
    }
}
