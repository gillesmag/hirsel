//! MEM-17's own copy, `$clone[T](from, to)`, derived from
//! `T`'s layout recipe like the key glue.
//!
//! The copy starts as `T`'s bytes and then replaces each own part in place, depth
//! first: a `List` or `String` gets a new block of capacity equal to its length, a `Box`
//! a new node, a counted edge one more holder. Each block is admitted when the walk
//! reaches it, before what it holds (T1.5). A refusal raises `Capacity` (MEM-21), and its
//! cleanup drops what this copy already holds in reverse. Until a part is replaced the
//! copy's bytes still name the original's blocks, so nothing drops a part that was not
//! replaced.
//!
//! A core row whose storage is not its structure (a `Deque`'s slots, a `Map`'s index)
//! declares its own copy, `clone[..](x: T) { .. }` (`Shape::clone`): the row's `$clone` is its
//! byte copy and then that body, at any depth, never a walk of its fields.
use super::key_glue::{
    Code, Derive, KeyOp, byte_storage_ptr, decl_ptr, field_place_ty, node_ptr, seq_wrapper_row,
    storage_ptr,
};
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_layout::{Body as ShapeBody, FieldTy};

mod walk;
pub(super) use walk::owned_edges;

impl Derive<'_> {
    // Slot kernels describe their live set outside the structural fields. The
    // core clone hook must own that walk, including inside a containing value.
    fn structural_clone_allowed(&self, ty: TypeId, allow_hooks: bool) -> Result<(), &'static str> {
        fn row(
            types: &[hirsel_core_layout::Row],
            id: u32,
            seen: &mut Vec<u32>,
            allow_hooks: bool,
        ) -> bool {
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            let shape = &types[id as usize];
            if shape.clone.is_some() {
                return !allow_hooks;
            }
            let slots = shape.name.starts_with("core@1/")
                && shape
                    .name
                    .split('[')
                    .next()
                    .is_some_and(|n| n.ends_with("/Slots"));
            if slots
                || shape.finalizer.is_some() && shape.repr != hirsel_core_layout::Repr::Resource
            {
                return true;
            }
            match &shape.body {
                ShapeBody::Record(fs) => fs.iter().any(|f| field(types, &f.ty, seen, allow_hooks)),
                ShapeBody::Variant(cs) => cs.iter().any(|c| {
                    c.fields
                        .iter()
                        .any(|f| field(types, &f.ty, seen, allow_hooks))
                }),
            }
        }
        fn field(
            types: &[hirsel_core_layout::Row],
            ty: &FieldTy,
            seen: &mut Vec<u32>,
            allow_hooks: bool,
        ) -> bool {
            match ty {
                FieldTy::Inline(t)
                | FieldTy::Box(t)
                | FieldTy::Rc(t)
                | FieldTy::Arc(t)
                | FieldTy::Shared(t)
                | FieldTy::RegionRef(t)
                | FieldTy::Link(t) => row(types, t.0, seen, allow_hooks),
                FieldTy::Seq(x)
                | FieldTy::Columns(x)
                | FieldTy::Array(x, _)
                | FieldTy::View(x)
                | FieldTy::FixedSpan(x)
                | FieldTy::SeqSpan(x)
                | FieldTy::IndexedSpan(x)
                | FieldTy::Locator(x) => field(types, x, seen, allow_hooks),
                FieldTy::Map(k, v) => {
                    field(types, k, seen, allow_hooks) || field(types, v, seen, allow_hooks)
                }
                FieldTy::Scalar(_)
                | FieldTy::Vector(_)
                | FieldTy::Ptr(_)
                | FieldTy::Descriptor(_)
                | FieldTy::CodeSlot(_)
                | FieldTy::Fn(_)
                | FieldTy::OwnFn(_)
                | FieldTy::ScopedFn(_)
                | FieldTy::Dest
                | FieldTy::Writer
                | FieldTy::Code(_)
                | FieldTy::Handle(_)
                | FieldTy::Text
                | FieldTy::FrozenBytes => false,
            }
        }
        if row(&self.module.types, ty.0, &mut vec![], allow_hooks) {
            Err("core-declared clone bodies for slot storage and core finalizers are not built")
        } else {
            Ok(())
        }
    }

    pub(super) fn clone_function(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        from: ValueId,
        to: ValueId,
    ) -> Result<(), &'static str> {
        self.structural_clone_allowed(ty, true)?;
        if self.module.types[ty.index()].repr == LRepr::Region {
            // A clone keeps the regions of its region parts (MEM-17): a region value,
            // a root or an element of a cloned container, is copied as its holder,
            // the block pointer, and its block is shared, not copied (FORM #117).
            let size = c.field_size(&FieldTy::RegionRef(TypeRef(ty.0)));
            copy_value(c, to, from, size);
            ret(c, &[]);
            return Ok(());
        }
        if !walk::owned_component(self.module, ty).is_empty() {
            // A type that owns itself is copied in constant stack (FAIL-17).
            return self.clone_walk(c, ty, from, to);
        }
        let size = c.field_size(&FieldTy::Inline(TypeRef(ty.0)));
        copy_value(c, to, from, size);
        if let Some(f) = self.module.types[ty.index()].clone {
            let f = FuncId(f.0);
            let signature = self.module.functions[f.index()].signature;
            let args = PoolRange::push(&mut c.body.pools.args, [Arg::Value(from), Arg::Value(to)]);
            let results = PoolRange::push(&mut c.body.pools.values, []);
            let call = CallId(c.body.calls.len() as u32);
            c.body.calls.push(CallSite {
                callee: Callee::Direct(f),
                signature,
                args,
                results,
                fail: None,
                cold: false,
            });
            c.inst(Inst::Call { call });
            ret(c, &[]);
            return Ok(());
        }
        let fail = c.block(&[]);
        self.clone_parts(c, ty, from, to, fail)?;
        ret(c, &[]);
        c.start(fail);
        c.end(Terminator::Propagate);
        Ok(())
    }
    /// A box's charge is its target's logical size rounded up to 8 (MEM-24).
    fn box_charge(&self, t: TypeId) -> u64 {
        let (repr, recipe) = (self.module.types[t.index()].repr, &self.recipes[t.index()]);
        let logical = held_size(repr, recipe, true).expect("a boxed target has a logical size");
        round8(logical)
    }
    /// The charge of `count` elements of `item` in a List block: their logical
    /// sizes, rounded up to 8 (MEM-24), never their native strides.
    fn seq_charge(&self, c: &mut Code, item: &FieldTy, count: ValueId) -> ValueId {
        let logical = hirsel_core_layout::field_size(&self.module.types, &self.recipes, item).2;
        let l = c.constant(logical);
        let units = c.mul(count, l);
        round8_value(c, units)
    }
    /// Whether a value of `field` holds an own or counted part (seen breaks a cycle).
    fn owns(&self, field: &FieldTy, seen: &mut Vec<u32>) -> bool {
        match field {
            FieldTy::Seq(_)
            | FieldTy::Columns(_)
            | FieldTy::FrozenBytes
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::Map(..)
            | FieldTy::OwnFn(_) => true,
            FieldTy::Array(item, _) => self.owns(item, seen),
            FieldTy::Inline(t) => {
                if self.module.types[t.0 as usize].clone.is_some() {
                    return true;
                }
                if seen.contains(&t.0) {
                    return false;
                }
                seen.push(t.0);
                let body = self.module.types[t.0 as usize].body.clone();
                match body {
                    ShapeBody::Record(fs) => fs.iter().any(|f| self.owns(&f.ty, seen)),
                    ShapeBody::Variant(cs) => cs
                        .iter()
                        .any(|c| c.fields.iter().any(|f| self.owns(&f.ty, seen))),
                }
            }
            _ => false,
        }
    }
    /// Replace the own parts of the copy at `to` of the `ty` at `from`; on a refusal
    /// drop the parts replaced so far and go on to the cleanup `fail`.
    fn clone_parts(
        &mut self,
        c: &mut Code,
        ty: TypeId,
        from: ValueId,
        to: ValueId,
        fail: BlockId,
    ) -> Result<(), &'static str> {
        let places = [from, to].map(|p| c.address(p, PlaceTy::Declared(ty)));
        match self.module.types[ty.index()].body.clone() {
            ShapeBody::Record(fs) => self.clone_fields(c, &fs, places, None, fail),
            ShapeBody::Variant(cs) => {
                let tag = c.value(Ty::Scalar(Scalar::U32));
                c.inst(Inst::Case {
                    result: tag,
                    address: places[0],
                });
                let done = c.block(&[]);
                let mut arms = vec![];
                for i in 0..cs.len() {
                    let target = c.block(&[]);
                    arms.push(hirsel_core_ir::SwitchArm {
                        value: i as u64,
                        edge: c.edge(target, &[]),
                    });
                }
                let otherwise = arms.last().unwrap().edge;
                let range = PoolRange::push(
                    &mut c.body.pools.arms,
                    arms[..arms.len() - 1].iter().copied(),
                );
                c.end(Terminator::Switch {
                    value: tag,
                    arms: range,
                    otherwise,
                });
                for (i, case) in cs.into_iter().enumerate() {
                    c.start(c.body.edges[arms[i].edge.index()].target);
                    self.clone_fields(c, &case.fields, places, Some(i as u32), fail)?;
                    c.jump(done, &[]);
                }
                c.start(done);
                Ok(())
            }
        }
    }
    /// A refusal at field k drops fields k-1 down to 0 before `fail`.
    fn clone_fields(
        &mut self,
        c: &mut Code,
        fields: &[hirsel_core_layout::Field],
        places: [AddressId; 2],
        case: Option<u32>,
        fail: BlockId,
    ) -> Result<(), &'static str> {
        let mut undo = fail;
        for (i, field) in fields.iter().enumerate() {
            let f = &field.ty;
            if !self.owns(f, &mut vec![]) {
                continue;
            }
            let x =
                c.project_field_addr(self.module, &mut self.recipes, places[0], case, i as u32, f)?;
            let y =
                c.project_field_addr(self.module, &mut self.recipes, places[1], case, i as u32, f)?;
            self.clone_field(c, f, x, y, undo)?;
            // A later refusal drops this field, then what came before it.
            let next = c.block(&[]);
            let here = detour(c);
            c.start(next);
            self.drop_field(c, f, y)?;
            c.jump(undo, &[]);
            c.start(here);
            undo = next;
        }
        Ok(())
    }
    fn clone_work(
        &mut self,
        c: &mut Code,
        work: hirsel_core_ids::work_steps::Work,
        units: ValueId,
        fail: BlockId,
    ) {
        let shift = c.constant(u64::from(work.shift));
        let weight = c.constant(work.weight);
        self.runtime_with_failure(
            c,
            hirsel_core_ir::RtOp::WorkSteps,
            &[units, shift, weight],
            Some(fail),
        );
    }

    fn clone_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        from: AddressId,
        to: AddressId,
        fail: BlockId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Inline(t) => {
                let f = self.function(TypeId(t.0), KeyOp::Clone)?;
                self.call_checked(c, f, from, to, fail, None);
            }
            FieldTy::Box(t) => {
                let t = TypeId(t.0);
                // MEM-30 work steps: a node is one clone item, charged alone.
                let one = c.constant(1);
                self.clone_work(c, table::CLONE_ITEM, one, fail);
                let charge = self.box_charge(t);
                let charged = c.constant(charge);
                let size = c.field_size(&FieldTy::Inline(TypeRef(t.0)));
                let kind = AllocKind::own(field.clone());
                let block = alloc_kind(self.module, c, kind, charged, AllocSize::Bytes(size), fail);
                let f = self.function(t, KeyOp::Clone)?;
                let nty = node_ptr(self.module, field.clone());
                let old = c.read_at(from, nty);
                let x = c.address(old, PlaceTy::Declared(t));
                let y = c.address(block, PlaceTy::Declared(t));
                self.call_checked(c, f, x, y, fail, Some((block, charge)));
                c.store_at(to, block);
            }
            FieldTy::Rc(_) | FieldTy::Arc(_) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(from, nty);
                c.inst(Inst::Share {
                    node,
                    kind: counted(field),
                });
            }
            FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(from, nty);
                self.runtime(
                    c,
                    hirsel_core_ir::RtOp::SharedShare { item: TypeId(t.0) },
                    &[node],
                );
            }
            FieldTy::Seq(_) if hirsel_core_layout::storage_free(&self.module.types, field) => {
                let data_ty = storage_ptr(self.module, field.clone());
                let null = c.value(data_ty);
                c.inst(Inst::Const {
                    result: null,
                    bits: 0,
                });
                let d_at = c.seq_word(to, SeqWord::Data, data_ty);
                c.store_at(d_at, null);
                let cap = c.seq_word(to, SeqWord::Cap, Ty::Scalar(Scalar::U64));
                let unlimited = c.constant(u64::MAX);
                c.store_at(cap, unlimited);
            }
            FieldTy::Seq(_) | FieldTy::FrozenBytes => {
                let u = Ty::Scalar(Scalar::U64);
                let is_frozen = matches!(field, FieldTy::FrozenBytes);
                let data_ty = if is_frozen {
                    byte_storage_ptr(self.module)
                } else {
                    storage_ptr(self.module, field.clone())
                };
                let done = c.block(&[]);
                let byte = FieldTy::Scalar(Scalar::U8);
                let (item, len) = if let FieldTy::Seq(item) = field {
                    (&**item, c.read_seq_word(from, SeqWord::Len, u))
                } else {
                    let at = c.const_byte_addr(AddressBase::Address(from), 8, PlaceTy::Value(u));
                    let meta = c.read_at(at, u);
                    // A native static carrier is immutable and owns no charge.
                    // The evaluator's charged static carrier takes the copy path.
                    let shareable = self
                        .runtime(c, hirsel_core_ir::RtOp::ShareStaticFrozen, &[meta])
                        .expect("share returns a bool");
                    let (share, copy) = (c.block(&[]), c.block(&[]));
                    c.branch(shareable, share, copy);
                    c.start(share);
                    let carrier_bytes = c.constant(24);
                    copy_addr(c, to, from, carrier_bytes);
                    c.jump(done, &[]);
                    c.start(copy);
                    let one = c.constant(1);
                    let tag = c.binary(BinaryOp::BitAnd, meta, one);
                    let zero = c.constant(0);
                    let static_data = c.compare(CompareOp::Ne, tag, zero);
                    let (static_len, heap_len, join) = (c.block(&[]), c.block(&[]), c.block(&[u]));
                    c.branch(static_data, static_len, heap_len);
                    c.start(static_len);
                    let at = c.const_byte_addr(AddressBase::Address(from), 16, PlaceTy::Value(u));
                    let len = c.read_at(at, u);
                    c.jump(join, &[len]);
                    c.start(heap_len);
                    let len = c.binary(BinaryOp::Shr, meta, one);
                    c.jump(join, &[len]);
                    c.start(join);
                    (&byte, c.params(join)[0])
                };
                let zero = c.constant(0);
                let empty = c.compare(CompareOp::Eq, len, zero);
                let (none, some) = (c.block(&[]), c.block(&[]));
                c.branch(empty, none, some);
                // An empty copy allocates nothing (budgets.md).
                c.start(none);
                let null = c.value(data_ty);
                c.inst(Inst::Const {
                    result: null,
                    bits: 0,
                });
                if is_frozen {
                    let d_at =
                        c.const_byte_addr(AddressBase::Address(to), 0, PlaceTy::Value(data_ty));
                    c.store_at(d_at, null);
                    let meta = c.const_byte_addr(AddressBase::Address(to), 8, PlaceTy::Value(u));
                    c.store_at(meta, zero);
                    let cap = c.const_byte_addr(AddressBase::Address(to), 16, PlaceTy::Value(u));
                    c.store_at(cap, zero);
                } else {
                    let d_at = c.seq_word(to, SeqWord::Data, data_ty);
                    c.store_at(d_at, null);
                    let cap = c.seq_word(to, SeqWord::Cap, u);
                    c.store_at(cap, zero);
                }
                c.jump(done, &[]);
                c.start(some);
                // The block holds `len` native strides and is charged `len` logical
                // sizes (MEM-24), as a List's own growth charges it.
                // MEM-30 work steps, before the block is admitted: its logical
                // bytes, and one unit per element that owns a part of its own.
                let logical =
                    hirsel_core_layout::field_size(&self.module.types, &self.recipes, item).2;
                let logical = c.constant(logical);
                let units = c.mul(len, logical);
                self.clone_work(c, table::COPY, units, fail);
                if self.owns(item, &mut vec![]) {
                    self.clone_work(c, table::CLONE_ITEM, len, fail);
                }
                let k = c.field_size(item);
                let bytes = c.mul(len, k);
                let charge = self.seq_charge(c, item, len);
                let kind = AllocKind::own(FieldTy::Seq(Box::new(item.clone())));
                let block =
                    alloc_kind(self.module, c, kind, charge, AllocSize::Capacity(len), fail);
                let old = if is_frozen {
                    let a =
                        c.const_byte_addr(AddressBase::Address(from), 0, PlaceTy::Value(data_ty));
                    c.read_at(a, data_ty)
                } else {
                    c.read_seq_word(from, SeqWord::Data, data_ty)
                };
                copy_value(c, block, old, bytes);
                if is_frozen {
                    let d_at =
                        c.const_byte_addr(AddressBase::Address(to), 0, PlaceTy::Value(data_ty));
                    c.store_at(d_at, block);
                    let meta = c.const_byte_addr(AddressBase::Address(to), 8, PlaceTy::Value(u));
                    let two = c.constant(2);
                    let length = c.mul(len, two);
                    c.store_at(meta, length);
                    let cap = c.const_byte_addr(AddressBase::Address(to), 16, PlaceTy::Value(u));
                    c.store_at(cap, len);
                } else {
                    let d_at = c.seq_word(to, SeqWord::Data, data_ty);
                    c.store_at(d_at, block);
                    let cap = c.seq_word(to, SeqWord::Cap, u);
                    c.store_at(cap, len);
                }
                if self.owns(item, &mut vec![]) {
                    // A refusal inside drops the elements already copied, then the block.
                    self.each(
                        c,
                        item,
                        AddressBase::Value(old),
                        AddressBase::Value(block),
                        len,
                        Some((block, charge)),
                        fail,
                    )?;
                }
                c.jump(done, &[]);
                c.start(done);
            }
            // A copy holds `len` rows at capacity `len`, each column at its own
            // base, and is charged as `List[T]`'s copy (MEM-24). Rows that own
            // nothing are their bytes; a clone of owning rows is not built.
            FieldTy::Columns(row) if self.owns(row, &mut vec![]) => {
                return Err("a clone of a Columns whose rows own storage is not built");
            }
            FieldTy::Columns(row) => {
                let u = Ty::Scalar(Scalar::U64);
                let data_ty = storage_ptr(self.module, field.clone());
                let len = c.read_seq_word(from, SeqWord::Len, u);
                let old_cap = c.read_seq_word(from, SeqWord::Cap, u);
                let zero = c.constant(0);
                let empty = c.compare(CompareOp::Eq, len, zero);
                let (none, some, done) = (c.block(&[]), c.block(&[]), c.block(&[]));
                c.branch(empty, none, some);
                c.start(none);
                let null = c.value(data_ty);
                c.inst(Inst::Const {
                    result: null,
                    bits: 0,
                });
                let d_at = c.seq_word(to, SeqWord::Data, data_ty);
                c.store_at(d_at, null);
                let cap = c.seq_word(to, SeqWord::Cap, u);
                c.store_at(cap, zero);
                c.jump(done, &[]);
                c.start(some);
                let strides: Vec<ValueId> = hirsel_core_layout::columns(&self.module.types, row)
                    .into_iter()
                    .map(|k| c.field_size(k))
                    .collect();
                let logical =
                    hirsel_core_layout::field_size(&self.module.types, &self.recipes, row).2;
                let logical = c.constant(logical);
                let units = c.mul(len, logical);
                self.clone_work(c, table::COPY, units, fail);
                let charge = self.seq_charge(c, row, len);
                let kind = AllocKind::own(field.clone());
                let block =
                    alloc_kind(self.module, c, kind, charge, AllocSize::Capacity(len), fail);
                let old = c.read_seq_word(from, SeqWord::Data, data_ty);
                let (mut from_base, mut to_base) = (zero, zero);
                for &s in &strides {
                    let column = c.mul(len, s);
                    let source = c.byte_addr(
                        AddressBase::Value(old),
                        from_base,
                        PlaceTy::Value(Ty::Scalar(Scalar::U8)),
                    );
                    let target = c.byte_addr(
                        AddressBase::Value(block),
                        to_base,
                        PlaceTy::Value(Ty::Scalar(Scalar::U8)),
                    );
                    c.inst(Inst::Copy {
                        to: target,
                        from: source,
                        bytes: column,
                    });
                    let old_column = c.mul(old_cap, s);
                    let old_column = round8_value(c, old_column);
                    from_base = c.binary(BinaryOp::Add, from_base, old_column);
                    let new_column = round8_value(c, column);
                    to_base = c.binary(BinaryOp::Add, to_base, new_column);
                }
                let d_at = c.seq_word(to, SeqWord::Data, data_ty);
                c.store_at(d_at, block);
                let cap = c.seq_word(to, SeqWord::Cap, u);
                c.store_at(cap, len);
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Array(item, n) => {
                let len = c.constant(*n);
                self.each(
                    c,
                    item,
                    AddressBase::Address(from),
                    AddressBase::Address(to),
                    len,
                    None,
                    fail,
                )?;
            }
            FieldTy::Map(..) => return Err("a clone of a Map is not built"),
            FieldTy::OwnFn(_) => return Err("a clone of an owning closure is not built"),
            _ => {}
        }
        Ok(())
    }
    /// Clone each of `len` items at `from` into `to`; a refusal at item i drops items
    /// i-1 down to 0, frees the block `to` charged `free` when it is new, and goes on
    /// to the cleanup `undo`.
    #[allow(clippy::too_many_arguments)]
    fn each(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        from: AddressBase,
        to: AddressBase,
        len: ValueId,
        free: Option<(ValueId, ValueId)>,
        undo: BlockId,
    ) -> Result<(), &'static str> {
        let zero = c.constant(0);
        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[zero]);
        c.start(head);
        let i = c.params(head)[0];
        let on = c.compare(CompareOp::Lt, i, len);
        c.branch(on, body, done);
        c.start(body);
        let stride = c.field_size(item);
        let at = c.mul(i, stride);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let x = c.byte_addr(from, at, place);
        let y = c.byte_addr(to, at, place);
        let fail = c.block(&[]);
        self.clone_field(c, item, x, y, fail)?;
        let one = c.constant(1);
        let next = c.binary(BinaryOp::Add, i, one);
        c.jump(head, &[next]);
        c.start(fail);
        self.drop_items(c, item, to, i)?;
        if let Some((block, charge)) = free {
            c.inst(Inst::Free { block, charge });
        }
        c.jump(undo, &[]);
        c.start(done);
        Ok(())
    }
    /// Drop the first `count` items at `at`, last first.
    fn drop_items(
        &mut self,
        c: &mut Code,
        item: &FieldTy,
        at: AddressBase,
        count: ValueId,
    ) -> Result<(), &'static str> {
        let head = c.block(&[Ty::Scalar(Scalar::U64)]);
        let body = c.block(&[]);
        let done = c.block(&[]);
        c.jump(head, &[count]);
        c.start(head);
        let i = c.params(head)[0];
        let zero = c.constant(0);
        let on = c.compare(CompareOp::Gt, i, zero);
        c.branch(on, body, done);
        c.start(body);
        let one = c.constant(1);
        let j = c.binary(BinaryOp::Sub, i, one);
        let stride = c.field_size(item);
        let off = c.mul(j, stride);
        let place = field_place_ty(self.module, &mut self.recipes, item)?;
        let p = c.byte_addr(at, off, place);
        self.drop_field(c, item, p)?;
        c.jump(head, &[j]);
        c.start(done);
        Ok(())
    }
    /// Clean a complete copy of `field` at `at`.
    fn drop_field(
        &mut self,
        c: &mut Code,
        field: &FieldTy,
        at: AddressId,
    ) -> Result<(), &'static str> {
        match field {
            FieldTy::Inline(t) => {
                c.inst(Inst::Drop {
                    address: at,
                    ty: TypeId(t.0),
                    fail: None,
                });
            }
            FieldTy::Box(t) => {
                let t = TypeId(t.0);
                let nty = node_ptr(self.module, field.clone());
                let block = c.read_at(at, nty);
                let address = c.address(block, PlaceTy::Declared(t));
                c.inst(Inst::Drop {
                    address,
                    ty: t,
                    fail: None,
                });
                let charge = c.constant(self.box_charge(t));
                c.inst(Inst::Free { block, charge });
            }
            FieldTy::Shared(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(at, nty);
                self.runtime(
                    c,
                    hirsel_core_ir::RtOp::SharedRelease { item: TypeId(t.0) },
                    &[node],
                );
            }
            FieldTy::Rc(t) | FieldTy::Arc(t) => {
                let nty = node_ptr(self.module, field.clone());
                let node = c.read_at(at, nty);
                c.inst(Inst::Release {
                    node,
                    kind: counted(field),
                    ty: TypeId(t.0),
                });
            }
            FieldTy::Seq(_) if hirsel_core_layout::storage_free(&self.module.types, field) => {}
            FieldTy::Seq(_) | FieldTy::FrozenBytes => {
                // A completed FrozenBytes clone owns heap backing.
                let is_frozen = matches!(field, FieldTy::FrozenBytes);
                let byte = FieldTy::Scalar(Scalar::U8);
                let item = if let FieldTy::Seq(item) = field {
                    &**item
                } else {
                    &byte
                };
                let u = Ty::Scalar(Scalar::U64);
                let data_ty = if is_frozen {
                    byte_storage_ptr(self.module)
                } else {
                    storage_ptr(self.module, field.clone())
                };
                let (block, cap) = if is_frozen {
                    let b = c.const_byte_addr(AddressBase::Address(at), 0, PlaceTy::Value(data_ty));
                    let cp = c.const_byte_addr(AddressBase::Address(at), 16, PlaceTy::Value(u));
                    (c.read_at(b, data_ty), c.read_at(cp, u))
                } else {
                    (
                        c.read_seq_word(at, SeqWord::Data, data_ty),
                        c.read_seq_word(at, SeqWord::Cap, u),
                    )
                };
                let zero = c.constant(0);
                let held = c.compare(CompareOp::Ne, cap, zero);
                let (yes, done) = (c.block(&[]), c.block(&[]));
                c.branch(held, yes, done);
                c.start(yes);
                if self.owns(item, &mut vec![]) {
                    let len = c.read_seq_word(at, SeqWord::Len, u);
                    self.drop_items(c, item, AddressBase::Value(block), len)?;
                }
                let charge = self.seq_charge(c, item, cap);
                c.inst(Inst::Free { block, charge });
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Columns(row) if self.owns(row, &mut vec![]) => {
                return Err("a clone of a Columns whose rows own storage is not built");
            }
            FieldTy::Columns(row) => {
                let data_ty = storage_ptr(self.module, field.clone());
                let block = c.read_seq_word(at, SeqWord::Data, data_ty);
                let cap = c.read_seq_word(at, SeqWord::Cap, Ty::Scalar(Scalar::U64));
                let zero = c.constant(0);
                let held = c.compare(CompareOp::Ne, cap, zero);
                let (yes, done) = (c.block(&[]), c.block(&[]));
                c.branch(held, yes, done);
                c.start(yes);
                let charge = self.seq_charge(c, row, cap);
                c.inst(Inst::Free { block, charge });
                c.jump(done, &[]);
                c.start(done);
            }
            FieldTy::Array(item, n) => {
                let n = c.constant(*n);
                self.drop_items(c, item, AddressBase::Address(at), n)?;
            }
            _ => {}
        }
        Ok(())
    }
    /// Call `$clone`; its failure frees `block` (when the copy was going into a new
    /// node) and goes on to the cleanup `fail`.
    fn call_checked(
        &self,
        c: &mut Code,
        f: FuncId,
        from: AddressId,
        to: AddressId,
        fail: BlockId,
        block: Option<(ValueId, u64)>,
    ) {
        let signature = self.module.functions[f.index()].signature;
        let fail = match block {
            None => fail,
            Some((block, charge)) => {
                let undo = c.block(&[]);
                let here = detour(c);
                c.start(undo);
                let charge = c.constant(charge);
                c.inst(Inst::Free { block, charge });
                c.jump(fail, &[]);
                c.start(here);
                undo
            }
        };
        let args = PoolRange::push(
            &mut c.body.pools.args,
            [Arg::Address(from), Arg::Address(to)],
        );
        let results = PoolRange::push(&mut c.body.pools.values, []);
        let call = CallId(c.body.calls.len() as u32);
        c.body.calls.push(CallSite {
            callee: Callee::Direct(f),
            signature,
            args,
            results,
            fail: Some(fail),
            cold: false,
        });
        c.inst(Inst::Call { call });
    }
}

fn counted(field: &FieldTy) -> hirsel_core_ir::Counted {
    match field {
        FieldTy::Arc(_) => hirsel_core_ir::Counted::Arc,
        _ => hirsel_core_ir::Counted::Rc,
    }
}
fn round8(n: u64) -> u64 {
    n.div_ceil(8) * 8
}
fn round8_value(c: &mut Code, bytes: ValueId) -> ValueId {
    let seven = c.constant(7);
    let up = c.binary(BinaryOp::Add, bytes, seven);
    let mask = c.constant(!7);
    c.binary(BinaryOp::BitAnd, up, mask)
}
/// End the open block with a jump to a new one and return it, so another block can be
/// written before the walk goes on there.
fn detour(c: &mut Code) -> BlockId {
    let here = c.block(&[]);
    c.jump(here, &[]);
    here
}
fn ret(c: &mut Code, values: &[ValueId]) {
    let returns = PoolRange::push(&mut c.body.pools.values, values.iter().copied());
    c.end(Terminator::Return(returns));
}
fn copy_addr(c: &mut Code, to: AddressId, from: AddressId, bytes: ValueId) {
    c.inst(Inst::Copy { to, from, bytes });
}
fn copy_value(c: &mut Code, to: ValueId, from: ValueId, bytes: ValueId) {
    let to = c.address(to, PlaceTy::Value(Ty::Scalar(Scalar::U8)));
    let from = c.address(from, PlaceTy::Value(Ty::Scalar(Scalar::U8)));
    c.inst(Inst::Copy { to, from, bytes });
}
fn alloc_result_ty(module: &mut Module, kind: &AllocKind) -> Ty {
    match kind {
        AllocKind::Own { edge } => match edge.as_ref() {
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => {
                storage_ptr(module, (**edge).clone())
            }
            other => node_ptr(module, other.clone()),
        },
        AllocKind::Region => byte_storage_ptr(module),
        AllocKind::Resource { ty, .. } => node_ptr(module, FieldTy::Inline(*ty)),
        AllocKind::Environment { ty } => {
            super::key_glue::ptr_ty(module, Pointee::Env(TypeId(ty.0)))
        }
    }
}
/// Admit from the current limit. A refusal raises `Capacity` with cleanup `fail`.
fn alloc_kind(
    module: &mut Module,
    c: &mut Code,
    kind: AllocKind,
    charge: ValueId,
    size: AllocSize,
    fail: BlockId,
) -> ValueId {
    let ty = alloc_result_ty(module, &kind);
    let result = c.value(ty);
    let available = c.value(Ty::Scalar(Scalar::U64));
    c.inst(Inst::Alloc {
        result,
        available,
        region_entry: None,
        kind,
        place: AllocPlace::Current,
        charge,
        overflow: None,
        size,
        align: 8,
    });
    let null = c.value(ty);
    c.inst(Inst::Const {
        result: null,
        bits: 0,
    });
    let admitted = c.compare(CompareOp::Ne, result, null);
    let (yes, no) = (c.block(&[]), c.block(&[]));
    c.branch(admitted, yes, no);
    c.start(no);
    c.end(Terminator::Raise {
        cause: hirsel_core_ir::RaiseCause::Capacity {
            requested: charge,
            available,
        },
        cleanup: Some(fail),
    });
    c.start(yes);
    result
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// The address of the first part matching `u`, starting at the source
    /// place and walking through holder payloads outermost first (MEM-17).
    fn clone_part(
        &mut self,
        mut part: TyId,
        u: TyId,
        mut at: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        loop {
            if part == u {
                return Some(at);
            }
            let TyKind::Adt(d, xs) = self.t.kind(part).clone() else {
                break;
            };
            let role = self.p.decls[d.index()].role;
            let inner_ty = self.bare(xs[0]);
            let inner_row = self.e.type_row(self.p, &mut self.t, inner_ty)?;
            let inner_ref = TypeRef(inner_row.0);
            let (edge, counted) = match role {
                Some(Role::Box) => (FieldTy::Box(inner_ref), false),
                Some(Role::Rc) => (FieldTy::Rc(inner_ref), true),
                Some(Role::Arc) => (FieldTy::Arc(inner_ref), true),
                Some(Role::Shared) => (FieldTy::Shared(inner_ref), true),
                _ => break,
            };
            let node_ty = self.e.node_ptr(edge);
            let holder = self.address(AddressBase::Value(at), &[], PlaceTy::Value(node_ty), n);
            let block = self.read_bits(holder, node_ty, n);
            let payload = if counted {
                self.address(
                    AddressBase::Value(block),
                    &[Step::Field(1)],
                    PlaceTy::Declared(inner_row),
                    n,
                )
            } else {
                self.address(
                    AddressBase::Value(block),
                    &[],
                    PlaceTy::Declared(inner_row),
                    n,
                )
            };
            at = self.pointer(payload, n);
            part = inner_ty;
        }
        unreachable!("MEM-17 matches a clone to its expected type before lowering")
    }
    pub(super) fn clone_value(
        &mut self,
        x: TyId,
        v: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let x = self.bare(x);
        let u = self.bare(result);
        let rep = self.rep_at(result, n)?;
        // MEM-30 work steps for the copy's own bytes; its parts charge in `$clone`.
        let size = self.layout_size(u, true, n)?;
        self.charge_work(table::COPY, size, n)?;
        let rid = match rep {
            Rep::None => return None,
            Rep::Scalar(_) if x == u => return Some(v),
            Rep::Scalar(ty) => {
                let at = self.clone_part(x, u, v, n)?;
                let from = self.address(AddressBase::Value(at), &[], PlaceTy::Value(ty), n);
                return Some(self.read_bits(from, ty, n));
            }
            Rep::Place(id) => id,
        };
        let at = self.clone_part(x, u, v, n)?;
        let (id, function, _) = self.key_function(KeyOp::Clone, u, n)?;
        // The target is lent as the glue's `mut` parameter is (#88): a value place
        // at a scalar-carried row, such as a field-less enum's tag. Keep the slot
        // declared at `rid` so the returned pointer keeps its declared pointee.
        let slot = self.new_slot(PlaceTy::Declared(rid), n);
        let mut_ty = scalar_abi::mut_place(&self.e.module.types, rid);
        let to = if mut_ty == PlaceTy::Declared(rid) {
            slot
        } else {
            self.address(AddressBase::Address(slot), &[], mut_ty, n)
        };
        let from = self.address(AddressBase::Value(at), &[], PlaceTy::Declared(id), n);
        let signature = self.e.source_signature(function);
        let fail = self.fail_to(n);
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Address(from), Arg::Address(to)],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Direct(function),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        if !self.live() {
            return None;
        }
        let value = Some(self.pointer(slot, n));
        self.temp(result, value);
        value
    }
}

#[cfg(test)]
mod kernel_clone_tests {
    use super::*;
    use hirsel_core_layout::{Carried, Field, FuncRef, Repr, Shape, TypeRef};

    #[test]
    fn every_clone_walk_gaps_on_kernel_storage_and_finalizers() {
        let field = |name: &str, ty| Field {
            name: name.into(),
            ty,
        };
        let row = |name: &str, fields, finalizer| {
            hirsel_core_layout::Row::new(Shape {
                presentation: Default::default(),
                name: name.into(),
                repr: Repr::Own,
                carried: Carried::Address,
                body: ShapeBody::Record(fields),
                finalizer,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            })
        };
        let mut base = Module::default();
        base.types = vec![
            row(
                "Plain",
                vec![field("x", FieldTy::Scalar(Scalar::U64))],
                None,
            ),
            row(
                "core@1/list/Slots[u64]",
                vec![field(
                    "raw",
                    FieldTy::Seq(Box::new(FieldTy::Scalar(Scalar::U64))),
                )],
                None,
            ),
            row(
                "RecursiveWrapper",
                vec![
                    field("self", FieldTy::Box(TypeRef(2))),
                    field(
                        "values",
                        FieldTy::Seq(Box::new(FieldTy::Inline(TypeRef(1)))),
                    ),
                ],
                None,
            ),
            row(
                "core@1/test/Guard",
                vec![field("x", FieldTy::Scalar(Scalar::U64))],
                Some(FuncRef(0)),
            ),
            row(
                "OrdinaryList",
                vec![field(
                    "raw",
                    FieldTy::Seq(Box::new(FieldTy::Inline(TypeRef(0)))),
                )],
                None,
            ),
        ];
        for ty in [1, 2, 3] {
            let error = super::super::key_glue::ensure(&mut base.clone(), TypeId(ty), KeyOp::Clone)
                .unwrap_err();
            assert_eq!(
                error,
                "core-declared clone bodies for slot storage and core finalizers are not built"
            );
        }
        super::super::key_glue::ensure(&mut base, TypeId(4), KeyOp::Clone).unwrap();
    }
}
