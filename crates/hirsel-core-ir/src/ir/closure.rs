//! A module row's closure: the rows a type reaches.
use super::*;

/// A hook of a closure row: its definition and dictionaries, each type argument as a
/// closure position, and its signature with every declared row, `dest` and pointee as a
/// position.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ClosureHook {
    pub definition: DefPath,
    pub dictionaries: Vec<String>,
    pub arguments: Vec<u32>,
    pub signature: Signature,
}

/// A row of a [`Closure`]: the shape with every row it names replaced by that row's
/// closure position and its hooks unset, and its finalizer, clone body and codec maker
/// as hooks.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ClosureRow {
    pub shape: Shape,
    pub hooks: [Option<ClosureHook>; 4],
}

/// The rows, signatures and pointees a root row reaches, independent of any module's
/// numbering: positions are first-visit order from the root (position 0), over carried,
/// fields, then `held`, then hook type arguments, then hook signature rows. Two rows of
/// two modules are one type exactly when their closures are equal; `hash` names it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Closure {
    pub rows: Vec<ClosureRow>,
    pub signatures: Vec<Signature>,
    pub pointees: Vec<Pointee>,
    pub hash: ContentHash,
}
impl Closure {
    /// The closure of `rows`, `signatures` and `pointees`, hashed over their encoding.
    pub fn new(rows: Vec<ClosureRow>, signatures: Vec<Signature>, pointees: Vec<Pointee>) -> Self {
        let hash = crate::normal::closure_hash(&rows, &signatures, &pointees);
        Self {
            rows,
            signatures,
            pointees,
            hash,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ClosureKind {
    Abi,
    Codec,
    KeyCodec,
    Full,
}

impl ClosureKind {
    pub const fn from_flags(codec: bool, key_codec: bool) -> Self {
        match (codec, key_codec) {
            (false, false) => Self::Abi,
            (true, false) => Self::Codec,
            (false, true) => Self::KeyCodec,
            (true, true) => Self::Full,
        }
    }

    pub const fn wants_codec(self) -> bool {
        matches!(self, Self::Codec | Self::Full)
    }

    pub const fn wants_key_codec(self) -> bool {
        matches!(self, Self::KeyCodec | Self::Full)
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Abi => 0,
            Self::Codec => 1,
            Self::KeyCodec => 2,
            Self::Full => 3,
        }
    }

    pub(crate) fn hooks(self, shape: &Shape) -> [Option<FuncRef>; 4] {
        [
            shape.finalizer,
            shape.clone,
            shape.codec.filter(|_| self.wants_codec()),
            shape.key_codec.filter(|_| self.wants_key_codec()),
        ]
    }
}

/// First-visit numbering shared by the materialized closure and its wire projection.
pub(crate) struct ClosureOrder {
    pub(crate) rows: Vec<TypeId>,
    pub(crate) kinds: Vec<ClosureKind>,
    pub(crate) signatures: Vec<SigId>,
    pub(crate) pointees: Vec<PtId>,
    numbers: HashMap<u32, u32>,
    sig_numbers: HashMap<u32, u32>,
    pt_numbers: HashMap<u32, u32>,
}

impl ClosureOrder {
    pub(crate) fn number(&self, ty: u32) -> u32 {
        self.numbers[&ty]
    }

    pub(crate) fn sig_number(&self, sig: u32) -> u32 {
        self.sig_numbers[&sig]
    }

    pub(crate) fn pt_number(&self, pt: u32) -> u32 {
        self.pt_numbers[&pt]
    }

    pub(crate) fn build(
        module: &Module,
        root: TypeId,
        kind: ClosureKind,
        budget: &Debit<'_>,
    ) -> DecodeResult<Self> {
        const NEED_CODEC: u8 = 1;
        const NEED_KEY_CODEC: u8 = 2;
        const SHAPE_DONE: u8 = 4;
        const CODEC_DONE: u8 = 8;
        const KEY_CODEC_DONE: u8 = 16;
        const IN_PENDING: u8 = 32;

        let mut order = Self {
            rows: Vec::new(),
            kinds: Vec::new(),
            signatures: Vec::new(),
            pointees: Vec::new(),
            numbers: HashMap::new(),
            sig_numbers: HashMap::new(),
            pt_numbers: HashMap::new(),
        };
        let mut flags: Vec<u8> = Vec::new();
        let mut pending: Vec<TypeId> = Vec::new();
        let mut table_bytes = 0;
        let mut sig_table_bytes = 0;
        let mut pt_table_bytes = 0;

        let mut visit = |id: TypeId,
                         need_codec: bool,
                         need_key_codec: bool,
                         order: &mut Self,
                         flags: &mut Vec<u8>,
                         pending: &mut Vec<TypeId>|
         -> DecodeResult<()> {
            let need =
                (u8::from(need_codec) * NEED_CODEC) | (u8::from(need_key_codec) * NEED_KEY_CODEC);
            if let Some(&pos) = order.numbers.get(&id.0) {
                let slot = &mut flags[pos as usize];
                let added = need & !*slot;
                if added != 0 {
                    *slot |= added;
                    if *slot & IN_PENDING == 0 {
                        budget.reserve(pending, 1)?;
                        *slot |= IN_PENDING;
                        pending.push(id);
                    }
                }
                return Ok(());
            }
            if order.numbers.len() == order.numbers.capacity() {
                let bytes = order.numbers.capacity().max(4).saturating_mul(32);
                budget.regrow(table_bytes, bytes, || order.numbers.try_reserve(1).is_ok())?;
                table_bytes = bytes;
            }
            budget.reserve(&mut order.rows, 1)?;
            budget.reserve(&mut order.kinds, 1)?;
            budget.reserve(flags, 1)?;
            budget.reserve(pending, 1)?;
            order.numbers.insert(id.0, order.rows.len() as u32);
            order.rows.push(id);
            order.kinds.push(ClosureKind::Abi);
            flags.push(need | IN_PENDING);
            pending.push(id);
            Ok(())
        };

        struct Visitor<'a, 'b, F> {
            module: &'a Module,
            budget: &'a Debit<'b>,
            order: &'a mut ClosureOrder,
            flags: &'a mut Vec<u8>,
            pending: &'a mut Vec<TypeId>,
            sig_table_bytes: &'a mut usize,
            pt_table_bytes: &'a mut usize,
            visit: &'a mut F,
            result: DecodeResult<()>,
        }
        fn visit_signature_refs(v: &mut impl hirsel_core_layout::RefVisit, signature: &Signature) {
            for param in &signature.params {
                match *param {
                    Param::Value(Ty::Ptr(pt)) => v.pointee(pt),
                    Param::Address {
                        place: PlaceTy::Declared(ty),
                        ..
                    } => v.ty(TypeRef(ty.0)),
                    Param::Address {
                        place: PlaceTy::Value(Ty::Ptr(pt)),
                        ..
                    } => v.pointee(pt),
                    _ => {}
                }
            }
            for &res in &signature.results {
                if let Ty::Ptr(pt) = res {
                    v.pointee(pt);
                }
            }
            if let Some(ty) = signature.dest {
                v.ty(TypeRef(ty.0));
            }
        }
        impl<F> hirsel_core_layout::RefVisit for Visitor<'_, '_, F>
        where
            F: FnMut(
                TypeId,
                bool,
                bool,
                &mut ClosureOrder,
                &mut Vec<u8>,
                &mut Vec<TypeId>,
            ) -> DecodeResult<()>,
        {
            fn ty(&mut self, r: TypeRef) {
                if self.result.is_ok() {
                    self.result = (self.visit)(
                        TypeId(r.0),
                        false,
                        false,
                        self.order,
                        self.flags,
                        self.pending,
                    );
                }
            }
            fn sig(&mut self, s: hirsel_core_layout::SigRef) {
                if self.result.is_err() || self.order.sig_numbers.contains_key(&s.0) {
                    return;
                }
                if self.order.sig_numbers.len() == self.order.sig_numbers.capacity() {
                    let bytes = self.order.sig_numbers.capacity().max(4).saturating_mul(32);
                    if let Err(err) = self.budget.regrow(*self.sig_table_bytes, bytes, || {
                        self.order.sig_numbers.try_reserve(1).is_ok()
                    }) {
                        self.result = Err(err);
                        return;
                    }
                    *self.sig_table_bytes = bytes;
                }
                if let Err(err) = self.budget.reserve(&mut self.order.signatures, 1) {
                    self.result = Err(err);
                    return;
                }
                self.order
                    .sig_numbers
                    .insert(s.0, self.order.signatures.len() as u32);
                self.order.signatures.push(SigId(s.0));
                let signature = &self.module.signatures[s.index()];
                visit_signature_refs(self, signature);
            }
            fn pointee(&mut self, pt: PtRef) {
                if self.result.is_err() || self.order.pt_numbers.contains_key(&pt.0) {
                    return;
                }
                if self.order.pt_numbers.len() == self.order.pt_numbers.capacity() {
                    let bytes = self.order.pt_numbers.capacity().max(4).saturating_mul(32);
                    if let Err(err) = self.budget.regrow(*self.pt_table_bytes, bytes, || {
                        self.order.pt_numbers.try_reserve(1).is_ok()
                    }) {
                        self.result = Err(err);
                        return;
                    }
                    *self.pt_table_bytes = bytes;
                }
                if let Err(err) = self.budget.reserve(&mut self.order.pointees, 1) {
                    self.result = Err(err);
                    return;
                }
                self.order
                    .pt_numbers
                    .insert(pt.0, self.order.pointees.len() as u32);
                self.order.pointees.push(pt);
                let pointee = &self.module.pointees[pt.index()];
                pointee.for_each_ref(self);
            }
        }

        visit(
            root,
            kind.wants_codec(),
            kind.wants_key_codec(),
            &mut order,
            &mut flags,
            &mut pending,
        )?;
        while let Some(ty) = pending.pop() {
            budget.check()?;
            let pos = order.numbers[&ty.0] as usize;
            flags[pos] &= !IN_PENDING;
            let shape = &module.types[ty.index()];

            let visit_hook = |hook: Option<FuncRef>,
                              propagate_codecs: bool,
                              order: &mut Self,
                              flags: &mut Vec<u8>,
                              pending: &mut Vec<TypeId>,
                              sig_table_bytes: &mut usize,
                              pt_table_bytes: &mut usize,
                              visit: &mut dyn FnMut(
                TypeId,
                bool,
                bool,
                &mut Self,
                &mut Vec<u8>,
                &mut Vec<TypeId>,
            ) -> DecodeResult<()>|
             -> DecodeResult<()> {
                let Some(hook) = hook else { return Ok(()) };
                let f = &module.functions[hook.0 as usize];
                let key = &module.instances[f.instance.index()];
                let signature = &module.signatures[f.signature.index()];
                for (arg_idx, &argument) in key.arguments.iter().enumerate() {
                    let arg_kind = if propagate_codecs {
                        module.instance_arg_closure_kind(key, arg_idx)
                    } else {
                        ClosureKind::Abi
                    };
                    visit(
                        argument,
                        arg_kind.wants_codec(),
                        arg_kind.wants_key_codec(),
                        order,
                        flags,
                        pending,
                    )?;
                }
                let mut cb =
                    |id, c, k, o: &mut ClosureOrder, fl: &mut Vec<u8>, p: &mut Vec<TypeId>| {
                        visit(id, c, k, o, fl, p)
                    };
                let mut visitor = Visitor {
                    module,
                    budget,
                    order,
                    flags,
                    pending,
                    sig_table_bytes,
                    pt_table_bytes,
                    visit: &mut cb,
                    result: Ok(()),
                };
                visit_signature_refs(&mut visitor, signature);
                visitor.result
            };

            if flags[pos] & SHAPE_DONE == 0 {
                flags[pos] |= SHAPE_DONE;
                let mut visitor = Visitor {
                    module,
                    budget,
                    order: &mut order,
                    flags: &mut flags,
                    pending: &mut pending,
                    sig_table_bytes: &mut sig_table_bytes,
                    pt_table_bytes: &mut pt_table_bytes,
                    visit: &mut visit,
                    result: Ok(()),
                };
                shape.for_each_ref(&mut visitor);
                visitor.result?;
                visit_hook(
                    shape.finalizer,
                    false,
                    &mut order,
                    &mut flags,
                    &mut pending,
                    &mut sig_table_bytes,
                    &mut pt_table_bytes,
                    &mut visit,
                )?;
                visit_hook(
                    shape.clone,
                    false,
                    &mut order,
                    &mut flags,
                    &mut pending,
                    &mut sig_table_bytes,
                    &mut pt_table_bytes,
                    &mut visit,
                )?;
            }
            if flags[pos] & NEED_CODEC != 0 && flags[pos] & CODEC_DONE == 0 {
                flags[pos] |= CODEC_DONE;
                visit_hook(
                    shape.codec,
                    true,
                    &mut order,
                    &mut flags,
                    &mut pending,
                    &mut sig_table_bytes,
                    &mut pt_table_bytes,
                    &mut visit,
                )?;
            }
            if flags[pos] & NEED_KEY_CODEC != 0 && flags[pos] & KEY_CODEC_DONE == 0 {
                flags[pos] |= KEY_CODEC_DONE;
                visit_hook(
                    shape.key_codec,
                    true,
                    &mut order,
                    &mut flags,
                    &mut pending,
                    &mut sig_table_bytes,
                    &mut pt_table_bytes,
                    &mut visit,
                )?;
            }
        }
        for (slot, &flag) in order.kinds.iter_mut().zip(&flags) {
            *slot = ClosureKind::from_flags(flag & NEED_CODEC != 0, flag & NEED_KEY_CODEC != 0);
        }
        Ok(order)
    }
}

fn remap_signature_closure(signature: &mut Signature, order: &ClosureOrder) {
    for param in &mut signature.params {
        match param {
            Param::Value(Ty::Ptr(pt)) => pt.0 = order.pt_number(pt.0),
            Param::Address {
                place: PlaceTy::Declared(ty),
                ..
            } => ty.0 = order.number(ty.0),
            Param::Address {
                place: PlaceTy::Value(Ty::Ptr(pt)),
                ..
            } => pt.0 = order.pt_number(pt.0),
            _ => {}
        }
    }
    for res in &mut signature.results {
        if let Ty::Ptr(pt) = res {
            pt.0 = order.pt_number(pt.0);
        }
    }
    if let Some(ty) = &mut signature.dest {
        ty.0 = order.number(ty.0);
    }
}

impl Module {
    /// The closure of row `root` ([`Closure`]).
    pub fn closure(&self, root: TypeId) -> Closure {
        self.closure_with_kind(root, ClosureKind::Full)
    }

    /// The ABI-only closure of row `root` (omitting `codec` and `key_codec` hooks).
    pub fn abi_closure(&self, root: TypeId) -> Closure {
        self.closure_with_kind(root, ClosureKind::Abi)
    }

    /// Which codec hooks argument `arg_index` of `key` carries in its closure.
    /// Codec makers are materialization metadata selected by `codec[T]` / `key_codec[T]`
    /// bounds or codec glue operations (`$tuple_*`, `$key_*`, `$desc_*`), never by
    /// unrelated callers.
    pub fn instance_arg_closure_kind(&self, key: &InstanceKey, arg_index: usize) -> ClosureKind {
        let d = &key.definition.0;
        if d.package.name == "std" && d.package.version == "1" && d.modules == ["codec"] {
            if d.name.starts_with("$tuple_") {
                return if arg_index >= 7 && (arg_index - 7).is_multiple_of(3) {
                    ClosureKind::Codec
                } else {
                    ClosureKind::Abi
                };
            }
            if d.name.starts_with("$key_") || d.name.starts_with("$desc_") {
                return if arg_index >= 7 && (arg_index - 7).is_multiple_of(3) {
                    ClosureKind::KeyCodec
                } else {
                    ClosureKind::Abi
                };
            }
        }
        if key.dictionaries.is_empty() {
            return ClosureKind::Abi;
        }
        let Some(&ty) = key.arguments.get(arg_index) else {
            return ClosureKind::Abi;
        };
        let name = self.types[ty.index()].name.as_str();
        let mut want_codec = false;
        let mut want_key_codec = false;
        for dict in &key.dictionaries {
            if let Some(inner) = dict
                .strip_prefix("codec[")
                .and_then(|s| s.strip_suffix(']'))
            {
                if inner == name {
                    want_codec = true;
                }
            } else if let Some(inner) = dict
                .strip_prefix("key_codec[")
                .and_then(|s| s.strip_suffix(']'))
            {
                if inner == name {
                    want_key_codec = true;
                }
            }
        }
        ClosureKind::from_flags(want_codec, want_key_codec)
    }

    /// The closure of row `root` at the requested [`ClosureKind`].
    pub fn closure_with_kind(&self, root: TypeId, kind: ClosureKind) -> Closure {
        let order = ClosureOrder::build(
            self,
            root,
            kind,
            &crate::decode::DecodeBudget::built().debit(),
        )
        .expect("a walk over a built module is never refused");
        let hook = |f: FuncRef| {
            let f = &self.functions[f.0 as usize];
            let key = &self.instances[f.instance.index()];
            let mut signature = self.signatures[f.signature.index()].clone();
            remap_signature_closure(&mut signature, &order);
            ClosureHook {
                definition: key.definition.clone(),
                dictionaries: key.dictionaries.clone(),
                arguments: key
                    .arguments
                    .iter()
                    .map(|arg| order.number(arg.0))
                    .collect(),
                signature,
            }
        };
        struct ClosureMapper<'a>(&'a ClosureOrder);
        impl hirsel_core_layout::RefMap for ClosureMapper<'_> {
            fn ty(&mut self, ty: TypeRef) -> TypeRef {
                TypeRef(self.0.number(ty.0))
            }
            fn sig(&mut self, sig: hirsel_core_layout::SigRef) -> hirsel_core_layout::SigRef {
                hirsel_core_layout::SigRef(self.0.sig_number(sig.0))
            }
            fn pointee(&mut self, pt: PtRef) -> PtRef {
                PtRef(self.0.pt_number(pt.0))
            }
        }
        let mut mapper = ClosureMapper(&order);
        let rows = order
            .rows
            .iter()
            .zip(&order.kinds)
            .map(|(ty, &row_kind)| {
                let mut shape = Shape::clone(&self.types[ty.index()]);
                shape.map_refs(&mut mapper);
                let hooks = row_kind.hooks(&shape).map(|f| f.map(hook));
                shape.finalizer = None;
                shape.clone = None;
                shape.codec = None;
                shape.key_codec = None;
                ClosureRow { shape, hooks }
            })
            .collect();
        let signatures = order
            .signatures
            .iter()
            .map(|sig_id| {
                let mut signature = self.signatures[sig_id.index()].clone();
                remap_signature_closure(&mut signature, &order);
                signature
            })
            .collect();
        let pointees = order
            .pointees
            .iter()
            .map(|pt_id| {
                let mut pt = self.pointees[pt_id.index()].clone();
                pt.map_refs(&mut mapper);
                pt
            })
            .collect();
        Closure::new(rows, signatures, pointees)
    }
}
