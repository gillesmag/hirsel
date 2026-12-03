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
    /// The code word at this byte offset of the entry parameter's frozen
    /// place, or, at offset zero, the value of an immutable callable
    /// parameter.
    Parameter(u32, u64),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum ValueOrigin {
    Function(FuncId),
    Parameter(u32, u64),
    Null,
    Absent,
    CallResult(CallId, usize),
    DestWord(CallId, u64),
    Local(ValueId),
    Place(SlotId, u64),
    Cell(SlotId, u64),
    Load(ValueId, u64),
    AddressParameter(u32),
    Contents(SlotId),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Root {
    Slot(SlotId),
    Parameter(u32),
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

mod words;
pub(crate) use words::{call_words, code_words, takes_code};

/// The entry parameters whose place no write touches during the call, with
/// the place's declared type: callable carriers and viewed records.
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

pub(crate) struct Origins<'a> {
    body: &'a Body,
    physical: PhysicalLayout,
    aliases: bool,
    effects: BTreeSet<ValueOrigin>,
    contents: Vec<(SlotId, ValueOrigin)>,
    cases: BTreeMap<Root, BTreeSet<(u64, TypeId, u32)>>,
    environments: Vec<(FuncId, Option<ValueOrigin>)>,
    shapes: &'a [Row],
    recipes: &'a [RecipeRow],
    defs: Vec<Def>,
    /// Immutable callable entry values: plain code, or a carrier's pointer.
    callables: BTreeMap<ValueId, u32>,
    /// Entry pointers to frozen places, with the place's declared type.
    frozen: BTreeMap<ValueId, (u32, Option<TypeId>)>,
    /// Entry pointer to the function's return destination place, if any.
    dest_param: Option<(ValueId, TypeId)>,
    addresses: Vec<Option<Location>>,
    projections: Vec<Option<FieldTy>>,
    writes: BTreeMap<Root, Vec<Write>>,
    escaped: BTreeSet<Root>,
    /// Parameters whose callable or frozen place is stored, copied from or
    /// passed to a call.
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
                    if matches!(c.callee, Callee::Direct(_) | Callee::Indirect(_)) {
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
            recipes,
            defs,
            callables,
            frozen,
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
                                if body.values[value.index()] == Ty::Ptr {
                                    s.contents.push((slot, ValueOrigin::Local(value)));
                                    followed.insert(value.index());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Inst::Copy { to, from, bytes } | Inst::Move { to, from, bytes } => {
                    followed.extend([values + to.index(), values + from.index()]);
                    let len = s.constant(bytes);
                    if len != Some(0) {
                        s.write(to, len, Source::Copy(from));
                        if aliases {
                            let source = s.addresses[from.index()].and_then(|loc| match loc.root {
                                Root::Slot(slot) => Some(ValueOrigin::Contents(slot)),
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
                                            root: Root::Dest,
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
                    if aliases && let Callee::Indirect(value) = c.callee {
                        // This use consumes a proved code pointer, with no
                        // way to publish it as an address to mutable data.
                        followed.insert(value.index());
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
                            && matches!(c.callee, Callee::Direct(_) | Callee::Indirect(_))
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
                        let frozen = matches!(
                            i.checked_sub(dest).and_then(|i| sig.params.get(i)),
                            Some(Param::Address {
                                loan: Loan::View | Loan::Take,
                                ..
                            })
                        );
                        let pointer_arg = aliases
                            && matches!(c.callee, Callee::Direct(_) | Callee::Indirect(_))
                            && matches!(
                                i.checked_sub(dest).and_then(|i| sig.params.get(i)),
                                Some(Param::Value(Ty::Ptr))
                            );
                        if (frozen
                            && (!aliases
                                || matches!(c.callee, Callee::Direct(_) | Callee::Indirect(_))))
                            || pointer_arg
                        {
                            followed.insert(match *arg {
                                Arg::Address(a) => values + a.index(),
                                Arg::Value(v) => v.index(),
                            });
                        }
                    }
                }
                Inst::Mark { .. } | Inst::Unmark { .. } if aliases => {
                    // These delimit initialized elements without changing their bytes.
                    followed.extend(extent::operands(body, inst).0);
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
    /// The slot a value or address name points into, if any, no longer followed.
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
            } else if name < values && self.body.values[name] == Ty::Ptr {
                self.effects
                    .insert(ValueOrigin::Local(ValueId(name as u32)));
            }
        }
        if let Some(Location {
            root: root @ (Root::Slot(_) | Root::Dest),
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
    /// The byte offset and type of field `i` of a place of type `ty` (or case `case`).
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
                                info.steps
                                    .get(&self.body.pools.steps)
                                    .unwrap()
                                    .is_empty()
                                    .then(|| declared(info.ty))
                                    .flatten(),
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
    /// Parameter `p`'s callable or frozen place is stored, copied from or
    /// passed to a call.
    pub(super) fn uses(&self, p: u32) -> bool {
        self.used.contains(&p)
    }
    /// The code word at offset `k` of the place argument `a` points to, or
    /// at offset zero the callable `a` is.
    pub(crate) fn word(&mut self, a: Arg, k: u64) -> Option<Origin> {
        let loc = match a {
            Arg::Value(v) => {
                if k == 0
                    && let Some(origin) = self.value(v)
                {
                    return Some(origin);
                }
                self.pointer(v)
            }
            Arg::Address(a) => self.addresses[a.index()],
        }?;
        self.cell(loc.root, loc.offset?.checked_add(k)?)
    }
    pub(crate) fn value(&mut self, v: ValueId) -> Option<Origin> {
        if let Some(&p) = self.callables.get(&v) {
            return Some(Origin::Parameter(p, 0));
        }
        match self.defs[v.index()] {
            Def::Function(f) => Some(Origin::Function(f)),
            Def::Read(a) => {
                let loc = self.addresses[a.index()]?;
                self.cell(loc.root, loc.offset?)
            }
            _ => None,
        }
    }
    pub(crate) fn case_read(&self, value: ValueId) -> bool {
        matches!(self.defs[value.index()], Def::Read(a) if self.addresses[a.index()].is_some_and(|l| l.case_field))
    }

    pub(crate) fn paired_closure_words(&self, code: ValueId, environment: Arg) -> bool {
        let Arg::Value(env) = environment else {
            return false;
        };
        let (Def::Read(code), Def::Read(env)) = (self.defs[code.index()], self.defs[env.index()])
        else {
            return false;
        };
        let (Some(code), Some(env)) = (self.addresses[code.index()], self.addresses[env.index()])
        else {
            return false;
        };
        code.root == env.root
            && code.offset.zip(env.offset).is_some_and(|(code, env)| {
                code.checked_add(self.physical.pointer_bytes()) == Some(env)
            })
    }

    pub(crate) fn environments(&self) -> &[(FuncId, Option<ValueOrigin>)] {
        &self.environments
    }

    pub(crate) fn address_origin(&self, arg: Arg) -> Option<ValueOrigin> {
        match arg {
            Arg::Value(v) => Some(ValueOrigin::Local(v)),
            Arg::Address(a) => exact_place_origin(self.addresses[a.index()]?),
        }
    }

    pub(crate) fn place_origins(&self, arg: Arg, offset: u64) -> Option<ValueOrigin> {
        let loc = match arg {
            Arg::Value(v) => self.pointer(v),
            Arg::Address(a) => self.addresses[a.index()],
        }?;
        self.word_origin(loc.root, loc.offset?.checked_add(offset)?)
    }

    pub(crate) fn dest_origins(&self, k: u64) -> Option<BTreeSet<ValueOrigin>> {
        self.cell_set(Root::Dest, k)
    }

    fn word_origin(&self, root: Root, offset: u64) -> Option<ValueOrigin> {
        match root {
            Root::Parameter(p) => Some(ValueOrigin::Parameter(p, offset)),
            Root::Slot(s) => Some(ValueOrigin::Cell(s, offset)),
            Root::Raw(v) => Some(ValueOrigin::Load(v, offset)),
            Root::Dest => None,
        }
    }

    pub(crate) fn value_origins(&self, v: ValueId) -> Option<ValueOrigin> {
        if let Some(&p) = self.callables.get(&v)
            && !self.frozen.contains_key(&v)
        {
            return Some(ValueOrigin::Parameter(p, 0));
        }
        match self.defs[v.index()] {
            Def::Function(f) => Some(ValueOrigin::Function(f)),
            Def::Const(0) => Some(ValueOrigin::Null),
            Def::CallResult(f, k) => Some(ValueOrigin::CallResult(f, k)),
            Def::Read(a) => {
                let loc = self.addresses[a.index()]?;
                self.word_origin(loc.root, loc.offset?)
            }
            Def::Pointer(a) => exact_place_origin(self.addresses[a.index()]?),
            Def::Unknown => Some(ValueOrigin::Local(v)),
            _ => None,
        }
    }

    pub(crate) fn slot_origins(&self) -> Vec<(SlotId, u64, Option<BTreeSet<ValueOrigin>>)> {
        let mut words = BTreeSet::new();
        for (index, &ty) in self.body.slots.iter().enumerate() {
            let slot = SlotId(index as u32);
            if let PlaceTy::Declared(t) = ty {
                words.extend(
                    call_words(self.physical, self.shapes, self.recipes, TypeRef(t.0))
                        .into_iter()
                        .map(|offset| (slot, offset)),
                );
            }
            if let Some(writes) = self.writes.get(&Root::Slot(slot)) {
                words.extend(writes.iter().filter_map(|write| match write.source {
                    Source::Value(v) if self.body.values[v.index()] == Ty::Ptr => {
                        Some((slot, write.start))
                    }
                    _ => None,
                }));
            }
        }
        for (&loc, info) in self.addresses.iter().zip(&self.body.addresses) {
            if info.ty == PlaceTy::Value(Ty::Ptr)
                && let Some(Location {
                    root: Root::Slot(slot),
                    offset: Some(offset),
                    ..
                }) = loc
            {
                words.insert((slot, offset));
            }
        }
        words
            .into_iter()
            .map(|(slot, offset)| (slot, offset, self.cell_set(Root::Slot(slot), offset)))
            .collect()
    }

    pub(crate) fn aliases(&self) -> (&BTreeSet<ValueOrigin>, &[(SlotId, ValueOrigin)]) {
        (&self.effects, &self.contents)
    }

    fn cell_set(&self, root: Root, offset: u64) -> Option<BTreeSet<ValueOrigin>> {
        if self.escaped.contains(&root) {
            return None;
        }
        let ptr_bytes = self.physical.pointer_bytes();
        let end = offset.checked_add(ptr_bytes)?;
        let mut result = BTreeSet::new();
        for w in self.writes.get(&root).into_iter().flatten() {
            let w_end = w.start.checked_add(w.len)?;
            if end <= w.start || w_end <= offset {
                continue;
            }
            if w.start > offset || w_end < end {
                return None;
            }
            let origin = match w.source {
                Source::Null => ValueOrigin::Null,
                Source::Value(v) if w.start == offset && w.len == ptr_bytes => {
                    self.value_origins(v)?
                }
                Source::Value(_) | Source::Opaque => return None,
                Source::Copy(from) => {
                    let loc = self.addresses[from.index()]?;
                    self.word_origin(loc.root, loc.offset?.checked_add(offset - w.start)?)?
                }
                Source::DestCall(call) => ValueOrigin::DestWord(call, offset - w.start),
            };
            result.insert(origin);
        }
        if result.is_empty() && self.inactive_payload(root, offset) {
            result.insert(ValueOrigin::Absent);
        }
        (!result.is_empty()).then_some(result)
    }

    fn inactive_payload(&self, root: Root, offset: u64) -> bool {
        let Some(cases) = self.cases.get(&root) else {
            return false;
        };
        // Require an explicit selection of an empty case at the root of this
        // declared value. Other case layouts or raw gaps provide no proof.
        cases.iter().all(|&(base, ty, case)| {
            self.shapes[ty.index()]
                .fields(Some(case))
                .is_some_and(|fs| fs.is_empty())
                && offset.checked_sub(base).is_some_and(|off| {
                    call_words(self.physical, self.shapes, self.recipes, TypeRef(ty.0))
                        .contains(&off)
                })
        })
    }

    fn cell(&mut self, root: Root, offset: u64) -> Option<Origin> {
        if let Root::Parameter(p) = root {
            return Some(Origin::Parameter(p, offset));
        }
        if self.escaped.contains(&root) {
            return None;
        }
        let key = (root, offset);
        if let Some(origin) = self.cells.get(&key) {
            return *origin;
        }
        if !self.visiting.insert(key) {
            return None;
        }
        let end = offset.checked_add(self.physical.pointer_bytes());
        let writes = self.writes.get(&root).cloned().unwrap_or_default();
        let mut result = None;
        for w in writes {
            let w_end = w.start.checked_add(w.len);
            if end.is_some_and(|e| e <= w.start) || w_end.is_some_and(|e| e <= offset) {
                continue;
            }
            // A write covering the whole word gives its origin; one covering
            // part of it leaves the word unknown.
            let covers = w.start <= offset && end.zip(w_end).is_some_and(|(e, we)| e <= we);
            let origin = match w.source {
                _ if !covers => None,
                Source::Value(v) if w.start == offset && w.len == self.physical.pointer_bytes() => {
                    self.value(v)
                }
                Source::Value(_) | Source::Null | Source::Opaque | Source::DestCall(_) => None,
                Source::Copy(from) => self.addresses[from.index()].and_then(|l| {
                    let at = l.offset?.checked_add(offset - w.start)?;
                    self.cell(l.root, at)
                }),
            };
            if origin.is_none() || result.is_some_and(|r| Some(r) != origin) {
                result = None;
                break;
            }
            result = origin;
        }
        self.visiting.remove(&key);
        self.cells.insert(key, result);
        result
    }
}

fn exact_place_origin(loc: Location) -> Option<ValueOrigin> {
    match (loc.root, loc.offset?) {
        (Root::Slot(slot), offset) => Some(ValueOrigin::Place(slot, offset)),
        (_, 0) => place_origin(loc),
        _ => None,
    }
}

fn place_origin(loc: Location) -> Option<ValueOrigin> {
    match loc.root {
        Root::Slot(slot) => Some(ValueOrigin::Place(slot, loc.offset.unwrap_or(0))),
        Root::Parameter(p) => Some(ValueOrigin::AddressParameter(p)),
        Root::Raw(v) => Some(ValueOrigin::Local(v)),
        Root::Dest => None,
    }
}

fn declared(place: PlaceTy) -> Option<FieldTy> {
    match place {
        PlaceTy::Declared(t) => Some(FieldTy::Inline(TypeRef(t.0))),
        PlaceTy::Value(_) => None,
    }
}

/// The bytes a value of type `t` occupies when stored.
fn width(t: Ty, physical: PhysicalLayout) -> u64 {
    match t {
        Ty::Scalar(s) => s.size(),
        Ty::Ptr => physical.pointer_bytes(),
        Ty::Vector(v) => v.size(),
    }
}

#[cfg(test)]
mod tests;
