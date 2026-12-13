//! Conservative code-word provenance, independent of capture values. A code
//! word is the target pointer width at a known offset of a slot or of a frozen
//! parameter's place: a callable's carrier, or a callable field of a record.
//! Joining every write that touches a word keeps loop-local environments
//! dynamic without guessing a callable after reassignment. A slot any
//! instruction uses in a way not followed here (lent mutably, written at an
//! unknown offset, moved, grown, its pointer stored, passed on an edge or
//! returned) is never bound.
use hirsel_core_ir::*;
use hirsel_core_layout::{FieldTy, Layout, PhysicalLayout, RecipeRow, Repr, Row, TypeRef};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Origin {
    Function(FuncId),
    Parameter(u32, u64),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum ValueOrigin {
    Function(FuncId),
    Parameter(u32, u64),
    MutParam(u32, u64),
    Null,
    Absent,
    CallResult(CallId, usize),
    DestWord(CallId, u64),
    MutOut(CallId, usize, u64),
    Local(ValueId),
    Place(SlotId, u64),
    Cell(SlotId, u64),
    Load(ValueId, u64),
    AddressParameter(u32, u64),
    ReadAddressParameter(u32),
    Contents(SlotId),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Root {
    Slot(SlotId),
    Parameter(u32),
    MutParam(u32),
    Dest,
    Raw(ValueId),
}
#[derive(Clone, Copy, Debug)]
struct Location {
    root: Root,
    offset: Option<u64>,
    case_field: bool,
}
#[derive(Clone, Copy)]
enum Source {
    Value(ValueId),
    Copy(AddressId),
    Null,
    Opaque,
    DestCall(CallId),
    MutCall(CallId, usize),
}
#[derive(Clone, Copy)]
struct Write {
    start: u64,
    len: u64,
    source: Source,
}
#[derive(Clone, Copy)]
enum Def {
    Unknown,
    Const(u64),
    Function(FuncId),
    Pointer(AddressId),
    Read(AddressId),
    CallResult(CallId, usize),
}

mod resolve;
mod words;
use resolve::{declared, exact_place_origin, place_origin, width};
pub(crate) use words::{call_words, code_words, takes_code};

pub(super) fn frozen_parameters(
    signature: &Signature,
    body: &Body,
) -> Vec<(ValueId, u32, Option<TypeId>)> {
    let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
    let dest = usize::from(signature.dest.is_some());
    entry
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| {
            let place = i.checked_sub(dest).and_then(|i| signature.params.get(i));
            match place {
                Some(Param::Address {
                    place,
                    loan: Loan::View | Loan::Take,
                }) => Some((
                    v,
                    i as u32,
                    match place {
                        PlaceTy::Declared(t) => Some(*t),
                        PlaceTy::Value(_) => None,
                    },
                )),
                _ => None,
            }
        })
        .collect()
}

fn mut_parameters(signature: &Signature, body: &Body) -> Vec<(ValueId, u32, Option<TypeId>)> {
    let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
    let dest = usize::from(signature.dest.is_some());
    entry
        .iter()
        .enumerate()
        .filter_map(|(i, &v)| {
            let place = i.checked_sub(dest).and_then(|i| signature.params.get(i));
            match place {
                Some(Param::Address {
                    place,
                    loan: Loan::Mut,
                }) => Some((
                    v,
                    i as u32,
                    match place {
                        PlaceTy::Declared(t) => Some(*t),
                        PlaceTy::Value(_) => None,
                    },
                )),
                _ => None,
            }
        })
        .collect()
}

pub(crate) struct Origins<'a> {
    body: &'a Body,
    physical: PhysicalLayout,
    aliases: bool,
    effects: BTreeSet<ValueOrigin>,
    contents: Vec<(SlotId, ValueOrigin)>,
    cases: BTreeMap<Root, BTreeSet<(u64, TypeId, u32)>>,
    environments: Vec<(FuncId, Option<ValueOrigin>)>,
    shapes: &'a [Row],
    pointees: &'a [Pointee],
    recipes: &'a [RecipeRow],
    defs: Vec<Def>,
    callables: BTreeMap<ValueId, u32>,
    frozen: BTreeMap<ValueId, (u32, Option<TypeId>)>,
    mut_params: BTreeMap<ValueId, (u32, Option<TypeId>)>,
    dest_param: Option<(ValueId, TypeId)>,
    addresses: Vec<Option<Location>>,
    projections: Vec<Option<FieldTy>>,
    writes: BTreeMap<Root, Vec<Write>>,
    escaped: BTreeSet<Root>,
    used: BTreeSet<u32>,
    cells: BTreeMap<(Root, u64), Option<Origin>>,
    visiting: BTreeSet<(Root, u64)>,
}
impl<'a> Origins<'a> {
    pub(super) fn new(
        module: &'a Module,
        recipes: &'a [RecipeRow],
        signature: &Signature,
        body: &'a Body,
    ) -> Self {
        Self::for_layout(
            module,
            recipes,
            signature,
            body,
            PhysicalLayout::Native64,
            false,
        )
    }

    pub(crate) fn for_compute(
        module: &'a Module,
        recipes: &'a [RecipeRow],
        signature: &Signature,
        body: &'a Body,
        physical: PhysicalLayout,
    ) -> Self {
        Self::for_layout(module, recipes, signature, body, physical, true)
    }

    fn for_layout(
        module: &'a Module,
        recipes: &'a [RecipeRow],
        signature: &Signature,
        body: &'a Body,
        physical: PhysicalLayout,
        aliases: bool,
    ) -> Self {
        let mut defs = vec![Def::Unknown; body.values.len()];
        for inst in &body.insts {
            match *inst {
                Inst::Const { result, bits } => defs[result.index()] = Def::Const(bits),
                Inst::LayoutConst {
                    result,
                    query: ref query @ (LayoutQuery::HeldSize(_) | LayoutQuery::FieldSize(_)),
                } if recipes.len() == module.types.len() => {
                    defs[result.index()] =
                        Def::Const(query.physical(physical, &module.types, recipes))
                }
                Inst::FunctionRef { result, function } => {
                    defs[result.index()] = Def::Function(function)
                }
                Inst::Pointer { result, address } => defs[result.index()] = Def::Pointer(address),
                Inst::Read {
                    result, address, ..
                } => defs[result.index()] = Def::Read(address),
                Inst::Call { call } => {
                    let c = &body.calls[call.index()];
                    if matches!(
                        c.callee,
                        Callee::Direct(_) | Callee::Indirect(_) | Callee::Closure(_)
                    ) {
                        for (k, &res) in c
                            .results
                            .get(&body.pools.values)
                            .unwrap()
                            .iter()
                            .enumerate()
                        {
                            defs[res.index()] = Def::CallResult(call, k);
                        }
                    }
                }
                _ => {}
            }
        }
        let entry = body.blocks[0].params.get(&body.pools.values).unwrap();
        let callables = body
            .callable_parameters
            .iter()
            .map(|v| (*v, entry.iter().position(|p| p == v).unwrap() as u32))
            .collect();
        let frozen = frozen_parameters(signature, body)
            .into_iter()
            .map(|(v, p, t)| (v, (p, t)))
            .collect();
        let mut_params = if aliases {
            mut_parameters(signature, body)
                .into_iter()
                .map(|(v, p, t)| (v, (p, t)))
                .collect()
        } else {
            BTreeMap::new()
        };
        let dest_param = signature
            .dest
            .and_then(|ty| entry.first().copied().map(|v| (v, ty)));
        let mut s = Self {
            body,
            physical,
            aliases,
            effects: BTreeSet::new(),
            contents: vec![],
            cases: BTreeMap::new(),
            environments: vec![],
            shapes: &module.types,
            pointees: &module.pointees,
            recipes,
            defs,
            callables,
            frozen,
            mut_params,
            dest_param,
            addresses: vec![None; body.addresses.len()],
            projections: vec![None; body.addresses.len()],
            writes: BTreeMap::new(),
            escaped: BTreeSet::new(),
            used: BTreeSet::new(),
            cells: BTreeMap::new(),
            visiting: BTreeSet::new(),
        };
        let mut visiting = vec![false; body.addresses.len()];
        for i in 0..body.addresses.len() {
            s.address(AddressId(i as u32), &mut visiting);
        }
        let values = body.values.len();
        for inst in &body.insts {
            // The operands this instruction's own rule accounts for; any other
            // operand naming a slot's place lets the slot escape.
            let mut followed = BTreeSet::new();
            match *inst {
                Inst::Pointer { result, address } if aliases => {
                    let loc = s.addresses[address.index()];
                    if loc.and_then(exact_place_origin).is_none() {
                        s.escape(result.index());
                    }
                    followed.extend(extent::operands(body, inst).0);
                }
                Inst::Address { .. }
                | Inst::Pointer { .. }
                | Inst::Read { .. }
                | Inst::Case { .. } => {
                    followed.extend(extent::operands(body, inst).0);
                }
                Inst::SetCase { address, case } => {
                    followed.insert(values + address.index());
                    if aliases
                        && let PlaceTy::Declared(t) = body.addresses[address.index()].ty
                        && let Some(Location {
                            root,
                            offset: Some(off),
                            ..
                        }) = s.addresses[address.index()]
                    {
                        s.cases.entry(root).or_default().insert((off, t, case));
                    }
                    if let PlaceTy::Declared(t) = body.addresses[address.index()].ty
                        && let Some(Layout::Fixed(layout)) =
                            recipes.get(t.index()).map(|r| &r.layout)
                        && let Some(tag) = layout.tag
                        && let Some(word) = hirsel_core_layout::case_word(&tag, case)
                    {
                        let src = if word == 0 {
                            Source::Null
                        } else {
                            Source::Opaque
                        };
                        s.write_at(address, tag.offset, Some(tag.width), src);
                    }
                }
                Inst::Store { address, value } => {
                    followed.insert(values + address.index());
                    if let Some(&p) = s.callables.get(&value) {
                        s.used.insert(p);
                    }
                    let len = width(body.values[value.index()], physical);
                    s.write(address, Some(len), Source::Value(value));
                    if aliases {
                        match s.addresses[address.index()] {
                            Some(Location {
                                root: Root::Slot(slot),
                                offset: Some(_),
                                ..
                            }) => {
                                if matches!(body.values[value.index()], Ty::Ptr(_)) {
                                    s.contents.push((slot, ValueOrigin::Local(value)));
                                    followed.insert(value.index());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Inst::Closure { to, code, env } => {
                    followed.insert(values + to.index());
                    if let Some(&p) = s.callables.get(&code) {
                        s.used.insert(p);
                    }
                    if let Some(&p) = s.callables.get(&env) {
                        s.used.insert(p);
                    }
                    let ptr_bytes = physical.pointer_bytes();
                    s.write_at(to, 0, Some(ptr_bytes), Source::Value(code));
                    s.write_at(to, ptr_bytes, Some(ptr_bytes), Source::Value(env));
                    if aliases
                        && let Some(Location {
                            root: Root::Slot(slot),
                            offset: Some(_),
                            ..
                        }) = s.addresses[to.index()]
                    {
                        s.contents.push((slot, ValueOrigin::Local(code)));
                        s.contents.push((slot, ValueOrigin::Local(env)));
                        followed.insert(code.index());
                        followed.insert(env.index());
                    }
                }
                Inst::Copy { to, from, len, .. } | Inst::Move { to, from, len } => {
                    followed.extend([values + to.index(), values + from.index()]);
                    let place_len = |p: PlaceTy| match p {
                        PlaceTy::Declared(t) => {
                            recipes.get(t.index()).and_then(|r| match &r.layout {
                                Layout::Fixed(layout) => Some(layout.size),
                                _ => None,
                            })
                        }
                        PlaceTy::Value(t) => Some(width(t, physical)),
                    };
                    let len = match len {
                        CopyLen::Whole => place_len(body.addresses[to.index()].ty),
                        CopyLen::Elements(n) => s
                            .constant(n)
                            .and_then(|k| place_len(body.addresses[to.index()].ty).map(|e| k * e)),
                        CopyLen::Bytes(bytes) => s.constant(bytes),
                    };
                    if len != Some(0) {
                        s.write(to, len, Source::Copy(from));
                        if aliases {
                            let source = s.addresses[from.index()].and_then(|loc| match loc.root {
                                Root::Slot(slot) => Some(ValueOrigin::Contents(slot)),
                                Root::Parameter(p) | Root::MutParam(p) => {
                                    Some(ValueOrigin::ReadAddressParameter(p))
                                }
                                _ => place_origin(loc),
                            });
                            match s.addresses[to.index()] {
                                Some(Location {
                                    root: Root::Slot(slot),
                                    offset: Some(_),
                                    ..
                                }) => {
                                    if let Some(source) = source {
                                        s.contents.push((slot, source));
                                    }
                                }
                                destination => {
                                    if !matches!(
                                        destination,
                                        Some(Location {
                                            root: Root::Dest | Root::MutParam(_),
                                            offset: Some(_),
                                            ..
                                        })
                                    ) {
                                        s.escape(values + to.index());
                                    }
                                    s.effects.extend(source);
                                }
                            }
                        }
                    }
                    if let Some(Location {
                        root: Root::Parameter(p),
                        ..
                    }) = s.addresses[from.index()]
                    {
                        s.used.insert(p);
                    }
                }
                Inst::Call { call } => {
                    let c = &body.calls[call.index()];
                    let is_user_call = matches!(
                        c.callee,
                        Callee::Direct(_) | Callee::Indirect(_) | Callee::Closure(_)
                    );
                    let env_shift = usize::from(matches!(c.callee, Callee::Closure(_)));
                    if aliases && let Callee::Indirect(value) = c.callee {
                        // This use consumes a proved code pointer, with no
                        // way to publish it as an address to mutable data.
                        followed.insert(value.index());
                    }
                    if let Callee::Closure(addr) = c.callee {
                        followed.insert(values + addr.index());
                        if let Some(Location {
                            root: Root::Parameter(p),
                            ..
                        }) = s.addresses[addr.index()]
                        {
                            s.used.insert(p);
                        }
                    }
                    let sig = &module.signatures[c.signature.index()];
                    let dest = usize::from(sig.dest.is_some());
                    for (i, arg) in c.args.get(&body.pools.args).unwrap().iter().enumerate() {
                        let loc = match *arg {
                            Arg::Address(a) => s.addresses[a.index()],
                            Arg::Value(v) => s.pointer(v),
                        };
                        if let Some(Location {
                            root: Root::Parameter(p),
                            ..
                        }) = loc
                        {
                            s.used.insert(p);
                        }
                        if let Arg::Value(v) = *arg
                            && let Some(&p) = s.callables.get(&v)
                        {
                            s.used.insert(p);
                        }
                        if i == 0
                            && let Some(dest_ty) = sig.dest
                            && is_user_call
                            && let Some(Layout::Fixed(layout)) =
                                recipes.get(dest_ty.index()).map(|r| &r.layout)
                        {
                            followed.insert(match *arg {
                                Arg::Address(a) => values + a.index(),
                                Arg::Value(v) => v.index(),
                            });
                            if let Some(loc) = loc {
                                s.write_loc(loc, Some(layout.size), Source::DestCall(call));
                            }
                            continue;
                        }
                        let param_idx = i.checked_sub(dest).map(|k| k + env_shift);
                        if aliases
                            && is_user_call
                            && let Some(Param::Address {
                                place,
                                loan: Loan::Mut,
                            }) = param_idx.and_then(|k| sig.params.get(k))
                        {
                            let mut_len = match *place {
                                PlaceTy::Declared(t) => {
                                    recipes.get(t.index()).and_then(|r| match &r.layout {
                                        Layout::Fixed(layout) => Some(layout.size),
                                        _ => None,
                                    })
                                }
                                PlaceTy::Value(t) => Some(width(t, physical)),
                            };
                            if let Some(len) = mut_len {
                                followed.insert(match *arg {
                                    Arg::Address(a) => values + a.index(),
                                    Arg::Value(v) => v.index(),
                                });
                                if let Some(loc) = loc {
                                    s.write_loc(
                                        loc,
                                        Some(len),
                                        Source::MutCall(call, i + env_shift),
                                    );
                                }
                                continue;
                            }
                        }
                        let frozen = matches!(
                            param_idx.and_then(|k| sig.params.get(k)),
                            Some(Param::Address {
                                loan: Loan::View | Loan::Take,
                                ..
                            })
                        );
                        let pointer_arg = aliases
                            && is_user_call
                            && matches!(
                                param_idx.and_then(|k| sig.params.get(k)),
                                Some(Param::Own(_) | Param::Borrow { .. })
                            );
                        if (frozen && (!aliases || is_user_call)) || pointer_arg {
                            followed.insert(match *arg {
                                Arg::Address(a) => values + a.index(),
                                Arg::Value(v) => v.index(),
                            });
                        }
                    }
                }
                _ => {}
            }
            for name in extent::operands(body, inst).0 {
                if aliases && let Some(Def::Function(function)) = s.defs.get(name).copied() {
                    let environment = match *inst {
                        Inst::Store { address, value } if value.index() == name => {
                            s.addresses[address.index()].and_then(|loc| {
                                let Root::Slot(slot) = loc.root else {
                                    return None;
                                };
                                let off = loc.offset?.checked_add(physical.pointer_bytes())?;
                                Some(ValueOrigin::Cell(slot, off))
                            })
                        }
                        Inst::Closure { to, code, env } if code.index() == name => s.addresses
                            [to.index()]
                        .and_then(|loc| {
                            if let Root::Slot(slot) = loc.root {
                                let off = loc.offset?.checked_add(physical.pointer_bytes())?;
                                Some(ValueOrigin::Cell(slot, off))
                            } else {
                                s.value_origins(env)
                            }
                        })
                        .or_else(|| s.value_origins(env)),
                        _ => None,
                    };
                    s.environments.push((function, environment));
                }
                if !followed.contains(&name) {
                    s.escape(name);
                }
            }
        }
        for bi in 0..body.blocks.len() {
            for name in extent::terminator_uses(body, bi) {
                if aliases && let Some(Def::Function(function)) = s.defs.get(name).copied() {
                    s.environments.push((function, None));
                }
                s.escape(name);
            }
        }
        s
    }
    fn escape(&mut self, name: usize) {
        let values = self.body.values.len();
        let loc = if name < values {
            self.pointer(ValueId(name as u32))
        } else {
            self.addresses[name - values]
        };
        if self.aliases {
            if let Some(origin) = loc.and_then(place_origin) {
                self.effects.insert(origin);
            } else if name < values && matches!(self.body.values[name], Ty::Ptr(_)) {
                self.effects
                    .insert(ValueOrigin::Local(ValueId(name as u32)));
            }
        }
        if let Some(Location {
            root: root @ (Root::Slot(_) | Root::Dest | Root::MutParam(_)),
            ..
        }) = loc
        {
            self.escaped.insert(root);
        }
    }
    fn write(&mut self, to: AddressId, len: Option<u64>, source: Source) {
        let Some(loc) = self.addresses[to.index()] else {
            return;
        };
        self.write_loc(loc, len, source);
    }
    fn write_at(&mut self, to: AddressId, delta: u64, len: Option<u64>, source: Source) {
        let Some(mut loc) = self.addresses[to.index()] else {
            return;
        };
        loc.offset = loc.offset.and_then(|o| o.checked_add(delta));
        self.write_loc(loc, len, source);
    }
    fn write_loc(&mut self, loc: Location, len: Option<u64>, source: Source) {
        if self.aliases && matches!(loc.root, Root::Raw(_) | Root::Parameter(_)) {
            self.effects.extend(place_origin(loc));
            return;
        }
        match (loc.offset, len) {
            (Some(start), Some(len)) => {
                self.writes
                    .entry(loc.root)
                    .or_default()
                    .push(Write { start, len, source })
            }
            _ => {
                self.escaped.insert(loc.root);
            }
        }
    }
    fn constant(&self, v: ValueId) -> Option<u64> {
        match self.defs[v.index()] {
            Def::Const(n) => Some(n),
            _ => None,
        }
    }
    fn pointer(&self, v: ValueId) -> Option<Location> {
        if let Some(&(p, _)) = self.frozen.get(&v) {
            return Some(Location {
                root: Root::Parameter(p),
                offset: Some(0),
                case_field: false,
            });
        }
        if let Some(&(p, _)) = self.mut_params.get(&v) {
            return Some(Location {
                root: Root::MutParam(p),
                offset: Some(0),
                case_field: false,
            });
        }
        if self.dest_param.is_some_and(|(dv, _)| dv == v) {
            return Some(Location {
                root: Root::Dest,
                offset: Some(0),
                case_field: false,
            });
        }
        match self.defs[v.index()] {
            Def::Pointer(a) => self.addresses[a.index()],
            _ => None,
        }
    }
    fn field(
        &self,
        ty: Option<&FieldTy>,
        case: Option<u32>,
        i: u32,
    ) -> (Option<u64>, Option<FieldTy>) {
        let Some(FieldTy::Inline(t)) = ty else {
            return (None, None);
        };
        let offset = match self.recipes.get(t.index()).map(|r| &r.layout) {
            Some(Layout::Fixed(layout)) => layout
                .offsets
                .get(case.unwrap_or(0) as usize)
                .and_then(|row| row.get(i as usize))
                .copied(),
            _ => None,
        };
        let field = self
            .shapes
            .get(t.index())
            .and_then(|s| s.fields(case))
            .and_then(|f| f.get(i as usize));
        let ty = field.map(|f| f.ty.projection_type(self.shapes).clone());
        (offset.filter(|_| field.is_some()), ty)
    }
    fn element(&self, ty: Option<&FieldTy>, index: ValueId) -> (Option<u64>, Option<FieldTy>) {
        let Some(FieldTy::Array(item, count)) = ty else {
            return (None, None);
        };
        let offset = self.constant(index).filter(|i| i < count).and_then(|i| {
            let stride = self
                .physical
                .held_size(self.shapes, self.recipes, Repr::Own, item)
                .0;
            i.checked_mul(stride)
        });
        (offset, Some(item.projection_type(self.shapes).clone()))
    }
    fn address(&mut self, a: AddressId, visiting: &mut [bool]) -> Option<Location> {
        if let Some(loc) = self.addresses[a.index()] {
            return Some(loc);
        }
        if visiting[a.index()] {
            return None;
        }
        visiting[a.index()] = true;
        let info = &self.body.addresses[a.index()];
        let base = match info.base {
            AddressBase::Slot(s) => Some((
                Location {
                    root: Root::Slot(s),
                    offset: Some(0),
                    case_field: false,
                },
                declared(self.body.slots[s.index()]),
            )),
            AddressBase::Address(b) => self
                .address(b, visiting)
                .map(|l| (l, self.projections[b.index()].clone())),
            AddressBase::Value(v) => match self.defs[v.index()] {
                Def::Pointer(b) => self
                    .address(b, visiting)
                    .map(|l| (l, self.projections[b.index()].clone())),
                _ => self
                    .frozen
                    .get(&v)
                    .map(|&(p, t)| {
                        (
                            Location {
                                root: Root::Parameter(p),
                                offset: Some(0),
                                case_field: false,
                            },
                            t.map(|t| FieldTy::Inline(TypeRef(t.0))),
                        )
                    })
                    .or_else(|| {
                        self.mut_params.get(&v).map(|&(p, t)| {
                            (
                                Location {
                                    root: Root::MutParam(p),
                                    offset: Some(0),
                                    case_field: false,
                                },
                                t.map(|t| FieldTy::Inline(TypeRef(t.0))),
                            )
                        })
                    })
                    .or_else(|| {
                        self.dest_param.filter(|&(dv, _)| dv == v).map(|(_, ty)| {
                            (
                                Location {
                                    root: Root::Dest,
                                    offset: Some(0),
                                    case_field: false,
                                },
                                Some(FieldTy::Inline(TypeRef(ty.0))),
                            )
                        })
                    })
                    .or_else(|| {
                        self.aliases.then(|| {
                            (
                                Location {
                                    root: Root::Raw(v),
                                    offset: Some(0),
                                    case_field: false,
                                },
                                // Every pointer states its pointee, so steps
                                // from a raw base project through that place.
                                if info.steps.get(&self.body.pools.steps).unwrap().is_empty() {
                                    declared(info.ty)
                                } else {
                                    match self.body.values[v.index()] {
                                        Ty::Ptr(p) => match self.pointees[p.index()] {
                                            Pointee::Place(place) => declared(place),
                                            _ => None,
                                        },
                                        _ => None,
                                    }
                                },
                            )
                        })
                    }),
            },
        };
        let mut loc = None;
        if let Some((mut l, mut ty)) = base {
            loc = Some(l);
            for step in info.steps.get(&self.body.pools.steps).unwrap() {
                let (offset, next) = match *step {
                    Step::Byte(v) => (self.constant(v), None),
                    Step::Seq(w) => (Some(w.offset()), None),
                    Step::Field(i) => self.field(ty.as_ref(), None, i),
                    Step::CaseField { case, field } => {
                        l.case_field = true;
                        self.field(ty.as_ref(), Some(case), field)
                    }
                    Step::Element(index) => self.element(ty.as_ref(), index),
                    Step::Deref => {
                        // A dereference obscures the loaded address. The
                        // escape pass invalidates pointers stored behind it.
                        if self.aliases
                            && let Some(origin) = place_origin(l)
                        {
                            self.effects.insert(origin);
                        }
                        loc = None;
                        break;
                    }
                    _ => (None, None),
                };
                l.offset = l.offset.and_then(|n| offset.and_then(|o| n.checked_add(o)));
                if self.aliases
                    && l.offset.is_none()
                    && let Some(origin) = place_origin(l)
                {
                    self.effects.insert(origin);
                }
                ty = next;
                loc = Some(l);
            }
            self.projections[a.index()] = ty.or_else(|| declared(info.ty));
        }
        visiting[a.index()] = false;
        self.addresses[a.index()] = loc;
        loc
    }
}

#[cfg(test)]
mod tests;
