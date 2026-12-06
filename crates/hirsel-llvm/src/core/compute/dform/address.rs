//! W9: addresses as `i64` byte offsets, each access checked against memory.

use super::*;

impl Dfn<'_, '_> {
    /// W9: stops unless `n` bytes at `p` lie in memory; the pointer to them.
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
    /// A pointer value as an `i64` address.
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
            PlaceTy::Value(Ty::Vector(_)) => return refuse(Owner::L3c, "a vector place"),
            PlaceTy::Value(t) => (wsize(t), wsize(t)),
            PlaceTy::Declared(t) => match self.module().types[t.index()].repr {
                Repr::Region | Repr::Resource => (4, 4),
                _ => match &self.input.recipes[t.index()].layout {
                    Layout::Fixed(f) => (f.size, f.align),
                    Layout::Compact(_) => return refuse(Owner::L3a, "a compact place"),
                },
            },
        })
    }
    pub(super) fn declared(place: PlaceTy) -> Option<FieldTy> {
        match place {
            PlaceTy::Declared(t) => Some(FieldTy::Inline(TypeRef(t.0))),
            _ => None,
        }
    }
    pub(super) fn projected_type(&self, mut id: AddressId) -> Lower<Option<FieldTy>> {
        let body = self.body;
        let mut chain = Vec::new();
        let mut ty = loop {
            let info = &body.addresses[id.index()];
            chain.push(id);
            match info.base {
                AddressBase::Slot(slot) => break Self::declared(body.slots[slot.index()]),
                AddressBase::Value(_) => {
                    break if info.steps.len == 0 {
                        Self::declared(info.ty)
                    } else {
                        None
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
    pub(super) fn project(
        &self,
        ty: Option<FieldTy>,
        step: Step,
        result: PlaceTy,
    ) -> Lower<Option<FieldTy>> {
        let types = &self.module().types;
        Ok(match step {
            Step::Seq(_) => None,
            Step::Byte(_) | Step::Index(_) => Self::declared(result),
            Step::Element(_) => match ty {
                Some(FieldTy::Array(item, _)) => Some(item.projection_type(types).clone()),
                _ => return Err(Lowering::Error("missing inline array layout".into())),
            },
            Step::Deref => match ty {
                Some(
                    FieldTy::Box(t)
                    | FieldTy::Rc(t)
                    | FieldTy::Arc(t)
                    | FieldTy::Shared(t)
                    | FieldTy::RegionRef(t)
                    | FieldTy::Inline(t),
                ) => Some(FieldTy::Inline(t)),
                _ => None,
            },
            Step::Field(field) | Step::CaseField { field, .. } => {
                let Some(FieldTy::Inline(row)) = ty else {
                    return Err(Lowering::Error("missing projected row".into()));
                };
                let case = match step {
                    Step::CaseField { case, .. } => Some(case),
                    _ => None,
                };
                Some(
                    types[row.index()].fields(case).unwrap()[field as usize]
                        .ty
                        .projection_type(types)
                        .clone(),
                )
            }
        })
    }

    /// W9: the address's `i64` byte offset, its projection checked as it goes.
    pub(super) fn address(&mut self, id: AddressId, fail: Option<BlockId>) -> Lower<()> {
        let body = self.body;
        let info = &body.addresses[id.index()];
        let steps = info.steps.get(&body.pools.steps).unwrap();
        let (mut p, mut ty) = match info.base {
            AddressBase::Slot(slot) => {
                let home: Value = Local::Slot(slot.index()).into();
                (
                    self.code.coerce(&home, &Type::Ptr, &Type::I64),
                    Self::declared(body.slots[slot.index()]),
                )
            }
            AddressBase::Address(parent) => (self.addr(parent), self.projected_type(parent)?),
            AddressBase::Value(v) => (
                self.pointer(v),
                if steps.is_empty() {
                    Self::declared(info.ty)
                } else {
                    None
                },
            ),
        };
        let max = int(u32::MAX);
        for step in steps {
            match *step {
                Step::Seq(w) => p = self.offset_word(&p, w.offset()),
                Step::Deref => {
                    let counted = matches!(
                        ty,
                        Some(FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_))
                    );
                    let target = self.load_at(&Type::I32, &p, 4);
                    p = self.zext(&Type::I32, &target, &Type::I64);
                    if counted {
                        p = self.offset_word(&p, 8);
                    }
                }
                Step::Index(index) | Step::Byte(index) | Step::Element(index) => {
                    let stride = match *step {
                        Step::Index(_) => self.place(info.ty)?.0,
                        Step::Byte(_) => 1,
                        _ => {
                            let Some(FieldTy::Array(item, n)) = &ty else {
                                return Err(Lowering::Error("missing inline array layout".into()));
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
                Step::Field(field) | Step::CaseField { field, .. } => {
                    let Some(FieldTy::Inline(row)) = &ty else {
                        return Err(Lowering::Error("missing projected row".into()));
                    };
                    let case = match *step {
                        Step::CaseField { case, .. } => case,
                        _ => 0,
                    };
                    let Layout::Fixed(layout) = &self.input.recipes[row.index()].layout else {
                        return refuse(Owner::L3a, "a field of a compact row");
                    };
                    let at = layout.offsets[case as usize][field as usize];
                    p = self.offset_word(&p, at);
                }
            }
            ty = self.project(ty, *step, info.ty)?;
        }
        // The address itself must lie in memory; an access checks its extent.
        let out = self.cmp(
            Predicate::Ugt,
            &Type::I64,
            &p,
            &int(self.mem().min(u64::from(u32::MAX))),
        );
        let ok = self.label("in");
        self.cond(&out, STOP_ADDRESS, ok);
        self.block(ok);
        self.store(&Type::I64, &p, &Local::Address(id.index()).into(), 0);
        Ok(())
    }
    pub(super) fn offset_word(&mut self, p: &Value, n: u64) -> Value {
        if n == 0 {
            p.clone()
        } else {
            self.bin(Binary::Add, &Type::I64, p, &int(n))
        }
    }
}
