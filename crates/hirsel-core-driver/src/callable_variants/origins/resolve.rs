use super::*;

impl<'a> Origins<'a> {
    /// Parameter `p`'s callable or frozen place is stored, copied from or
    /// passed to a call.
    pub(crate) fn uses(&self, p: u32) -> bool {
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

    pub(crate) fn mut_param_writes(&self, p: u32, offset: u64) -> Option<BTreeSet<ValueOrigin>> {
        self.raw_writes(Root::MutParam(p), offset)
    }

    fn word_origin(&self, root: Root, offset: u64) -> Option<ValueOrigin> {
        match root {
            Root::Parameter(p) => Some(ValueOrigin::Parameter(p, offset)),
            Root::MutParam(p) => Some(ValueOrigin::MutParam(p, offset)),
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
                    Source::Value(v) if matches!(self.body.values[v.index()], Ty::Ptr(_)) => {
                        Some((slot, write.start))
                    }
                    _ => None,
                }));
            }
        }
        for (&loc, info) in self.addresses.iter().zip(&self.body.addresses) {
            if matches!(info.ty, PlaceTy::Value(Ty::Ptr(_)))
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

    fn raw_writes(&self, root: Root, offset: u64) -> Option<BTreeSet<ValueOrigin>> {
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
                Source::MutCall(call, arg) => ValueOrigin::MutOut(call, arg, offset - w.start),
            };
            result.insert(origin);
        }
        Some(result)
    }

    fn cell_set(&self, root: Root, offset: u64) -> Option<BTreeSet<ValueOrigin>> {
        let mut result = self.raw_writes(root, offset)?;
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
                Source::Value(_)
                | Source::Null
                | Source::Opaque
                | Source::DestCall(_)
                | Source::MutCall(..) => None,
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

pub(super) fn exact_place_origin(loc: Location) -> Option<ValueOrigin> {
    match (loc.root, loc.offset?) {
        (Root::Slot(slot), offset) => Some(ValueOrigin::Place(slot, offset)),
        (Root::Parameter(p) | Root::MutParam(p), offset) => {
            Some(ValueOrigin::AddressParameter(p, offset))
        }
        (_, 0) => place_origin(loc),
        _ => None,
    }
}

pub(super) fn place_origin(loc: Location) -> Option<ValueOrigin> {
    match loc.root {
        Root::Slot(slot) => Some(ValueOrigin::Place(slot, loc.offset.unwrap_or(0))),
        Root::Parameter(p) | Root::MutParam(p) => {
            Some(ValueOrigin::AddressParameter(p, loc.offset.unwrap_or(0)))
        }
        Root::Raw(v) => Some(ValueOrigin::Local(v)),
        Root::Dest => None,
    }
}

pub(super) fn declared(place: PlaceTy) -> Option<FieldTy> {
    match place {
        PlaceTy::Declared(t) => Some(FieldTy::Inline(TypeRef(t.0))),
        PlaceTy::Value(_) => None,
    }
}

/// The bytes a value of type `t` occupies when stored.
pub(super) fn width(t: Ty, physical: PhysicalLayout) -> u64 {
    match t {
        Ty::Scalar(s) => s.size(),
        Ty::Ptr(_) => physical.pointer_bytes(),
        Ty::Vector(v) => v.size(),
    }
}
