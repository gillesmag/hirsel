use super::*;
use hirsel_core_layout::{FieldTy, Layout, Repr, TypeRef, field_size};

mod alignment;
mod copy;
mod fill;
mod null_walk;

pub(super) fn zeroext(ty: Type, value: impl Into<Value>) -> CArg {
    (Parameter::extended(ty, Extension::Zero), value.into())
}

pub(super) enum Payer {
    Current,
    Region(Value),
}

#[derive(Clone, Copy)]
pub(super) enum PointerOrigin {
    Address(AddressId),
    Read(AddressId),
    Static(StaticId),
    Parameter(PlaceTy),
}

pub(super) fn pointer_origins(body: &Body, sig: &Signature) -> Box<[Option<PointerOrigin>]> {
    let mut origins = vec![None; body.values.len()];
    if !body.edges.iter().any(|edge| edge.target.index() == 0) {
        let parameters =
            sig.dest
                .map(PlaceTy::Declared)
                .into_iter()
                .map(Some)
                .chain(sig.params.iter().map(|param| match *param {
                    Param::Address { place, .. } => Some(place),
                    Param::Value(_) | Param::Own(_) | Param::Borrow { .. } => None,
                }));
        let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
        for (&value, place) in entry.iter().zip(parameters) {
            origins[value.index()] = place.map(PointerOrigin::Parameter);
        }
    }
    for inst in &body.insts {
        match *inst {
            Inst::Pointer { result, address } => {
                origins[result.index()] = Some(PointerOrigin::Address(address));
            }
            Inst::ReadStatic { result, data } => {
                origins[result.index()] = Some(PointerOrigin::Static(data));
            }
            Inst::Read {
                result, address, ..
            } if matches!(body.values[result.index()], Ty::Ptr(_)) => {
                origins[result.index()] = Some(PointerOrigin::Read(address));
            }
            _ => {}
        }
    }
    origins.into_boxed_slice()
}

#[derive(Clone)]
pub(super) enum At {
    Declared(TypeId),
    Box(TypeId),
    Pointer(TypeId),
    Counted(TypeId),
    Node(TypeId),
    Env(TypeId),
    PtrVal(PtId),
    Array(Box<FieldTy>, u64),
    Carrier(Box<FieldTy>),
    Storage(Box<FieldTy>),
    StorageRegion(Box<FieldTy>, u32),
    MapEntry(Box<FieldTy>, Box<FieldTy>),
    Words,
    Other,
}
impl FunctionEmitter<'_> {
    pub(super) fn fixed(&self, t: TypeId) -> &hirsel_core_layout::Fixed {
        let Layout::Fixed(f) = &self.recipes[t.index()].layout else {
            panic!("compact projection requires its extent recipe")
        };
        f
    }
    /// A resource or region value is held as a pointer to its block (MEM-5, MEM-24).
    fn by_block(&self, t: TypeId) -> bool {
        matches!(
            self.module.types[t.index()].repr,
            Repr::Resource | Repr::Region
        )
    }
    fn kind_of(&self, t: TypeId) -> At {
        if self.by_block(t) {
            At::Pointer(t)
        } else {
            At::Declared(t)
        }
    }
    fn place_kind(&self, p: PlaceTy) -> At {
        match p {
            PlaceTy::Declared(t) => self.kind_of(t),
            PlaceTy::Value(Ty::Ptr(pt)) => At::PtrVal(pt),
            PlaceTy::Value(_) => At::Other,
        }
    }
    fn pointee_kind(&self, pt: PtId) -> At {
        match &self.module.pointees[pt.index()] {
            Pointee::Place(p) => self.place_kind(*p),
            Pointee::Node(FieldTy::Inline(t)) => At::Declared(TypeId(t.0)),
            Pointee::Node(FieldTy::Box(t)) => self.kind_of(TypeId(t.0)),
            Pointee::Node(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => {
                At::Node(TypeId(t.0))
            }
            Pointee::Env(t) => At::Env(*t),
            Pointee::Static(d) => match &self.module.statics[d.index()] {
                Static::Aggregate { ty, .. } => self.kind_of(*ty),
                Static::Computed {
                    ty: FieldTy::Inline(t),
                    ..
                } => self.kind_of(TypeId(t.0)),
                _ => At::Other,
            },
            _ => At::Other,
        }
    }
    fn field_kind(&self, t: &FieldTy) -> At {
        match t.projection_type(&self.module.types) {
            FieldTy::Inline(t) => self.kind_of(TypeId(t.0)),
            FieldTy::Box(t) => At::Box(TypeId(t.0)),
            FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t) => At::Counted(TypeId(t.0)),
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => At::PtrVal(*pt),
            FieldTy::Array(e, n) => At::Array(e.clone(), *n),
            ft @ (FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..)) => {
                At::Carrier(Box::new(ft.clone()))
            }
            FieldTy::Locator(_)
            | FieldTy::Text
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_) => At::Other,
            FieldTy::FrozenBytes => At::Words,
            _ => At::Other,
        }
    }
    fn unwrap_at(&self, mut at: At) -> At {
        while let At::Declared(t) = at {
            match &self.module.types[t.index()] {
                r if matches!(r.repr, Repr::Own | Repr::Scoped) => match &r.body {
                    hirsel_core_layout::Body::Record(fs) if fs.len() == 1 => {
                        at = self.field_kind(&fs[0].ty);
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        at
    }
    pub(super) fn place_layout(&self, t: PlaceTy) -> (u64, u64) {
        match t {
            PlaceTy::Value(t) => (size(t), size(t)),
            PlaceTy::Declared(t) if self.by_block(t) => (8, 8),
            PlaceTy::Declared(t) => {
                let f = self.fixed(t);
                (f.size, f.align)
            }
        }
    }
    /// The exclusive end of a typed len or capacity read's value,
    /// `seq_len_bound` of the element's logical size (MEM-24), when there is one.
    pub(super) fn seq_word_range(&self, address: AddressId) -> Option<u64> {
        let info = &self.body.addresses[address.index()];
        let steps = info.steps.get(&self.body.pools.steps).unwrap();
        let (Step::Seq(SeqWord::Len | SeqWord::Cap), before) = steps.split_last()? else {
            return None;
        };
        let at = self.unwrap_at(self.walk(address, before.len()));
        let At::Carrier(ft) = at else {
            return None;
        };
        let FieldTy::Seq(element) = *ft else {
            return None;
        };
        let size = field_size(&self.module.types, self.recipes, &element).2;
        Some(hirsel_core_layout::charge::seq_len_bound(size)? + 1)
    }
    /// The TBAA access type of a scalar read or store at `address`: a `seq`
    /// carrier word, or a scalar leaf that no carrier word can occupy. Any
    /// other place keeps the program storage type, which aliases both.
    pub(super) fn storage_memory(&self, address: AddressId) -> Option<usize> {
        let info = &self.body.addresses[address.index()];
        let steps = info.steps.get(&self.body.pools.steps).unwrap();
        let (last, before) = steps.split_last()?;
        let scalar = |t: &FieldTy| {
            matches!(t, FieldTy::Scalar(_) | FieldTy::Box(_) | FieldTy::Rc(_))
                || matches!(t, FieldTy::Arc(_) | FieldTy::Shared(_))
        };
        let data = match *last {
            Step::Seq(_) => return Some(alias::SEQ_WORD_ACCESS),
            Step::Byte(at) => {
                let PlaceTy::Value(ty) = info.ty else {
                    return None;
                };
                self.scalar_buffer(address)
                    || (before.is_empty()
                        && self.constants[at.index()]
                            .and_then(|offset| offset.checked_add(size(ty)))
                            .zip(self.inline_scalar_extent(info.base))
                            .is_some_and(|(end, extent)| end <= extent))
            }
            _ if steps.iter().any(|s| matches!(s, Step::Byte(_))) => false,
            Step::Index(_) => matches!(info.ty, PlaceTy::Value(_)),
            Step::Element(_) => {
                matches!(self.walk(address, before.len()), At::Array(e, _) if scalar(&e))
            }
            Step::Field(field) | Step::CaseField { field, .. } => {
                let case = match *last {
                    Step::CaseField { case, .. } => Some(case),
                    _ => None,
                };
                match self.walk(address, before.len()) {
                    At::Declared(t) => self.module.types[t.index()]
                        .fields(case)
                        .is_some_and(|f| scalar(&f[field as usize].ty)),
                    _ => false,
                }
            }
            Step::Deref => false,
        };
        data.then_some(alias::DATA_ACCESS)
    }
    /// A typed data word of a scalar sequence points into an element buffer.
    /// Its bytes hold no carriers. Raw projections preserve that fact for
    /// accesses within the buffer, which the CoreIR producer bounds.
    pub(super) fn scalar_buffer(&self, mut address: AddressId) -> bool {
        loop {
            let info = &self.body.addresses[address.index()];
            let steps = info.steps.get(&self.body.pools.steps).unwrap();
            if let Some((Step::Deref, rest)) = steps.split_first()
                && rest
                    .iter()
                    .all(|s| matches!(s, Step::Byte(_) | Step::Index(_)))
            {
                let before = self.walk(address, 0);
                let carrier = match before {
                    At::Carrier(ft) => Some(*ft),
                    At::Declared(t) => match &self.module.types[t.index()].body {
                        hirsel_core_layout::Body::Record(fs) if fs.len() == 1 => {
                            Some(fs[0].ty.projection_type(&self.module.types).clone())
                        }
                        _ => None,
                    },
                    _ => None,
                };
                return matches!(
                    carrier,
                    Some(FieldTy::Seq(element)) if matches!(*element, FieldTy::Scalar(_))
                );
            }
            if !steps
                .iter()
                .all(|s| matches!(s, Step::Byte(_) | Step::Index(_)))
            {
                return false;
            }
            match info.base {
                AddressBase::Slot(_) => return false,
                AddressBase::Address(parent) => address = parent,
                AddressBase::Value(value) => {
                    match self.pointer_origins.get(value.index()).copied().flatten() {
                        Some(PointerOrigin::Address(parent)) => address = parent,
                        Some(PointerOrigin::Read(source)) => {
                            let info = &self.body.addresses[source.index()];
                            let steps = info.steps.get(&self.body.pools.steps).unwrap();
                            let Some((Step::Seq(SeqWord::Data), before)) = steps.split_last()
                            else {
                                return false;
                            };
                            return matches!(
                                self.walk(source, before.len()),
                                At::Carrier(ft)
                                    if matches!(&*ft, FieldTy::Seq(element) if matches!(**element, FieldTy::Scalar(_)))
                            );
                        }
                        Some(PointerOrigin::Parameter(_) | PointerOrigin::Static(_)) | None => {
                            return false;
                        }
                    }
                }
            }
        }
    }

    /// A constant byte access inside the physical scalar array cannot reach
    /// other fields in the same allocation. Leave dynamic Inline offsets
    /// unclassified when this projection has no extent proof.
    pub(super) fn inline_scalar_extent(&self, base: AddressBase) -> Option<u64> {
        let declared = match base {
            AddressBase::Slot(slot) => self.body.slots[slot.index()],
            AddressBase::Value(value) => {
                match self.pointer_origins.get(value.index()).copied().flatten() {
                    Some(PointerOrigin::Parameter(place)) => place,
                    Some(PointerOrigin::Address(address)) => {
                        let info = &self.body.addresses[address.index()];
                        let (AddressBase::Slot(slot), 0) = (info.base, info.steps.len) else {
                            return None;
                        };
                        self.body.slots[slot.index()]
                    }
                    _ => return None,
                }
            }
            AddressBase::Address(_) => return None,
        };
        let PlaceTy::Declared(row) = declared else {
            return None;
        };
        let shape = &self.module.types[row.index()];
        if shape.repr != Repr::Own {
            return None;
        }
        let [field] = shape.fields(None)? else {
            return None;
        };
        let FieldTy::Array(element, lanes) = &field.ty else {
            return None;
        };
        let FieldTy::Scalar(lane) = **element else {
            return None;
        };
        lane.size().checked_mul(*lanes)
    }

    /// Fixed projections retain the extent of a typed slot or loan. A raw
    /// offset, reinterpretation or dereference needs its own size proof.
    fn fixed_projection(&self, mut address: AddressId) -> bool {
        loop {
            let info = &self.body.addresses[address.index()];
            let steps = info.steps.get(&self.body.pools.steps).unwrap();
            if steps
                .iter()
                .any(|step| matches!(step, Step::Byte(_) | Step::Index(_) | Step::Deref))
            {
                return false;
            }
            address = match info.base {
                AddressBase::Slot(_) => return true,
                AddressBase::Address(parent) => parent,
                AddressBase::Value(value) if steps.is_empty() => {
                    match self.pointer_origins.get(value.index()).copied().flatten() {
                        Some(PointerOrigin::Parameter(place @ PlaceTy::Declared(t))) => {
                            return info.ty == place
                                && self.module.types[t.index()].repr == Repr::Own;
                        }
                        Some(PointerOrigin::Address(parent))
                            if info.ty == self.body.addresses[parent.index()].ty =>
                        {
                            parent
                        }
                        _ => return false,
                    }
                }
                AddressBase::Value(_) => return false,
            };
        }
    }

    fn kind_at(&self, address: AddressId) -> At {
        self.walk(address, usize::MAX)
    }
    fn walk(&self, address: AddressId, last: usize) -> At {
        let top = address;
        let mut chain = Vec::new();
        let mut address = address;
        let mut at = loop {
            let info = &self.body.addresses[address.index()];
            chain.push(address);
            match info.base {
                AddressBase::Slot(slot) => {
                    break self.place_kind(self.body.slots[slot.index()]);
                }
                AddressBase::Value(v) => {
                    break match self.body.values[v.index()] {
                        Ty::Ptr(pt) => match self.module.pointees[pt.index()] {
                            Pointee::Storage(_) => match info.ty {
                                PlaceTy::Declared(t) if info.steps.len == 0 => self.kind_of(t),
                                _ => At::Other,
                            },
                            _ => self.pointee_kind(pt),
                        },
                        _ => At::Other,
                    };
                }
                AddressBase::Address(parent) => address = parent,
            }
        };
        for address in chain.into_iter().rev() {
            let info = &self.body.addresses[address.index()];
            let steps = info.steps.get(&self.body.pools.steps).unwrap();
            let take = if address == top {
                last.min(steps.len())
            } else {
                steps.len()
            };
            for step in &steps[..take] {
                at = match *step {
                    Step::Deref => match self.unwrap_at(at) {
                        At::Pointer(t) => At::Declared(t),
                        At::Box(t) => self.kind_of(t),
                        At::Counted(t) => self.kind_of(t),
                        At::Carrier(ft) => At::Storage(ft),
                        At::PtrVal(pt) => self.pointee_kind(pt),
                        _ => At::Other,
                    },
                    Step::Byte(_) => self.place_kind(info.ty),
                    Step::Index(_) => match at {
                        At::Array(element, _) => self.field_kind(&element),
                        At::Storage(ft) => match *ft {
                            FieldTy::Seq(element) => self.field_kind(&element),
                            _ => self.place_kind(info.ty),
                        },
                        At::StorageRegion(ft, region) => match *ft {
                            FieldTy::Columns(row) => {
                                let cols = hirsel_core_layout::columns(&self.module.types, &row);
                                self.field_kind(cols[region as usize])
                            }
                            FieldTy::Map(k, v) if region == 0 => At::MapEntry(k, v),
                            FieldTy::Map(..) => At::Other,
                            _ => self.place_kind(info.ty),
                        },
                        _ => self.place_kind(info.ty),
                    },
                    Step::Seq(_) => At::Other,
                    Step::Element(_) => {
                        let At::Array(element, _) = at else {
                            unreachable!("verified Element steps operate on arrays")
                        };
                        self.field_kind(&element)
                    }
                    Step::Field(field) => match at {
                        At::Storage(ft) => At::StorageRegion(ft, field),
                        At::MapEntry(k, v) => match field {
                            0 => At::Other,
                            1 => self.field_kind(&k),
                            2 => self.field_kind(&v),
                            _ => unreachable!("map entry field"),
                        },
                        At::Node(t) => match field {
                            0 => At::Other,
                            1 => self.kind_of(t),
                            _ => unreachable!("a collection node has only state and payload"),
                        },
                        At::Env(t) => match field {
                            1 => At::Declared(t),
                            _ => unreachable!("the environment link holds one environment field"),
                        },
                        At::Words => At::Other,
                        At::Declared(t) => self.field_kind(
                            &self.module.types[t.index()].fields(None).unwrap()[field as usize].ty,
                        ),
                        _ => unreachable!("a Field step requires a record, node or environment"),
                    },
                    Step::CaseField { case, field } => match at {
                        At::Declared(t) => self.field_kind(
                            &self.module.types[t.index()].fields(Some(case)).unwrap()
                                [field as usize]
                                .ty,
                        ),
                        _ => unreachable!("CaseField needs a named variant"),
                    },
                };
            }
        }
        at
    }
    pub(super) fn project(&mut self, address: AddressId, fail: Option<BlockId>) -> Result<()> {
        let info = &self.body.addresses[address.index()];
        let (mut p, mut at) = match info.base {
            AddressBase::Slot(s) => (
                self.slot_home(s),
                self.place_kind(self.body.slots[s.index()]),
            ),
            AddressBase::Value(v) => (
                self.numeric(v),
                match self.body.values[v.index()] {
                    Ty::Ptr(pt) => match self.module.pointees[pt.index()] {
                        Pointee::Storage(_) => match info.ty {
                            PlaceTy::Declared(t) if info.steps.len == 0 => self.kind_of(t),
                            _ => At::Other,
                        },
                        _ => self.pointee_kind(pt),
                    },
                    _ => At::Other,
                },
            ),
            AddressBase::Address(a) => (self.address(a), self.kind_at(a)),
        };
        if self.null_guard.base(address) {
            self.null_check(&p);
        }
        let in_place = self.facts && self.fixed_projection(address);
        let mut carrier_cap: Option<Value> = None;
        for step in info.steps.get(&self.body.pools.steps).unwrap() {
            match *step {
                Step::Deref => {
                    let uw = self.unwrap_at(at);
                    if let At::Carrier(ft) = uw {
                        let data = self.load(&Type::Ptr, &p, 1);
                        if matches!(*ft, FieldTy::Columns(_) | FieldTy::Map(..)) {
                            let cap_at = self.offset(&p, 16);
                            carrier_cap = Some(self.load(&Type::I64, &cap_at, 1));
                        } else {
                            carrier_cap = None;
                        }
                        p = data;
                        at = At::Storage(ft);
                    } else {
                        carrier_cap = None;
                        p = self.load(&Type::Ptr, &p, 1);
                        self.null_check(&p);
                        at = match uw {
                            At::Pointer(t) => At::Declared(t),
                            At::Box(t) => self.kind_of(t),
                            At::Counted(t) => {
                                p = self.offset(&p, 8);
                                self.kind_of(t)
                            }
                            At::PtrVal(pt) => self.pointee_kind(pt),
                            _ => At::Other,
                        };
                    }
                }
                Step::Seq(w) => {
                    // The typed carrier owns data, length and capacity at
                    // fixed offsets inside its 24-byte representation.
                    p = self.offset_with_bounds(&p, w.offset(), in_place);
                    at = At::Other;
                }
                Step::Byte(v) => {
                    let offset = self.numeric(v);
                    p = self.offset_by(&p, &offset);
                    at = self.place_kind(info.ty);
                }
                Step::Index(v) => {
                    let (stride, next_at) = match &at {
                        At::Array(e, _) => (
                            field_size(&self.module.types, self.recipes, e).0,
                            self.field_kind(e),
                        ),
                        At::Storage(ft) => match &**ft {
                            FieldTy::Seq(e) => (
                                field_size(&self.module.types, self.recipes, e).0,
                                self.field_kind(e),
                            ),
                            _ => (self.place_layout(info.ty).0, self.place_kind(info.ty)),
                        },
                        At::StorageRegion(ft, region) => {
                            let regions = hirsel_core_layout::storage::regions(
                                hirsel_core_layout::PhysicalLayout::Native64,
                                &self.module.types,
                                self.recipes,
                                ft,
                            )
                            .expect("carrier regions");
                            let stride = regions[*region as usize].stride;
                            let next = match &**ft {
                                FieldTy::Columns(row) => {
                                    let cols = hirsel_core_layout::columns(&self.module.types, row);
                                    self.field_kind(cols[*region as usize])
                                }
                                FieldTy::Map(k, v) if *region == 0 => {
                                    At::MapEntry(k.clone(), v.clone())
                                }
                                FieldTy::Map(..) => At::Other,
                                _ => self.place_kind(info.ty),
                            };
                            (stride, next)
                        }
                        _ => (self.place_layout(info.ty).0, self.place_kind(info.ty)),
                    };
                    let i = self.index_word(v);
                    p = self.gep(&Type::bytes(stride), &p, &i, false);
                    at = next_at;
                }
                Step::Element(v) => {
                    let At::Array(e, n) = at else {
                        panic!("producer array projection")
                    };
                    let i = self.numeric(v);
                    let outside = self.cmp(Predicate::Uge, &ty(self.vty(v)), &i, &int(n));
                    self.fail_if(&outside, fail, 1)?;
                    let i = self.widen_index(v, i);
                    let stride = field_size(&self.module.types, self.recipes, &e).0;
                    // The successful bounds check proves i < the array extent.
                    // A zero-sized array need not have an allocated object.
                    p = self.gep(&Type::bytes(stride), &p, &i, in_place && stride != 0);
                    at = self.field_kind(&e);
                }
                Step::Field(field) => match at {
                    At::Storage(ft) => {
                        let cap = carrier_cap
                            .clone()
                            .expect("multi-region storage deref loads cap");
                        let regions = hirsel_core_layout::storage::regions(
                            hirsel_core_layout::PhysicalLayout::Native64,
                            &self.module.types,
                            self.recipes,
                            &ft,
                        )
                        .expect("carrier regions");
                        if field != 0 {
                            let off = regions[field as usize]
                                .lower_offset(&mut super::build::Steps(self), &cap);
                            p = self.offset_by(&p, &off);
                        }
                        at = At::StorageRegion(ft, field);
                    }
                    At::MapEntry(k, v) => {
                        let me =
                            hirsel_core_layout::map_entry(&self.module.types, self.recipes, &k, &v);
                        match field {
                            0 => {
                                p = self.offset_with_bounds(&p, me.meta, in_place);
                                at = At::Other;
                            }
                            1 => {
                                p = self.offset_with_bounds(&p, me.key, in_place);
                                at = self.field_kind(&k);
                            }
                            2 => {
                                p = self.offset_with_bounds(&p, me.value, in_place);
                                at = self.field_kind(&v);
                            }
                            _ => panic!("map entry field"),
                        }
                    }
                    At::Node(t) => match field {
                        0 => at = At::Other,
                        1 => {
                            p = self.offset_with_bounds(&p, 8, in_place);
                            at = self.kind_of(t);
                        }
                        _ => panic!("counted node field"),
                    },
                    At::Env(t) => match field {
                        1 => {
                            p = self.offset_with_bounds(&p, 8, in_place);
                            at = At::Declared(t);
                        }
                        _ => panic!("env payload field"),
                    },
                    At::Words => {
                        p = self.offset_with_bounds(&p, u64::from(field) * 8, in_place);
                        at = At::Other;
                    }
                    At::Declared(t) => {
                        let offset = self.fixed(t).offsets[0][field as usize];
                        p = self.offset_with_bounds(&p, offset, in_place);
                        at = self.field_kind(
                            &self.module.types[t.index()].fields(None).unwrap()[field as usize].ty,
                        );
                    }
                    _ => panic!("producer declared projection"),
                },
                Step::CaseField { case, field } => {
                    let At::Declared(t) = at else {
                        panic!("producer declared projection")
                    };
                    let offset = self.fixed(t).offsets[case as usize][field as usize];
                    // The fixed recipe places this field within the typed value;
                    // the producer has selected the case before projecting it.
                    p = self.offset_with_bounds(&p, offset, in_place);
                    at = self.field_kind(
                        &self.module.types[t.index()].fields(Some(case)).unwrap()[field as usize]
                            .ty,
                    );
                }
            }
        }
        self.save_projection(address, &p);
        Ok(())
    }
    fn save_projection(&mut self, address: AddressId, pointer: &Value) {
        let local = Local::Address(address.index());
        if self
            .address_slots
            .get(address.index())
            .copied()
            .unwrap_or(true)
        {
            self.store(&Type::Ptr, pointer, &local.into(), 0);
        } else {
            self.copy(local, &Type::Ptr, pointer);
        }
    }
    fn index_word(&mut self, v: ValueId) -> Value {
        let i = self.numeric(v);
        self.widen_index(v, i)
    }
    fn widen_index(&mut self, v: ValueId, i: Value) -> Value {
        if size(self.vty(v)) < 8 {
            self.zext(&ty(self.vty(v)), &i, &Type::I64)
        } else {
            i
        }
    }
    /// Admit and allocate one block, returning null and room on refusal. The
    /// caller applies the grant status before continuing the source instruction.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn allocate_raw(
        &mut self,
        kind: &AllocKind,
        place: &Payer,
        charge: &Value,
        size: &Value,
        align: u64,
        overflow: Option<ValueId>,
    ) -> (Value, Value) {
        // The prefix follows the block's cleanup class (crate docs,
        // "Cleanup classes"): terminal blocks carry only the payer word.
        let native_kind = match kind.cleanup(&self.module.types, self.recipes) {
            Some(hirsel_core_layout::Cleanup::Terminal | hirsel_core_layout::Cleanup::Fixed) => {
                memory_layout::NATIVE_PLAIN
            }
            _ => memory_layout::NATIVE_GRAPH,
        };
        // A fixed block's uncharged spare frame words follow its value.
        let spares = match kind {
            AllocKind::Own { edge } => {
                hirsel_core_layout::spare_words(&self.module.types, self.recipes, edge)
            }
            AllocKind::Environment { ty } => {
                hirsel_core_layout::frames(&self.module.types, self.recipes, *ty).spares
            }
            _ => 0,
        };
        let padded;
        let size = if spares == 0 {
            size
        } else {
            let up = self.bin(Binary::Add, &Type::I64, size, &int(7));
            let up = self.bin(Binary::And, &Type::I64, &up, &int(!7u64));
            padded = self.bin(Binary::Add, &Type::I64, &up, &int(8 * spares));
            &padded
        };
        let resource = kind.resource_allocator(&self.module.types);
        let fast = self.fast_allocate(
            resource.is_some(),
            native_kind,
            place,
            charge,
            size,
            align,
            overflow,
        );
        if let Some(fast) = fast {
            return fast;
        }
        let (name, mut args) = match (resource, place) {
            (Some((allocator, grant)), _) => {
                let without_grant = self.bin(Binary::Sub, &Type::I64, charge, &int(grant));
                let storage = self.bin(Binary::Sub, &Type::I64, &without_grant, &int(32));
                (
                    allocator,
                    vec![
                        ptr(CONTEXT),
                        word(size.clone()),
                        word(int(align)),
                        word(storage),
                        word(int(grant)),
                    ],
                )
            }
            (_, Payer::Region(r)) => (
                hirsel_core_region_slot_alloc,
                vec![
                    ptr(CONTEXT),
                    ptr(r.clone()),
                    word(size.clone()),
                    word(int(align)),
                    word(charge.clone()),
                ],
            ),
            (_, Payer::Current) => (
                hirsel_core_alloc,
                vec![
                    ptr(CONTEXT),
                    ptr(Value::Null),
                    word(size.clone()),
                    word(int(align)),
                    word(charge.clone()),
                ],
            ),
        };
        if resource.is_none() {
            let overflow = overflow.map_or(FALSE, |v| {
                let value = self.numeric(v);
                self.cmp(Predicate::Ne, &Type::I8, &value, &int(0))
            });
            args.push(zeroext(Type::I1, overflow));
        }
        if resource.is_none() && !matches!(place, Payer::Region(_)) {
            args.push(zeroext(Type::I8, int(native_kind)));
        }
        self.allocation(name, &args)
    }
    pub(super) fn step(&mut self, fail: Option<BlockId>) {
        if self.unchecked_steps {
            self.step_paid(&int(1));
            return;
        }
        let counter = self.step_counter();
        let before = self.load_steps(&counter);
        let after = self.bin(Binary::Sub, &Type::I64, &before, &int(1));
        self.store_steps(&after, &counter);
        let positive = self.cmp(Predicate::Sgt, &Type::I64, &after, &int(0));
        let n = self.counter();
        let ready = Label::new("step_ready", n);
        let slow = Label::new("step_out", n);
        self.likely(&positive, ready, slow);
        self.block(slow);
        let site = self.site_word();
        let status = self.runtime_bool(
            hirsel_core_step_out,
            &[ptr(CONTEXT), word(site)],
            &CallAttrs {
                cold: true,
                ..CallAttrs::default()
            },
        );
        let failed = self.cmp(Predicate::Ne, &Type::I8, &status, &int(0));
        self.branch_failure(&failed, fail, None);
        self.br(ready);
        self.block(ready);
    }

    pub(super) fn storage(&mut self, inst: &Inst, index: usize) -> Result<()> {
        match *inst {
            Inst::Alloc {
                result,
                available,
                region_entry,
                ref kind,
                place,
                charge,
                overflow,
                size: extent,
                align,
            } => {
                let payer = match place {
                    AllocPlace::ConstantCharge => {
                        self.put(result, &self.literal(result, CONSTANT_CHARGE_SKIPPED));
                        self.put(available, &int(1));
                        return Ok(());
                    }
                    AllocPlace::Region(r) => Payer::Region(self.numeric(r)),
                    _ => Payer::Current,
                };
                let (charge, size) = (self.numeric(charge), self.alloc_bytes(kind, extent));
                let (block, room) = if let AllocPlace::LentFrame(frame) = place {
                    let frame = self.address(frame);
                    let overflow = overflow.map_or(FALSE, |v| {
                        let flag = self.numeric(v);
                        self.cmp(Predicate::Ne, &Type::I8, &flag, &int(0))
                    });
                    let admitted = self.allocation_cold(
                        hirsel_core_admit_lent_frame,
                        &[
                            ptr(CONTEXT),
                            ptr(frame),
                            word(size.clone()),
                            word(charge),
                            zeroext(Type::I1, overflow),
                        ],
                    );
                    admitted
                } else if let Some((name, head)) = place.byte_allocator() {
                    let overflow = overflow.map_or(FALSE, |v| {
                        let flag = self.numeric(v);
                        self.cmp(Predicate::Ne, &Type::I8, &flag, &int(0))
                    });
                    let mut args = vec![ptr(CONTEXT)];
                    if let Some(head) = head {
                        args.push(ptr(self.numeric(head)));
                    }
                    args.extend([
                        word(size.clone()),
                        word(charge),
                        zeroext(Type::I1, overflow),
                    ]);
                    self.allocation(name, &args)
                } else {
                    self.allocate_raw(kind, &payer, &charge, &size, align, overflow)
                };
                if let Some(token) = region_entry {
                    let Payer::Region(region) = &payer else {
                        unreachable!("only region payers have region-entry tokens")
                    };
                    let n = self.counter();
                    let refused = Label::new("entry_refused", n);
                    let initialized = Label::new("entry_initialized", n);
                    let join = Label::new("entry_join", n);
                    let success = self.cmp(Predicate::Ne, &Type::Ptr, &block, &Value::Null);
                    self.likely(&success, initialized, refused);
                    self.block(initialized);
                    let backing = self.load(&Type::Ptr, region, 8);
                    let at = self.offset(&backing, super::memory_layout::REGION_ENTRY as u64);
                    let value = self.load(&Type::I64, &at, 8);
                    self.br(join);
                    self.block(refused);
                    self.br(join);
                    self.block(join);
                    let entry = self.emit(Operation::Phi(
                        &Type::I64,
                        &[(value, initialized), (int(0), refused)],
                    ));
                    self.put(token, &entry);
                }
                self.zero_allocated(extent, &block, &size);
                self.put(result, &block);
                self.put(available, &room);
                if let Some(counted) = kind.counted() {
                    let missing = self.cmp(Predicate::Eq, &Type::Ptr, &block, &Value::Null);
                    let n = self.counter();
                    let allocated = Label::new("allocated", n);
                    let counted_label = Label::new("counted", n);
                    self.cond(&missing, allocated, counted_label);
                    self.block(counted_label);
                    if counted == Counted::Arc {
                        self.initialize_arc(&block);
                    } else {
                        self.store(&Type::I64, &int(1), &block, 8);
                    }
                    self.br(allocated);
                    self.block(allocated);
                }
                // Word 0 of an environment names its fixed descriptor.
                if let AllocKind::Environment { ty } = kind {
                    let missing = self.cmp(Predicate::Eq, &Type::Ptr, &block, &Value::Null);
                    let n = self.counter();
                    let allocated = Label::new("environment_allocated", n);
                    let named = Label::new("environment_named", n);
                    self.cond(&missing, allocated, named);
                    self.block(named);
                    self.store(
                        &Type::Ptr,
                        &Value::global(format!("core_fixed_env_{}", ty.0)),
                        &block,
                        8,
                    );
                    self.br(allocated);
                    self.block(allocated);
                }
            }
            // Full-new admission and install-before-refund are unchanged.
            // Growth may reuse ordinary local backing under the shared policy;
            // every other buffer takes the original allocate/copy/free path.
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
                let (block, room) =
                    self.grow_carrier(carrier, charge, overflow, align, capacity, moved, refund);
                self.put(result, &block);
                self.put(available, &room);
            }
            Inst::Pointer { result, address } => {
                let p = self.address(address);
                self.put(result, &p);
            }
            Inst::Trim {
                region,
                entry,
                previous,
                charge,
                ..
            } => {
                let slot = self.numeric(region);
                let region = self.load(&Type::Ptr, &slot, 8);
                let entry = self.numeric(entry);
                let previous = self.numeric(previous);
                let charge = self.numeric(charge);
                self.runtime_void(
                    hirsel_core_region_lower_charge,
                    &[ptr(region), word(entry), word(previous), word(charge)],
                );
            }
            Inst::Free { block, charge } => {
                let p = self.numeric(block);
                let n = self.numeric(charge);
                self.free_block(&p, &n);
            }
            Inst::PromoteFrame { carrier } => {
                if let Some(FieldTy::Seq(elem)) = hirsel_core_ir::sequence_edge(
                    &self.module.types,
                    self.body.addresses[carrier.index()].ty,
                ) {
                    let stride =
                        hirsel_core_layout::field_size(&self.module.types, self.recipes, elem).0;
                    let at = self.address(carrier);
                    let data = self.load_native(&at, 0, Type::Ptr);
                    let len = self.load_native(&at, 8, Type::I64);
                    let cap = self.load_native(&at, 16, Type::I64);
                    let promoted = self.intrinsic(
                        hirsel_core_promote_frame_list.name(),
                        Type::Ptr,
                        &[
                            ptr(CONTEXT),
                            ptr(data),
                            word(cap),
                            word(len),
                            word(int(stride)),
                        ],
                    );
                    self.store_native(&at, 0, Type::Ptr, &promoted);
                }
            }
            Inst::FrameAdmit { .. } | Inst::FrameActive { .. } | Inst::FrameRefund { .. } => {
                self.frame(inst);
            }
            Inst::Copy { to, from, len, .. } => self.copy_places(to, from, len),
            // No alias scopes: the two places may be the same storage.
            Inst::Move { to, from, len } => {
                let to_ty = self.body.addresses[to.index()].ty;
                let (to, from) = (self.address(to), self.address(from));
                let n = self.copy_byte_count(to_ty, len);
                self.intrinsic_void(
                    "llvm.memmove.p0.p0.i64",
                    &[ptr(to), ptr(from), word(n), arg(Type::I1, FALSE)],
                );
            }
            Inst::LimitEnter {
                admitted,
                available,
                bytes,
            } => {
                let n = self.numeric(bytes);
                let (yes, room) = if self.contain.entered.contains_key(&index) {
                    let (made, room) = self.entered_by_first();
                    (self.made(Predicate::Eq, &made, 2), room)
                } else if let Some(enter) = self.contain.enters.get(&index).copied() {
                    let steps = self.contain_operand(enter.operand);
                    let (made, room) = self.contain_enter(0, &n, &steps, enter.second);
                    (self.made(Predicate::Ne, &made, 0), room)
                } else if self.empty_bounds.contains(index) {
                    self.empty_bound(&n)
                } else {
                    self.limit_enter_fast(&n)
                };
                self.put(admitted, &yes);
                self.put(available, &room);
            }
            Inst::Step { fail } => self.step(fail),
            Inst::StackCheck { fail } => self.stack_check(fail),
            Inst::LimitExit if self.empty_bounds.contains(index) => self.empty_exit(),
            Inst::LimitExit => self.leave(hirsel_core_limit_exit),
            Inst::RegionOpen { result } => {
                let slot = self.temp(Type::Ptr);
                self.store(&Type::Ptr, &Value::Null, &slot, 8);
                self.put(result, &slot);
            }
            Inst::RegionClose { region } => {
                let slot = self.numeric(region);
                let backing = self.load(&Type::Ptr, &slot, 8);
                let n = self.counter();
                let close = Label::new("region_close", n);
                let done = Label::new("region_closed", n);
                let open = self.cmp(Predicate::Ne, &Type::Ptr, &backing, &Value::Null);
                self.cond(&open, close, done);
                self.block(close);
                self.runtime_void(hirsel_core_region_close, &[ptr(backing)]);
                self.br(done);
                self.block(done);
            }
            Inst::Case { result, address } => {
                let p = self.address(address);
                let PlaceTy::Declared(t) = self.body.addresses[address.index()].ty else {
                    unreachable!("Case reads a declared variant")
                };
                let tag = self.fixed(t).tag.unwrap();
                let x = self.case_value(&tag, &p);
                self.put(result, &x);
            }
            Inst::SetCase { address, case } => {
                let p = self.address(address);
                let PlaceTy::Declared(t) = self.body.addresses[address.index()].ty else {
                    unreachable!("SetCase writes a declared variant")
                };
                let tag = self.fixed(t).tag.unwrap();
                self.set_case(&tag, case, &p);
            }
            Inst::Drop { address, ty, fail } => {
                let p = self.address(address);
                // Without a finalizer, a scalar sequence at zero capacity has
                // empty cleanup. Read capacity here to preserve the carrier role.
                let scopes = self.aliases.as_ref().and_then(|a| a.carrier(address));
                let guard = match scopes {
                    Some(scopes)
                        if hirsel_core_ir::roles::carrier(self.module, ty)
                            && self.module.types[ty.index()].finalizer.is_none() =>
                    {
                        let n = self.counter();
                        let at = self.offset(&p, 16);
                        let memory = Memory {
                            scopes: Some(scopes),
                            ..Memory::aligned(1)
                        };
                        let capacity = self.load_with(&Type::I64, &at, &memory);
                        let needs_drop = self.cmp(Predicate::Ne, &Type::I64, &capacity, &int(0));
                        let drop = Label::new("carrier_drop", n);
                        let done = Label::new("carrier_done", n);
                        self.cond(&needs_drop, drop, done);
                        self.block(drop);
                        Some(done)
                    }
                    _ => None,
                };
                let site = self.site_word();
                // Only the named String append body needs its empty scalar
                // temporaries exposed before the ordinary inliner sees it.
                let always_inline = self.append_fast
                    && hirsel_core_ir::roles::carrier(self.module, ty)
                    && self.module.types[ty.index()].finalizer.is_none();
                let failed = self.call(
                    &super::cleanup::drop_signature(),
                    &Value::global(format!("core_drop_{}", ty.0)),
                    &[p, site],
                    &CallAttrs {
                        inline: if always_inline {
                            Inline::Always
                        } else {
                            Inline::Default
                        },
                        ..CallAttrs::default()
                    },
                );
                if !self.failures.drop_is_mechanical(ty) {
                    let failed = self.cmp(Predicate::Ne, &Type::I8, &failed, &int(0));
                    self.branch_failure(&failed, fail, None);
                }
                if let Some(done) = guard {
                    self.br(done);
                    self.block(done);
                }
            }
            Inst::Share { to, node, kind } => {
                let p = self.numeric(node);
                self.share_node(&p, kind == Counted::Arc);
                self.put(to, &p);
            }
            Inst::TryUnwrap { result, node, kind } => {
                let p = self.numeric(node);
                let yes = self.unique_node(&p, kind == Counted::Arc);
                let yes = self.zext(&Type::I1, &yes, &Type::I8);
                self.put(result, &yes);
            }
            Inst::Release { node, kind, ty } => {
                let p = self.numeric(node);
                self.release_node(&p, TypeRef(ty.0), kind == Counted::Arc)?;
            }
            Inst::SeqPush { .. }
            | Inst::SeqPop { .. }
            | Inst::SeqTruncate { .. }
            | Inst::Exchange { .. } => self.closed(inst),
            _ => return Err(Error::Unsupported("task operations".into())),
        }
        Ok(())
    }
}
