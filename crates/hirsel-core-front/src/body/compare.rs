//! SEM-7 equality and order of values carried as places: tuples, records and variants
//! (Option and Result among them), `String` and `List[u8]` bytewise, and a view by its
//! payload. Order is lexicographic,
//! fields in declaration order, variants by declaration ordinal then payload. The
//! comparison walks both places once, leaving at the first component that differs, with
//! the ordering -1, 0 or 1 as the join's parameter; `l op r` is then `ordering op 0`.
use super::*;
use hirsel_core_ir::{ArithMode, ArithOp};

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// `l op r` for two values of type `t`, each a pointer to its place (or, for a view,
    /// to its referent). Err names the component type not built yet; nothing is emitted
    /// then.
    pub(super) fn compare_places(
        &mut self,
        t: TyId,
        op: CompareOp,
        l: Option<ValueId>,
        r: Option<ValueId>,
        n: NodeId,
    ) -> Result<Option<ValueId>, &'static str> {
        let t = match self.t.kind(t) {
            TyKind::View(x) => *x,
            _ => t,
        };
        // The inline closed walk handles common native records and strings.
        // All other shapes share the same published recipe helpers as rigid types.
        let derived = has_param(&self.t, t) || self.comparable(t, 0).is_err();
        if derived {
            self.charge_derived(t, l, r, n);
        }
        if derived && matches!(op, CompareOp::Eq | CompareOp::Ne) {
            let value = self.key_operation(key_glue::KeyOp::Equal, t, &[l, r], n);
            return Ok(if op == CompareOp::Ne {
                value.map(|operand| {
                    let result = self.value(Ty::Scalar(Scalar::Bool));
                    self.inst(
                        Inst::Unary {
                            result,
                            op: UnaryOp::Not,
                            operand,
                            fail: None,
                        },
                        n,
                    );
                    result
                })
            } else {
                value
            });
        }
        if derived {
            return Ok(self.key_operation(key_glue::KeyOp::Ordered(op), t, &[l, r], n));
        }
        let (Some(l), Some(r)) = (l, r) else {
            return Ok(None);
        };
        if !self.live() {
            return Ok(None);
        }
        let Some(place) = self.place_of(t, n) else {
            // Unit components: always equal.
            let eq = matches!(op, CompareOp::Eq | CompareOp::Le | CompareOp::Ge);
            return Ok(self.konst(Ty::Scalar(Scalar::Bool), u64::from(eq), n));
        };
        let eq_only = matches!(op, CompareOp::Eq | CompareOp::Ne);
        let ordering = self.walk_places(t, place, l, r, eq_only, n);
        let zero = self.konst(Ty::Scalar(Scalar::I8), 0, n);
        let result = self.value(Ty::Scalar(Scalar::Bool));
        if let Some(zero) = zero {
            self.inst(
                Inst::Compare {
                    result,
                    op,
                    left: ordering,
                    right: zero,
                },
                n,
            );
        }
        Ok(Some(result))
    }

    /// The ordering -1, 0 or 1 of two places of type `t`: one walk, leaving at the
    /// first component that differs (`eq_only`: telling equal from not only).
    fn walk_places(
        &mut self,
        t: TyId,
        place: PlaceTy,
        l: ValueId,
        r: ValueId,
        eq_only: bool,
        n: NodeId,
    ) -> ValueId {
        let ord = Ty::Scalar(Scalar::I8);
        let join = self.new_block(&[ord]);
        let a = self.address(AddressBase::Value(l), &[], place, n);
        let b = self.address(AddressBase::Value(r), &[], place, n);
        self.walk(a, b, t, join, eq_only, n);
        let zero = self.konst(ord, 0, n);
        if let Some(zero) = zero {
            self.jump(join, &[zero], n);
        }
        self.start(join);
        self.block_params(join)[0]
    }

    /// `order.compare(l, r)` at `t`: the `Order` that `<` decides, from one ordering of
    /// the two values (core.md, Order). Scalars and values carried as their word
    /// compare as `<` and `>` do; every other type is walked once.
    pub(super) fn order_compare(
        &mut self,
        t: TyId,
        l: Option<ValueId>,
        r: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let id = match self.rep(result) {
            Ok(Rep::Place(id)) => id,
            Ok(_) => return None,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let t = match self.t.kind(t) {
            TyKind::View(x) => *x,
            _ => t,
        };
        let ord = Ty::Scalar(Scalar::I8);
        let word = t == UNIT || value_ty(&self.t, t).ok().flatten().is_some() || self.word_like(t);
        let derived = !word && (has_param(&self.t, t) || self.comparable(t, 0).is_err());
        let (left, right) = if derived {
            self.charge_derived(t, l, r, n);
            let ordering = self.key_operation(key_glue::KeyOp::Order, t, &[l, r], n)?;
            (ordering, self.konst(ord, 0, n)?)
        } else if t == UNIT {
            let zero = self.konst(ord, 0, n)?;
            (zero, zero)
        } else if word {
            (l?, r?)
        } else {
            let (l, r) = (l?, r?);
            if !self.live() {
                return None;
            }
            match self.place_of(t, n) {
                Some(place) => (
                    self.walk_places(t, place, l, r, false, n),
                    self.konst(ord, 0, n)?,
                ),
                None => {
                    let zero = self.konst(ord, 0, n)?;
                    (zero, zero)
                }
            }
        };
        if !self.live() {
            return None;
        }
        self.order_of(left, right, id, result, n)
    }

    /// Ok when every component of `t` is built: scalars, unit, tuples, records and
    /// variants of them, and views of those.
    fn comparable(&mut self, t: TyId, depth: u32) -> Result<(), &'static str> {
        const NOT: &str = "comparison of this type is not built";
        if depth > 64 {
            return Err(NOT);
        }
        match self.t.kind(t).clone() {
            TyKind::Scalar(_) | TyKind::Unit => Ok(()),
            TyKind::Tuple(xs) => xs.iter().try_for_each(|&x| self.comparable(x, depth + 1)),
            TyKind::View(x) | TyKind::Anchored(x, _) => self.comparable(x, depth + 1),
            TyKind::Adt(d, args) => {
                let decl = &self.p.decls[d.index()];
                if self.text_like(t) || self.word_like(t) || self.is_text(t) {
                    return Ok(());
                }
                if decl.role.is_some() || decl.compact.is_some() {
                    return Err(NOT);
                }
                let fields: Vec<TyId> = match &decl.body {
                    DeclBody::Record(fs) => fs.iter().map(|f| f.ty).collect(),
                    DeclBody::Variant(cs) => cs
                        .iter()
                        .flat_map(|c| c.fields.iter().map(|f| f.ty))
                        .collect(),
                    DeclBody::Alias(_) => return Err(NOT),
                };
                self.rep(t).map(|_| ()).map_err(|_| NOT)?;
                for f in fields {
                    let f = subst(&mut self.t, f, &args);
                    self.comparable(f, depth + 1)?;
                }
                Ok(())
            }
            _ => Err(NOT),
        }
    }

    /// The place a value of `t` occupies; None for unit, and for a type not built,
    /// whose gap is named here rather than compared as unit (FORM #120).
    fn place_of(&mut self, t: TyId, n: NodeId) -> Option<PlaceTy> {
        match self.rep_at(t, n)? {
            Rep::None => None,
            Rep::Scalar(s) => Some(PlaceTy::Value(s)),
            Rep::Place(id) => Some(PlaceTy::Declared(id)),
        }
    }

    /// Compare the places `a` and `b` of type `t`; a difference jumps to `join` with
    /// the ordering, equality falls through in the current block.
    fn walk(
        &mut self,
        a: AddressId,
        b: AddressId,
        t: TyId,
        join: BlockId,
        eq_only: bool,
        n: NodeId,
    ) {
        if !self.live() {
            return;
        }
        match self.t.kind(t).clone() {
            TyKind::Unit => {}
            TyKind::Scalar(s) => {
                let (x, y) = (
                    self.read_bits(a, Ty::Scalar(s), n),
                    self.read_bits(b, Ty::Scalar(s), n),
                );
                self.scalars(x, y, join, eq_only, n);
            }
            // An anchored value is held like its type (MEM-6).
            TyKind::Anchored(x, _) => self.walk(a, b, x, join, eq_only, n),
            // A view is its type's own bytes (FORM #56).
            TyKind::View(x) => self.walk(a, b, x, join, eq_only, n),
            TyKind::Tuple(xs) => {
                for (i, x) in xs.into_iter().enumerate() {
                    self.component(a, b, Step::Field(i as u32), x, join, eq_only, n);
                }
            }
            TyKind::Adt(..) if self.text_like(t) => {
                let x = self.carrier(a, n);
                let y = self.carrier(b, n);
                self.bytes(x, y, join, n);
            }
            TyKind::Adt(..) if self.is_text(t) => {
                if let (Some(x), Some(y)) = (self.text_bytes(a, n), self.text_bytes(b, n)) {
                    self.bytes(x, y, join, n);
                }
            }
            TyKind::Adt(..) if self.word_like(t) => {
                let u64t = Ty::Scalar(Scalar::U64);
                let word_ty = match self.rep(t) {
                    Ok(Rep::Scalar(ty)) => ty,
                    _ => u64t,
                };
                let (mut x, mut y) = (self.read_bits(a, word_ty, n), self.read_bits(b, word_ty, n));
                if matches!(word_ty, Ty::Ptr(_)) {
                    for v in [&mut x, &mut y] {
                        let bits = self.value(u64t);
                        self.inst(
                            Inst::Convert {
                                result: bits,
                                flag: None,
                                operand: *v,
                                mode: ConvertMode::PtrToInt,
                            },
                            n,
                        );
                        *v = bits;
                    }
                }
                self.scalars(x, y, join, eq_only, n);
            }
            TyKind::Adt(d, args) => {
                // A region value's place holds its block pointer; its fields, which
                // SEM-7 compares, are in the block (MEM-5, FORM #115).
                let (a, b) = match self.rep(t) {
                    Ok(Rep::Place(id)) if self.e.by_block(id) => (
                        self.fields_of(AddressBase::Address(a), id, n),
                        self.fields_of(AddressBase::Address(b), id, n),
                    ),
                    _ => (a, b),
                };
                self.walk_nominal(a, b, d, &args, join, eq_only, n)
            }
            _ => unreachable!("refused by comparable"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_nominal(
        &mut self,
        a: AddressId,
        b: AddressId,
        d: DeclId,
        args: &[TyId],
        join: BlockId,
        eq_only: bool,
        n: NodeId,
    ) {
        let decl = &self.p.decls[d.index()];
        let (a, b) = if super::ordered_codec::is_desc(&decl.path) {
            (b, a)
        } else {
            (a, b)
        };
        match decl.body.clone() {
            DeclBody::Record(fs) => {
                for (i, f) in fs.iter().enumerate() {
                    let x = subst(&mut self.t, f.ty, args);
                    self.component(a, b, Step::Field(i as u32), x, join, eq_only, n);
                }
            }
            DeclBody::Variant(cs) => {
                let u32t = Ty::Scalar(Scalar::U32);
                let (ta, tb) = (self.value(u32t), self.value(u32t));
                self.inst(
                    Inst::Case {
                        result: ta,
                        address: a,
                    },
                    n,
                );
                self.inst(
                    Inst::Case {
                        result: tb,
                        address: b,
                    },
                    n,
                );
                self.scalars(ta, tb, join, eq_only, n);
                let after = self.new_block(&[]);
                for (k, c) in cs.iter().enumerate() {
                    let tys: Vec<TyId> = c
                        .fields
                        .iter()
                        .map(|f| subst(&mut self.t, f.ty, args))
                        .collect();
                    if tys.iter().all(|&x| self.place_of(x, n).is_none()) {
                        continue;
                    }
                    let Some(kv) = self.konst(u32t, k as u64, n) else {
                        return;
                    };
                    let is = self.value(Ty::Scalar(Scalar::Bool));
                    self.inst(
                        Inst::Compare {
                            result: is,
                            op: CompareOp::Eq,
                            left: ta,
                            right: kv,
                        },
                        n,
                    );
                    let (yes, next) = (self.new_block(&[]), self.new_block(&[]));
                    let (ye, ne) = (self.edge(yes, &[]), self.edge(next, &[]));
                    self.end(
                        Terminator::Branch {
                            condition: is,
                            yes: ye,
                            no: ne,
                        },
                        Some(n),
                    );
                    self.start(yes);
                    for (j, x) in tys.into_iter().enumerate() {
                        let step = Step::CaseField {
                            case: k as u32,
                            field: j as u32,
                        };
                        self.component(a, b, step, x, join, eq_only, n);
                    }
                    self.jump(after, &[], n);
                    self.start(next);
                }
                self.jump(after, &[], n);
                self.start(after);
            }
            DeclBody::Alias(_) => unreachable!("refused by comparable"),
        }
    }

    /// `String`, `Bytes` and `List[u8]`: ordered bytewise by `rt.compare_bytes` (SEM-7,
    /// FORM "Strings and literals").
    fn text_like(&self, t: TyId) -> bool {
        match self.t.kind(t) {
            TyKind::Adt(d, args) => match self.p.decls[d.index()].role {
                Some(Role::String) => true,
                Some(Role::List) => matches!(self.t.kind(args[0]), TyKind::Scalar(Scalar::U8)),
                _ => false,
            },
            _ => false,
        }
    }

    /// `Unique` and `Site`: `key` values of one u64 word (core.md "Core types"), equal
    /// exactly when their words are.
    pub(super) fn word_like(&self, t: TyId) -> bool {
        matches!(self.t.kind(t), TyKind::Adt(d, _)
            if matches!(self.p.decls[d.index()].role, Some(Role::Unique | Role::Site | Role::StaticFn)))
    }

    /// `Text`: its bytes are compared like a `String`'s (SEM-7).
    fn is_text(&self, t: TyId) -> bool {
        matches!(self.t.kind(self.bare(t)), TyKind::Adt(d, _)
            if self.p.decls[d.index()].role == Some(Role::Text))
    }
    /// The data pointer and length of the byte carrier at `at`.
    fn carrier(&mut self, at: AddressId, n: NodeId) -> [ValueId; 2] {
        let PlaceTy::Declared(carrier) = self.b.addresses[at.index()].ty else {
            unreachable!("a byte carrier is a declared sequence row")
        };
        let header = self.pointer(at, n);
        [
            self.carrier_word(header, carrier, SeqWord::Data, n),
            self.carrier_word(header, carrier, SeqWord::Len, n),
        ]
    }
    /// The bytes and length of the `Text` whose locator is at `at`: its W-wide length
    /// is followed by its bytes.
    fn text_bytes(&mut self, at: AddressId, n: NodeId) -> Option<[ValueId; 2]> {
        let header = self.pointer(at, n);
        let (blob, at, w) = self.locator(header, n)?;
        let len = self.word_in(blob, at, w, n)?;
        let data = self.add(at, w, n);
        let bytes = self.address(
            AddressBase::Value(blob),
            &[Step::Byte(data)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        Some([self.pointer(bytes, n), len])
    }
    /// Two byte runs: `rt.compare_bytes` over their data and lengths; a nonzero
    /// ordering jumps to `join` with it.
    fn bytes(&mut self, a: [ValueId; 2], b: [ValueId; 2], join: BlockId, n: NodeId) {
        if self.steps_in_source {
            // MEM-30 work steps: both runs' bytes, before they are compared.
            let (both, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, a[1], b[1], n);
            if self
                .charge_work(hirsel_core_ids::work_steps::table::COPY, both, n)
                .is_none()
            {
                return;
            }
        }
        let args: Vec<Arg> = a.into_iter().chain(b).map(Arg::Value).collect();
        let arg_tys: Vec<Option<Ty>> = a
            .into_iter()
            .chain(b)
            .map(|v| Some(self.b.values[v.index()]))
            .collect();
        let op = hirsel_core_ir::RtOp::CompareBytes;
        let signature = self.e.rt_call_signature(op, &arg_tys, None, None);
        let args = PoolRange::push(&mut self.b.pools.args, args);
        let ord = self.value(Ty::Scalar(Scalar::I8));
        let results = PoolRange::push(&mut self.b.pools.values, [ord]);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail: None,
            cold: false,
        });
        let call = CallId(self.b.calls.len() as u32 - 1);
        self.inst(Inst::Call { call }, n);
        let Some(zero) = self.konst(Ty::Scalar(Scalar::I8), 0, n) else {
            return;
        };
        let c = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Compare {
                result: c,
                op: CompareOp::Ne,
                left: ord,
                right: zero,
            },
            n,
        );
        let next = self.new_block(&[]);
        let (ye, ne) = (self.edge(join, &[ord]), self.edge(next, &[]));
        self.end(
            Terminator::Branch {
                condition: c,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(next);
    }

    #[allow(clippy::too_many_arguments)]
    fn component(
        &mut self,
        a: AddressId,
        b: AddressId,
        step: Step,
        x: TyId,
        join: BlockId,
        eq_only: bool,
        n: NodeId,
    ) {
        let Some(place) = self.place_of(x, n) else {
            return;
        };
        let fa = self.address(AddressBase::Address(a), &[step], place, n);
        let fb = self.address(AddressBase::Address(b), &[step], place, n);
        self.walk(fa, fb, x, join, eq_only, n);
    }

    /// Two scalars: unequal jumps to `join` with 1 (or, ordered, -1 when `x < y`).
    fn scalars(&mut self, x: ValueId, y: ValueId, join: BlockId, eq_only: bool, n: NodeId) {
        let ord = Ty::Scalar(Scalar::I8);
        let tests: &[(CompareOp, u64)] = if eq_only {
            &[(CompareOp::Ne, 1)]
        } else {
            &[(CompareOp::Lt, 0xff), (CompareOp::Gt, 1)]
        };
        for &(op, bits) in tests {
            let Some(k) = self.konst(ord, bits, n) else {
                return;
            };
            let c = self.value(Ty::Scalar(Scalar::Bool));
            self.inst(
                Inst::Compare {
                    result: c,
                    op,
                    left: x,
                    right: y,
                },
                n,
            );
            let next = self.new_block(&[]);
            let (ye, ne) = (self.edge(join, &[k]), self.edge(next, &[]));
            self.end(
                Terminator::Branch {
                    condition: c,
                    yes: ye,
                    no: ne,
                },
                Some(n),
            );
            self.start(next);
        }
    }

    /// MEM-30 work steps of a comparison by derived glue, taken in user code
    /// before it: the logical size of `t` plus one, and, when `t` is a `List`,
    /// the shorter length times its element's logical size plus one, at the
    /// walk quantum. Core source takes none: a Map's probes compare keys a
    /// number of times its hash key decides (CAP-8).
    fn charge_derived(&mut self, t: TyId, l: Option<ValueId>, r: Option<ValueId>, n: NodeId) {
        if !self.steps_in_source || !self.live() {
            return;
        }
        let u64_ = Ty::Scalar(Scalar::U64);
        let walk = hirsel_core_ids::work_steps::table::WALK;
        let Some(one) = self.konst(u64_, 1, n) else {
            return;
        };
        let Some(size) = self.layout_size(t, true, n) else {
            return;
        };
        let (mut units, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, size, one, n);
        let item = match self.t.kind(self.bare(t)) {
            TyKind::Adt(d, args) if self.p.decls[d.index()].role == Some(Role::List) => {
                Some(args[0])
            }
            _ => None,
        };
        if let (Some(item), Some(l), Some(r)) = (item, l, r)
            && let Some(carrier) = self.list_carrier(item, n)
            && let Some(each) = self.layout_size(item, true, n)
        {
            let a = self.carrier_word(l, carrier, SeqWord::Len, n);
            let b = self.carrier_word(r, carrier, SeqWord::Len, n);
            let shorter = self.value(u64_);
            self.inst(
                Inst::Binary {
                    result: shorter,
                    op: BinaryOp::Min,
                    left: a,
                    right: b,
                    fail: None,
                },
                n,
            );
            let (each, _) = self.list_arith(ArithOp::Add, ArithMode::Wrapping, each, one, n);
            let (elements, _) =
                self.list_arith(ArithOp::Mul, ArithMode::Wrapping, shorter, each, n);
            units = self
                .list_arith(ArithOp::Add, ArithMode::Wrapping, units, elements, n)
                .0;
        }
        let _ = self.charge_work(walk, units, n);
    }
}
