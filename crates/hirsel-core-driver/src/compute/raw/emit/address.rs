use super::*;
use hirsel_core_layout::TypeRef;

impl Code<'_> {
    fn field(&self, row: TypeId) -> FieldTy {
        FieldTy::Inline(TypeRef(row.0))
    }
    fn declared(&self, place: PlaceTy) -> Option<FieldTy> {
        match place {
            PlaceTy::Declared(t) => Some(self.field(t)),
            _ => None,
        }
    }

    // Projection types come from the address declarations. Basic blocks can
    // be printed in a different order from execution.
    fn projected_type(&self, mut id: AddressId) -> Result<Option<FieldTy>> {
        let mut chain = Vec::new();
        let mut ty = loop {
            let info = &self.body.addresses[id.index()];
            chain.push(id);
            match info.base {
                AddressBase::Slot(slot) => break self.declared(self.body.slots[slot.index()]),
                AddressBase::Value(_) => {
                    break if info.steps.len == 0 {
                        self.declared(info.ty)
                    } else {
                        None
                    };
                }
                AddressBase::Address(parent) => id = parent,
            }
        };
        for id in chain.into_iter().rev() {
            let info = &self.body.addresses[id.index()];
            for step in info.steps.get(&self.body.pools.steps).unwrap() {
                ty = self.project(ty, *step, info.ty)?;
            }
        }
        Ok(ty)
    }

    fn project(&self, ty: Option<FieldTy>, step: Step, result: PlaceTy) -> Result<Option<FieldTy>> {
        Ok(match step {
            Step::Seq(_) => None,
            Step::Byte(_) | Step::Index(_) => self.declared(result),
            Step::Element(_) => match ty {
                Some(FieldTy::Array(item, _)) => {
                    Some(item.projection_type(&self.module.types).clone())
                }
                _ => return Err(io::Error::other("missing inline array layout")),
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
                    return Err(io::Error::other("missing projected row"));
                };
                let case = if let Step::CaseField { case, .. } = step {
                    Some(case)
                } else {
                    None
                };
                Some(
                    self.module.types[row.index()].fields(case).unwrap()[field as usize]
                        .ty
                        .projection_type(&self.module.types)
                        .clone(),
                )
            }
        })
    }

    pub(super) fn address(
        &mut self,
        id: AddressId,
        fail: Option<BlockId>,
        site: &str,
    ) -> Result<()> {
        let info = &self.body.addresses[id.index()];
        let steps = info.steps.get(&self.body.pools.steps).unwrap();
        let (base, mut ty) = match info.base {
            AddressBase::Slot(slot) => (
                format!("(addr)(uintptr_t)(f->slots + {})", self.homes[slot.index()]),
                self.declared(self.body.slots[slot.index()]),
            ),
            AddressBase::Address(parent) => {
                (self.registers.address(parent), self.projected_type(parent)?)
            }
            AddressBase::Value(ptr) => (
                self.registers.value(ptr),
                if steps.is_empty() {
                    self.declared(info.ty)
                } else {
                    None
                },
            ),
        };
        writeln!(self.out, "{{ word p = {base};").unwrap();
        for step in steps {
            match *step {
                Step::Seq(w) => {
                    writeln!(self.out, "p += {};", w.offset()).unwrap();
                }
                Step::Deref => {
                    let counted = matches!(
                        ty,
                        Some(FieldTy::Rc(_) | FieldTy::Arc(_) | FieldTy::Shared(_))
                    );
                    writeln!(
                        self.out,
                        "p = load(p,4) + {}; if (stopped()) return;",
                        if counted { 8 } else { 0 }
                    )
                    .unwrap();
                }
                Step::Index(index) | Step::Byte(index) | Step::Element(index) => {
                    let stride = match *step {
                        Step::Index(_) => place(self.module, self.recipes, info.ty)?.0,
                        Step::Byte(_) => 1,
                        _ => {
                            let Some(FieldTy::Array(item, n)) = &ty else {
                                return Err(io::Error::other("missing inline array layout"));
                            };
                            writeln!(
                                self.out,
                                "if ({} >= {n}ull) {{ cause(1,{site}); {} }}",
                                self.registers.value(index),
                                failure(fail)
                            )
                            .unwrap();
                            let stride = PHYSICAL
                                .held_size(&self.module.types, self.recipes, Repr::Own, &item)
                                .0;

                            stride
                        }
                    };

                    if stride != 0 {
                        writeln!(self.out,"if (p > UINT32_MAX || {} > (UINT32_MAX - p) / {stride}ull) {{ invocation.status = 2; return; }} p += {} * {stride}ull;",self.registers.value(index),self.registers.value(index)).unwrap();
                    }
                }
                Step::Field(field) | Step::CaseField { field, .. } => {
                    let Some(FieldTy::Inline(row)) = &ty else {
                        return Err(io::Error::other("missing projected row"));
                    };
                    let case = if let Step::CaseField { case, .. } = *step {
                        Some(case)
                    } else {
                        None
                    };
                    let Layout::Fixed(layout) = &self.recipes[row.index()].layout else {
                        return Err(io::Error::other("fixed field in compact row"));
                    };
                    writeln!(
                        self.out,
                        "p += {}ull;",
                        layout.offsets[case.unwrap_or(0) as usize][field as usize]
                    )
                    .unwrap();
                }
            }
            ty = self.project(ty, *step, info.ty)?;
        }
        writeln!(self.out, "if (p > UINT32_MAX || p > MEMORY_BYTES) {{ invocation.status=2; return; }} {} = (addr)p; }}", self.registers.address(id)).unwrap();
        Ok(())
    }
}
