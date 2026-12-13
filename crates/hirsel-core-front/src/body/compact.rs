use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn bare(&self, mut ty: TyId) -> TyId {
        while let TyKind::View(x) | TyKind::Anchored(x, _) = self.t.kind(ty) {
            ty = *x;
        }
        ty
    }
    pub(super) fn compact_adt(&self, ty: TyId) -> Option<(DeclId, Vec<TyId>)> {
        match self.t.kind(self.bare(ty)) {
            TyKind::Adt(d, args)
                if self.p.decls[d.index()].repr == Repr::Region
                    && self.p.decls[d.index()].compact.is_some() =>
            {
                Some((*d, args.clone()))
            }
            _ => None,
        }
    }
    pub(super) fn role_of(&self, ty: TyId) -> Option<(Role, Vec<TyId>)> {
        match self.t.kind(self.bare(ty)) {
            TyKind::Adt(d, args) => Some((self.p.decls[d.index()].role?, args.clone())),
            _ => None,
        }
    }
    pub(super) fn tag_scalar(cases: usize) -> Scalar {
        if cases <= 1 << 8 {
            Scalar::U8
        } else if cases <= 1 << 16 {
            Scalar::U16
        } else {
            Scalar::U32
        }
    }
    pub(super) fn compact_fields(&mut self, ty: TyId, case: Option<u32>) -> Option<Vec<TyId>> {
        let (d, args) = match self.t.kind(self.bare(ty)) {
            TyKind::Adt(d, args) => (*d, args.clone()),
            TyKind::Tuple(xs) => return Some(xs.clone()),
            _ => return None,
        };
        let fields: Vec<TyId> = match (&self.p.decls[d.index()].body, case) {
            (DeclBody::Record(fs), None) => fs.iter().map(|f| f.ty).collect(),
            (DeclBody::Variant(cs), Some(c)) => {
                cs[c as usize].fields.iter().map(|f| f.ty).collect()
            }
            _ => return None,
        };
        Some(
            fields
                .into_iter()
                .map(|f| subst(&mut self.t, f, &args))
                .collect(),
        )
    }
    pub(super) fn variant_cases(&self, ty: TyId) -> Option<usize> {
        match self.t.kind(self.bare(ty)) {
            TyKind::Adt(d, _) => match &self.p.decls[d.index()].body {
                DeclBody::Variant(cs) => Some(cs.len()),
                _ => None,
            },
            _ => None,
        }
    }
    pub(super) fn locator(
        &mut self,
        header: ValueId,
        n: NodeId,
    ) -> Option<(AddressId, ValueId, ValueId)> {
        if !self.live() {
            return None;
        }
        let Some(Pointee::Place(header_place)) =
            self.e.pointee_of(self.b.values[header.index()]).cloned()
        else {
            return None;
        };
        let source = self.address(AddressBase::Value(header), &[], header_place, n);
        Some(self.locator_parts(source, n))
    }

    pub(super) fn locator_parts(
        &mut self,
        source: AddressId,
        n: NodeId,
    ) -> (AddressId, ValueId, ValueId) {
        let row = self.e.blob_carrier_row();
        let blob = self.new_slot(PlaceTy::Declared(row), n);
        self.inst(
            Inst::Carrier {
                to: blob,
                kind: CarrierKind::LocatorWindow { from: source },
            },
            n,
        );
        let at = self.value(Ty::Scalar(Scalar::U64));
        let w = self.value(Ty::Scalar(Scalar::U64));
        for (result, mode) in [(at, ReadMode::LocatorAt), (w, ReadMode::LocatorWidth)] {
            self.inst(
                Inst::Read {
                    result,
                    address: source,
                    mode,
                },
                n,
            );
        }
        (blob, at, w)
    }
    fn compact_width(&mut self, word: ValueId, ty: TyId, n: NodeId) -> ValueId {
        let ty = self.bare(ty);
        let Ok(Rep::Place(row)) = self.rep(ty) else {
            return word;
        };
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::CompactWidth {
                result,
                word,
                ty: row,
            },
            n,
        );
        result
    }
    pub(super) fn new_blob_buffer(&mut self, n: NodeId) -> AddressId {
        let row = self.e.blob_buffer_row();
        self.new_slot(PlaceTy::Declared(row), n)
    }
    pub(super) fn add(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::Add,
                left,
                right,
                fail: None,
            },
            n,
        );
        result
    }
    pub(super) fn add_k(&mut self, left: ValueId, k: u64, n: NodeId) -> Option<ValueId> {
        if k == 0 {
            return Some(left);
        }
        let k = self.konst(Ty::Scalar(Scalar::U64), k, n)?;
        Some(self.add(left, k, n))
    }
    pub(super) fn mul(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Binary {
                result,
                op: BinaryOp::Mul,
                left,
                right,
                fail: None,
            },
            n,
        );
        result
    }
    /// Compute a data-relative offset before forming a place within a locator.
    /// A wrapped offset could otherwise pass the byte-range check at a smaller address.
    fn packed_arith(
        &mut self,
        op: hirsel_core_ir::ArithOp,
        left: ValueId,
        right: ValueId,
        n: NodeId,
    ) -> ValueId {
        let (offset, overflow) =
            self.list_arith(op, hirsel_core_ir::ArithMode::Checked, left, right, n);
        let (failed, valid) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(
            overflow.expect("checked arithmetic has an overflow flag"),
            failed,
            valid,
            n,
        );
        self.start(failed);
        self.raise_bounds(n);
        self.start(valid);
        offset
    }

    pub(super) fn packed_add(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        self.packed_arith(hirsel_core_ir::ArithOp::Add, left, right, n)
    }

    pub(super) fn packed_mul(&mut self, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        self.packed_arith(hirsel_core_ir::ArithOp::Mul, left, right, n)
    }

    fn link_target(&mut self, off: ValueId, distance: ValueId, n: NodeId) -> Option<ValueId> {
        let zero = self.u64k(0, n)?;
        let backward = self.test(CompareOp::Ne, distance, zero, n);
        let in_window = self.test(CompareOp::Le, distance, off, n);
        let valid = self.list_bool(BinaryOp::BitAnd, backward, in_window, n);
        self.or_bounds(valid, n);
        Some(self.word_op(BinaryOp::Sub, off, distance, n))
    }
    pub(super) fn packed_add_k(&mut self, left: ValueId, k: u64, n: NodeId) -> Option<ValueId> {
        if k == 0 {
            return Some(left);
        }
        let k = self.konst(Ty::Scalar(Scalar::U64), k, n)?;
        Some(self.packed_add(left, k, n))
    }
    pub(super) fn word_in(
        &mut self,
        blob: AddressId,
        at: ValueId,
        w: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        self.packed_count(blob, at, w, n)
    }
    fn tag_at(&mut self, blob: AddressId, at: ValueId, s: Scalar, n: NodeId) -> Option<ValueId> {
        let a = self.byte_at(blob, at, PlaceTy::Value(Ty::Scalar(s)), n)?;
        let v = self.read_bits(a, Ty::Scalar(s), n);
        if s == Scalar::U32 {
            return Some(v);
        }
        let wide = self.value(Ty::Scalar(Scalar::U32));
        self.inst(
            Inst::Convert {
                result: wide,
                flag: None,
                operand: v,
                mode: ConvertMode::Widen,
            },
            n,
        );
        Some(wide)
    }
    pub(super) fn packed_element_offset(
        &mut self,
        header: ValueId,
        elem: TyId,
        index: ValueId,
        indexed: bool,
        n: NodeId,
    ) -> Option<(AddressId, ValueId, ValueId)> {
        let u64t = Ty::Scalar(Scalar::U64);
        let elem = self.bare(elem);
        let (blob, at, w) = self.locator(header, n)?;
        let second = self.packed_add(at, w, n);
        let data = self.packed_add(second, w, n);
        let found = if indexed {
            let len = self.word_in(blob, second, w, n)?;
            let table = self.packed_add(data, len, n);
            let iw = self.packed_mul(index, w, n);
            let slot = self.packed_add(table, iw, n);
            let off = self.word_in(blob, slot, w, n)?;
            self.packed_add(data, off, n)
        } else if self.role_of(elem).is_none()
            && let Some(stride) = self.packed_plain_size(elem)
        {
            let stride = self.u64k(stride, n)?;
            let off = self.packed_mul(index, stride, n);
            self.packed_add(data, off, n)
        } else {
            let zero = self.u64k(0, n)?;
            let lp = self.new_block(&[u64t, u64t]);
            self.jump(lp, &[zero, data], n);
            self.start(lp);
            let p = self.block_params(lp);
            let (i, el) = (p[0], p[1]);
            let more = self.test(CompareOp::Lt, i, index, n);
            let (body, after) = (self.new_block(&[]), self.new_block(&[]));
            self.branch(more, body, after, n);
            self.start(body);
            let next = self.skip(blob, el, w, elem, n)?;
            let i1 = self.packed_add_k(i, 1, n)?;
            self.jump(lp, &[i1, next], n);
            self.start(after);
            el
        };
        Some((blob, found, w))
    }
    pub(super) fn compact_tag(&mut self, header: ValueId, ty: TyId, n: NodeId) -> Option<ValueId> {
        let cases = self.variant_cases(ty)?;
        let (blob, at, _) = self.locator(header, n)?;
        self.tag_at(blob, at, Self::tag_scalar(cases), n)
    }
    pub(super) fn skip(
        &mut self,
        blob: AddressId,
        at: ValueId,
        w: ValueId,
        ty: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let ty = self.bare(ty);
        match self.t.kind(ty).clone() {
            TyKind::Scalar(s) => return self.packed_add_k(at, s.size(), n),
            TyKind::Unit => return Some(at),
            _ => {}
        }
        if let Some((role, args)) = self.role_of(ty) {
            return match role {
                Role::Text => {
                    let count = self.word_in(blob, at, w, n)?;
                    let body = self.packed_add(at, w, n);
                    Some(self.packed_add(body, count, n))
                }
                Role::FixedSpan => {
                    let count = self.word_in(blob, at, w, n)?;
                    let stride = self.packed_plain_size(args[0])?;
                    let stride = self.konst(Ty::Scalar(Scalar::U64), stride, n)?;
                    let bytes = self.packed_mul(count, stride, n);
                    let body = self.packed_add(at, w, n);
                    Some(self.packed_add(body, bytes, n))
                }
                Role::SeqSpan | Role::IndexedSpan => {
                    let len_at = self.packed_add(at, w, n);
                    let len = self.word_in(blob, len_at, w, n)?;
                    let body = self.packed_add(len_at, w, n);
                    let mut end = self.packed_add(body, len, n);
                    if role == Role::IndexedSpan {
                        let count = self.word_in(blob, at, w, n)?;
                        let table = self.packed_mul(count, w, n);
                        end = self.packed_add(end, table, n);
                    }
                    Some(end)
                }
                Role::Link => Some(self.packed_add(at, w, n)),
                _ => None,
            };
        }
        if let Some(size) = self.packed_plain_size(ty) {
            return self.packed_add_k(at, size, n);
        }
        if let Some(cases) = self.variant_cases(ty) {
            if self.link_option(ty).is_some() {
                return Some(self.packed_add(at, w, n));
            }
            let tag_s = Self::tag_scalar(cases);
            let tag = self.tag_at(blob, at, tag_s, n)?;
            let start = self.packed_add_k(at, tag_s.size(), n)?;
            let done = self.new_block(&[Ty::Scalar(Scalar::U64)]);
            for c in 0..cases as u32 {
                let last = c + 1 == cases as u32;
                let next = (!last).then(|| self.new_block(&[]));
                if let Some(next) = next {
                    let k = self.konst(Ty::Scalar(Scalar::U32), u64::from(c), n)?;
                    let here = self.value(Ty::Scalar(Scalar::Bool));
                    self.inst(
                        Inst::Compare {
                            result: here,
                            op: CompareOp::Eq,
                            left: tag,
                            right: k,
                        },
                        n,
                    );
                    let body = self.new_block(&[]);
                    let (yes, no) = (self.edge(body, &[]), self.edge(next, &[]));
                    self.end(
                        Terminator::Branch {
                            condition: here,
                            yes,
                            no,
                        },
                        Some(n),
                    );
                    self.start(body);
                }
                let mut off = start;
                for f in self.compact_fields(ty, Some(c))? {
                    off = self.skip(blob, off, w, f, n)?;
                }
                self.jump(done, &[off], n);
                if let Some(next) = next {
                    self.start(next);
                }
            }
            self.start(done);
            return Some(self.block_params(done)[0]);
        }
        let mut off = at;
        for f in self.compact_fields(ty, None)? {
            off = self.skip(blob, off, w, f, n)?;
        }
        Some(off)
    }
    pub(super) fn link_option(&self, ty: TyId) -> Option<TyId> {
        let TyKind::Adt(d, args) = self.t.kind(self.bare(ty)) else {
            return None;
        };
        if !crate::decls::is_core_prelude(&self.p.decls[d.index()].path, &["Option"]) {
            return None;
        }
        match self.role_of(args[0]) {
            Some((Role::Link, inner)) => Some(inner[0]),
            _ => None,
        }
    }
    pub(super) fn compact_field(
        &mut self,
        header: ValueId,
        ty: TyId,
        case: Option<u32>,
        field: u32,
        n: NodeId,
    ) -> Option<(AddressId, TyId)> {
        let fields = self.compact_fields(ty, case)?;
        let fty = fields[field as usize];
        let value_ty = self.linked(fty);
        if self.is_locator(value_ty) {
            let output =
                self.place_row(self.bare(value_ty), "a compact field requires a locator", n)?;
            let to = self.new_slot(PlaceTy::Declared(output), n);
            self.project_field(header, ty, case, field, to, n)?;
            return Some((to, value_ty));
        }
        let (blob, at, w) = self.locator(header, n)?;
        let w = self.compact_width(w, ty, n);
        let mut off = at;
        if case.is_some() {
            let cases = self.variant_cases(ty)?;
            off = self.packed_add_k(off, Self::tag_scalar(cases).size(), n)?;
        }
        for &f in &fields[..field as usize] {
            off = self.skip(blob, off, w, f, n)?;
        }
        if let Some(inner) = self.link_option(fty) {
            let option =
                self.place_row(value_ty, "an optional link requires an Option place", n)?;
            let output = self.place_row(inner, "a compact link target requires a locator", n)?;
            let to = self.new_slot(PlaceTy::Declared(option), n);
            let distance = self.word_in(blob, off, w, n)?;
            let zero = self.u64k(0, n)?;
            let none = self.test(CompareOp::Eq, distance, zero, n);
            let empty = self.new_block(&[]);
            let present = self.new_block(&[]);
            let join = self.new_block(&[]);
            self.branch(none, empty, present, n);
            self.start(empty);
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: 0,
                },
                n,
            );
            self.jump(join, &[], n);
            self.start(present);
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: 1,
                },
                n,
            );
            let payload = self.address(
                AddressBase::Address(to),
                &[Step::CaseField { case: 1, field: 0 }],
                PlaceTy::Declared(output),
                n,
            );
            self.project_field(header, ty, case, field, payload, n)?;
            self.jump(join, &[], n);
            self.start(join);
            return Some((to, value_ty));
        }
        let a = self.compact_value_at(blob, off, w, fty, n)?;
        Some((a, self.linked(fty)))
    }
    fn project_field(
        &mut self,
        header: ValueId,
        parent: TyId,
        case: Option<u32>,
        field: u32,
        to: AddressId,
        n: NodeId,
    ) -> Option<()> {
        let input = self.place_row(self.bare(parent), "a compact parent requires a locator", n)?;
        let PlaceTy::Declared(output) = self.b.addresses[to.index()].ty else {
            return None;
        };
        let from = self.address(AddressBase::Value(header), &[], PlaceTy::Declared(input), n);
        let op = hirsel_core_ir::RtOp::LocatorField {
            input,
            output,
            case: case.unwrap_or(0),
            field,
        };
        self.project_locator(to, from, output, op, None, n)
    }

    pub(super) fn project_locator(
        &mut self,
        to: AddressId,
        from: AddressId,
        output: TypeId,
        op: hirsel_core_ir::RtOp,
        index: Option<ValueId>,
        n: NodeId,
    ) -> Option<()> {
        let mut params = vec![Param::Address {
            place: self.b.addresses[from.index()].ty,
            loan: Loan::View,
        }];
        let mut args = vec![Arg::Address(to), Arg::Address(from)];
        if let Some(i) = index {
            params.push(Param::Value(Ty::Scalar(Scalar::U64)));
            args.push(Arg::Value(i));
        }
        let signature = self.e.sig(Signature::new(params, vec![], Some(output)));
        let args = PoolRange::push(&mut self.b.pools.args, args);
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let call = CallId(self.b.calls.len() as u32);
        let fail = self.fail_to(n);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(())
    }
    pub(super) fn linked(&mut self, ty: TyId) -> TyId {
        if let Some(target) = self.link_option(ty) {
            let view = self.t.mk(TyKind::View(target));
            let option = self.p.core_decl("Option").expect("core declares Option");
            return self.t.mk(TyKind::Adt(option, vec![view]));
        }
        match self.role_of(ty) {
            Some((Role::Link, args)) => self.t.mk(TyKind::View(args[0])),
            _ => ty,
        }
    }
    pub(super) fn compact_value_at(
        &mut self,
        blob: AddressId,
        off: ValueId,
        w: ValueId,
        fty: TyId,
        n: NodeId,
    ) -> Option<AddressId> {
        let bare = self.bare(fty);
        match self.rep(bare) {
            Ok(Rep::Scalar(t)) => {
                let a = self.byte_at(blob, off, PlaceTy::Value(t), n)?;
                let v = self.read_bits(a, t, n);
                let to = self.new_slot(PlaceTy::Value(t), n);
                self.inst(
                    Inst::Store {
                        address: to,
                        value: v,
                    },
                    n,
                );
                Some(to)
            }
            Ok(Rep::None) => None,
            Ok(Rep::Place(id)) => {
                if self.plain_fields(bare).is_some()
                    || self.private_variant_cases(bare).is_some()
                    || matches!(self.t.kind(bare), TyKind::Array(..))
                {
                    let to = self.new_slot(PlaceTy::Declared(id), n);
                    self.decode_plain(blob, off, w, bare, to, n)?;
                    return Some(to);
                }
                self.gap(n, "this compact field is not built");
                None
            }
            Err(what) => {
                self.gap(n, what);
                None
            }
        }
    }
    pub(super) fn is_locator(&self, ty: TyId) -> bool {
        self.compact_adt(ty).is_some()
            || matches!(
                self.role_of(ty),
                Some((
                    Role::Text | Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan,
                    _
                ))
            )
    }
    pub(super) fn temporary_field(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let stepped = self.stepped_temporary.take() == Some(n);
        let (mut base, mut value) = self.temporary_base(self.kids(n)[0]);
        while let Some(payload) = self.holder_payload(base) {
            let (next, next_value) = self
                .payload_view_value(base, value, payload, n)
                .expect("a holder reads its payload");
            base = next;
            value = next_value;
        }
        if base == ERROR {
            return (ERROR, None);
        }
        let view = matches!(self.t.kind(base), TyKind::View(_));
        let inner = self.bare(base);
        let name = self.token_text(n);
        let (found, stable) = match self.t.kind(inner).clone() {
            TyKind::Adt(d, args) => {
                if self.require_visible_fields(d, n).is_err() {
                    return (ERROR, None);
                }
                let decl = &self.p.decls[d.index()];
                let stable = decl.repr == Repr::Region;
                let found = match &decl.body {
                    DeclBody::Record(fs) => fs
                        .iter()
                        .position(|f| f.name == name)
                        .map(|i| (i, subst(&mut self.t, fs[i].ty, &args))),
                    _ => None,
                };
                (found, stable)
            }
            _ => (None, false),
        };
        let Some((i, ft)) = found else {
            return self.gap_ty(n, "this field access is not built");
        };
        let owner = !view && !self.copies(inner);
        let compact = self.compact_adt(inner).is_some();
        let held = self.rep(base).ok().and_then(Rep::pointee);
        if !compact && held.is_none() {
            return self.gap_ty(n, "a field of this temporary is not built");
        }
        let ft = self.linked(ft);
        let ty = if (view || stable || owner)
            && !self.copies(ft)
            && !matches!(self.t.kind(ft), TyKind::View(_))
        {
            self.t.mk(TyKind::View(ft))
        } else {
            ft
        };
        let v = (|| {
            let v = value?;
            if !self.live() {
                return None;
            }
            let address = if compact {
                self.compact_field(v, inner, None, i as u32, n)?.0
            } else {
                let id = held?;
                let place = self.place_ty(ft, n)?;
                let at = self.fields_of(AddressBase::Value(v), id, n);
                self.address(AddressBase::Address(at), &[Step::Field(i as u32)], place, n)
            };
            match self.rep_at(ft, n)? {
                r @ Rep::Scalar(_) => {
                    let ty = r.ty(self.e)?;
                    Some(self.read_bits(address, ty, n))
                }
                Rep::Place(_) if ty != ft || stepped => Some(self.pointer(address, n)),
                Rep::Place(id) => {
                    let p = self.pointer(address, n);
                    Some(self.snapshot(p, id, n))
                }
                Rep::None => None,
            }
        })();
        self.project_descriptor(value, v, anchors::Component::Field(i as u32), ty);
        (ty, v)
    }

    pub(super) fn locator_step_cursor(
        &mut self,
        sequence: Option<(TyId, Option<ValueId>)>,
        elem: TyId,
        n: NodeId,
    ) -> Option<AddressId> {
        let (collection, Some(_)) = sequence? else {
            return None;
        };
        if !self.live()
            || !self.is_locator(elem)
            || !matches!(
                self.role_of(collection),
                Some((Role::SeqSpan | Role::IndexedSpan, _))
            )
        {
            return None;
        }
        let zero = self.konst(Ty::Scalar(Scalar::U64), 0, n);
        self.slot(scalar(Scalar::U64), zero, n)
    }

    pub(super) fn packed_span_cursor(
        &mut self,
        sequence: Option<(TyId, Option<ValueId>)>,
        n: NodeId,
    ) -> Option<(AddressId, ValueId, AddressId)> {
        let (collection, Some(header)) = sequence? else {
            return None;
        };
        if !self.live() {
            return None;
        }
        let Some((role @ (Role::FixedSpan | Role::SeqSpan | Role::IndexedSpan), _)) =
            self.role_of(collection)
        else {
            return None;
        };
        self.locator(header, n).and_then(|(blob, at, w)| {
            let bytes = if role == Role::FixedSpan {
                w
            } else {
                self.packed_add(w, w, n)
            };
            let first = self.packed_add(at, bytes, n);
            self.slot(scalar(Scalar::U64), Some(first), n)
                .map(|slot| (blob, w, slot))
        })
    }

    pub(super) fn locator_step_element(
        &mut self,
        pointer: ValueId,
        elem: TyId,
        cursor: AddressId,
        n: NodeId,
    ) -> Option<AddressId> {
        let input = self.pointer_row(pointer)?;
        let output = self.place_row(self.bare(elem), "a sequence element requires a locator", n)?;
        let to = self.new_slot(PlaceTy::Declared(output), n);
        let from = self.address(
            AddressBase::Value(pointer),
            &[],
            PlaceTy::Declared(input),
            n,
        );
        let signature = self.e.sig(Signature::new(
            vec![
                Param::Address {
                    place: PlaceTy::Declared(input),
                    loan: Loan::View,
                },
                Param::Address {
                    place: PlaceTy::Value(Ty::Scalar(Scalar::U64)),
                    loan: Loan::Mut,
                },
            ],
            vec![],
            Some(output),
        ));
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Address(to), Arg::Address(from), Arg::Address(cursor)],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(hirsel_core_ir::RtOp::LocatorStep { input, output }),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(to)
    }
}

impl Emitter {
    pub(crate) fn blob_carrier_row(&mut self) -> TypeId {
        crate::layout::blob_row(
            &mut self.module.types,
            &mut self.types,
            crate::layout::Blob::View,
        )
    }
    pub(super) fn blob_buffer_row(&mut self) -> TypeId {
        crate::layout::blob_row(
            &mut self.module.types,
            &mut self.types,
            crate::layout::Blob::Buffer,
        )
    }
}
