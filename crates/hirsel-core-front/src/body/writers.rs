//! MEM-4 streaming writers. `build_stream_in` admits one blob `{n @0, W @8, bytes @16}`
//! and keeps the build's state in a slot `{blob @0, used @8, end @16, W @24, failed @32}`:
//! `used` is the offset of the next byte, `end` is `16 + n`. A `Writer[U]` is a pointer
//! to its frame `{state @0, start @8, count @16, done @24, last @32}`: where its value
//! starts, the elements appended so far, whether it completed, and where the last
//! appended element starts. A `Text` or sequence writer
//! reserves its header (`W`, or `2W`) when it is made. A `Child[U]` is `{blob, start}`:
//! the destination's identity is its blob's address, and a child a callback returns is
//! accepted only from the completed frame handed to it. The first failed write marks
//! the build failed; every later write then fails, and so does the build, so a result
//! that is ignored never publishes a partly written value.
//! Failure sets `used = u64::MAX`, beyond every admitted blob's end.
//! The same reservation comparison then rejects every later write, even empty
//! ones, without polling the final build-error flag on the successful path.
//!
//! `build_in` (MEM-4) keeps the same state with a sixth word, the destination's identity
//! `id @40` (`rt.dest_id`), and `end` is `16 + min(n, cap of W)`, so one fit test also
//! keeps every count, link distance and the used prefix within `W` (MEM-9). A `Dest[T]`
//! is a pointer to that state. A put evaluates its literal's operands into pieces, checks
//! each link's identity, reserves the whole size and only then writes; one that does
//! not fit returns `Error(Overflow)` and leaves the state as it was. Its `Child[U]` is
//! `{id, at}`.
use super::*;
use hirsel_core_ir::{ArithMode, ArithOp, RaiseCause, RtOp};

mod literals;
mod text;

const HEAD: u64 = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Text,
    Seq,
    Indexed,
    Other,
}

/// The blocks a writer operation's failures go to, made when first used: `over` (no
/// parameters) writes `Error(Overflow)`; `failed` (a pointer to a `BuildError`) writes
/// that error.
/// One operand of a put, evaluated before anything is written (MEM-4), in field order.
enum Piece {
    /// A variant tag of this width and case.
    Tag(Scalar, u32),
    /// A plain packed value of this type and encoded size.
    Plain(TyId, ValueId, u64),
    /// The `String` a `Text` field copies.
    Text(ValueId),
    /// A `Child` a `Link` field refers to.
    Link(ValueId),
    /// An `Option[Child]` an `Option[Link]` field refers to, and that option's type.
    OptLink(ValueId, TyId),
}

#[derive(Default)]
struct Sinks {
    over: Option<BlockId>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    fn shape(&self, ty: TyId) -> Shape {
        match self.role_of(ty) {
            Some((Role::Text, _)) => Shape::Text,
            Some((Role::SeqSpan, _)) => Shape::Seq,
            Some((Role::IndexedSpan, _)) => Shape::Indexed,
            _ => Shape::Other,
        }
    }
    fn writer_state_type(&mut self, words: u64) -> TypeId {
        self.e.writer_state_row(words)
    }
    fn writer_state_ptr(&mut self, words: u64) -> Ty {
        let row = self.writer_state_type(words);
        self.e.decl_ptr(row)
    }
    fn writer_state_slot(&mut self, words: u64, n: NodeId) -> AddressId {
        let row = self.writer_state_type(words);
        self.new_slot(PlaceTy::Declared(row), n)
    }
    fn writer_state_address(
        &mut self,
        pointer: ValueId,
        offset: u64,
        t: Ty,
        n: NodeId,
    ) -> Option<AddressId> {
        let Some(Pointee::Place(PlaceTy::Declared(row))) =
            self.e.pointee_of(self.b.values[pointer.index()]).cloned()
        else {
            return None;
        };
        let root = self.address(AddressBase::Value(pointer), &[], PlaceTy::Declared(row), n);
        Some(self.address(
            AddressBase::Address(root),
            &[Step::Field((offset / 8) as u32)],
            PlaceTy::Value(t),
            n,
        ))
    }
    fn state_blob(&mut self, state: ValueId, n: NodeId) -> Option<AddressId> {
        let Some(Pointee::Place(PlaceTy::Declared(row))) =
            self.e.pointee_of(self.b.values[state.index()]).cloned()
        else {
            return None;
        };
        let blob_row = self.e.blob_buffer_row();
        let root = self.address(AddressBase::Value(state), &[], PlaceTy::Declared(row), n);
        Some(self.address(
            AddressBase::Address(root),
            &[Step::Field(0)],
            PlaceTy::Declared(blob_row),
            n,
        ))
    }
    fn store_state_word(
        &mut self,
        state: ValueId,
        offset: u64,
        value: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let at = self.writer_state_address(state, offset, self.b.values[value.index()], n)?;
        self.inst(Inst::Store { address: at, value }, n);
        Some(())
    }
    fn over(&mut self, sinks: &mut Sinks) -> BlockId {
        *sinks.over.get_or_insert_with(|| self.new_block(&[]))
    }
    pub(super) fn u64k(&mut self, k: u64, n: NodeId) -> Option<ValueId> {
        self.konst(Ty::Scalar(Scalar::U64), k, n)
    }
    fn state_word(&mut self, state: ValueId, offset: u64, t: Ty, n: NodeId) -> Option<ValueId> {
        let at = self.writer_state_address(state, offset, t, n)?;
        Some(self.read_bits(at, t, n))
    }

    /// Reserve `k` bytes at the build's next byte: their offset, or a jump to `over`
    /// when they do not fit or the build already failed (MEM-4: checked before any
    /// byte is written).
    fn reserve(
        &mut self,
        state: ValueId,
        k: ValueId,
        sinks: &mut Sinks,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let over = self.over(sinks);
        let used = self.state_word(state, 8, u64t, n)?;
        let end = self.state_word(state, 16, u64t, n)?;
        // Live builds maintain used <= end; a poisoned build has end < used.
        // Overflow and the new-cursor comparison reject both excess capacity
        // and every post-failure reservation, including a zero-byte one.
        let (next, overflow) = self.list_arith(ArithOp::Add, ArithMode::Checked, used, k, n);
        let no_overflow = self.emit_unary(UnaryOp::Not, BOOL, overflow, n)?;
        let within = self.test(CompareOp::Le, next, end, n);
        let valid = self.value(Ty::Scalar(Scalar::Bool));
        self.inst(
            Inst::Binary {
                result: valid,
                op: BinaryOp::BitAnd,
                left: no_overflow,
                right: within,
                fail: None,
            },
            n,
        );
        let fits = self.new_block(&[]);
        self.branch(valid, fits, over, n);
        self.start(fits);
        self.store_state_word(state, 8, next, n)?;
        Some(used)
    }

    /// Store the `W`-wide word `v` at `blob + at`.
    fn put_w(
        &mut self,
        blob: AddressId,
        at: ValueId,
        w: ValueId,
        v: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let done = self.new_block(&[]);
        for (bytes, s) in [(2, Scalar::U16), (4, Scalar::U32), (8, Scalar::U64)] {
            let next = if bytes != 8 {
                let k = self.u64k(bytes, n)?;
                let c = self.test(CompareOp::Eq, w, k, n);
                let (yes, no) = (self.new_block(&[]), self.new_block(&[]));
                self.branch(c, yes, no, n);
                self.start(yes);
                Some(no)
            } else {
                None
            };
            let x = if s == Scalar::U64 {
                v
            } else {
                self.narrow(v, s, n)
            };
            let a = self.byte_at(blob, at, PlaceTy::Value(Ty::Scalar(s)), n)?;
            self.inst(
                Inst::Store {
                    address: a,
                    value: x,
                },
                n,
            );
            self.jump(done, &[], n);
            if let Some(no) = next {
                self.start(no);
            }
        }
        self.start(done);
        Some(())
    }
    fn narrow(&mut self, v: ValueId, s: Scalar, n: NodeId) -> ValueId {
        let r = self.value(Ty::Scalar(s));
        self.inst(
            Inst::Convert {
                result: r,
                flag: None,
                operand: v,
                mode: ConvertMode::Truncate,
            },
            n,
        );
        r
    }
    fn store_at(&mut self, blob: AddressId, at: ValueId, v: ValueId, n: NodeId) -> Option<()> {
        let t = self.b.values[v.index()];
        let a = self.byte_at(blob, at, PlaceTy::Value(t), n)?;
        self.inst(
            Inst::Store {
                address: a,
                value: v,
            },
            n,
        );
        Some(())
    }

    /// The `Result[_, BuildError]` slot of `result` and the `BuildError` row.
    fn build_result(&mut self, result: TyId, n: NodeId) -> Option<(AddressId, TypeId)> {
        let id = self.place_row(result, "a built-in result without a place is not built", n)?;
        let error = self.prelude("BuildError", n)?;
        let error = self.t.mk(TyKind::Adt(error, vec![]));
        let eid = self.place_row(error, "a build error without a place is not built", n)?;
        Some((self.new_slot(PlaceTy::Declared(id), n), eid))
    }
    fn error_place(&mut self, to: AddressId, eid: TypeId, n: NodeId) -> AddressId {
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        self.address(
            AddressBase::Address(to),
            &[Step::CaseField { case: 1, field: 0 }],
            PlaceTy::Declared(eid),
            n,
        )
    }
    /// `Ok(child)` of the frame `{blob, start}` into `to`.
    fn ok_child(&mut self, to: AddressId, blob: ValueId, start: ValueId, n: NodeId) -> Option<()> {
        let id = if matches!(self.b.values[blob.index()], Ty::Ptr(_)) {
            let bits = self.value(Ty::Scalar(Scalar::U64));
            self.inst(
                Inst::Convert {
                    result: bits,
                    flag: None,
                    operand: blob,
                    mode: ConvertMode::PtrToInt,
                },
                n,
            );
            bits
        } else {
            blob
        };
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        let ok = [Step::CaseField { case: 0, field: 0 }];
        self.put_word(AddressBase::Address(to), &ok, 0, id, n)?;
        self.put_word(AddressBase::Address(to), &ok, 8, start, n)
    }
    pub(super) fn raise_bounds(&mut self, n: NodeId) {
        let cleanup = self.fail_to(n);
        self.end(
            Terminator::Raise {
                cause: RaiseCause::Bounds,
                cleanup,
            },
            Some(n),
        );
    }
    /// Go on only when `c` holds; otherwise fail with `Bounds`.
    pub(super) fn or_bounds(&mut self, c: ValueId, n: NodeId) {
        let (yes, no) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(c, yes, no, n);
        self.start(no);
        self.raise_bounds(n);
        self.start(yes);
    }

    /// `scoped fn(take Writer[ty, in r]) -> Result[Child[ty], BuildError]`, with the
    /// writer declaration and region of `writer`, a writer type.
    fn writer_fn(&mut self, writer: TyId, ty: TyId) -> Option<TyId> {
        let TyKind::Adt(d, args) = self.t.kind(self.bare(writer)).clone() else {
            return None;
        };
        let mut args = args;
        args[0] = ty;
        let w = self.t.mk(TyKind::Adt(d, args));
        let child = self.p.core_decl("Child")?;
        let child = self.t.mk(TyKind::Adt(child, vec![ty]));
        let error = self.p.core_decl("BuildError")?;
        let error = self.t.mk(TyKind::Adt(error, vec![]));
        let result = self.p.core_decl("Result")?;
        let result = self.t.mk(TyKind::Adt(result, vec![child, error]));
        Some(self.t.mk(TyKind::Fn(
            vec![(Mode::Take, w)],
            result,
            Marks::NONE,
            Callable::Scoped,
        )))
    }

    pub(super) fn is_emit(&self, f: usize) -> bool {
        let g = &self.p.fns[f];
        g.body.is_none()
            && g.path.package_is("core", "1")
            && g.path.0.modules == ["core"]
            && g.path.0.name == "emit"
    }

    /// Copy the `len` bytes of the `String` that `s` points at to `blob + at`.
    fn copy_string(
        &mut self,
        blob: AddressId,
        at: ValueId,
        s: ValueId,
        len: ValueId,
        n: NodeId,
    ) -> Option<()> {
        let zero = self.u64k(0, n)?;
        let some = self.test(CompareOp::Ne, len, zero, n);
        let (copy, after) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(some, copy, after, n);
        self.start(copy);
        let byte_carrier = self.list_carrier(scalar(Scalar::U8), n)?;
        let src_len = self.carrier_word(s, byte_carrier, SeqWord::Len, n);
        let src_fits = self.test(CompareOp::Le, len, src_len, n);
        self.or_bounds(src_fits, n);
        let u8t = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let to = self.blob_range_at(blob, at, len, n)?;
        let from = self.carrier_deref_byte(s, byte_carrier, zero, u8t, n);
        self.inst(
            Inst::Copy {
                to,
                from,
                len: hirsel_core_ir::CopyLen::Bytes(len),
                transfer: Transfer::Plain,
            },
            n,
        );
        self.jump(after, &[], n);
        self.start(after);
        Some(())
    }

    /// The built-in form `emit(take w, x)` (MEM-4).
    pub(super) fn emit_form(
        &mut self,
        n: NodeId,
        f: usize,
        args: &[NodeId],
        want: Option<Want>,
        found: &mut [Option<TyId>],
    ) -> (TyId, Option<ValueId>) {
        let g = &self.p.fns[f];
        if args.len() == 1 {
            let _ = self.expr(args[0], None);
            self.refuse(
                "MEM-4",
                n,
                "`emit(f)` is written only as a field operand of an emitted literal",
            );
            return (ERROR, None);
        }
        if args.len() != 2 {
            self.refuse_arity_at(
                self.span(n),
                args.len(),
                2,
                "expected 2 arguments".to_owned(),
            );
            return (ERROR, None);
        }
        if let Some(w) = want
            && let Some(result) = self.expected_part(g.result, w)
        {
            self.unify(result, w.ty, found);
        }
        self.call_seq += 1;
        let call = self.call_seq;
        let mut writer = None;
        let pt = g.params[0].ty;
        if !self.argument(Mode::Take, pt, call, 0, args[0], found, &mut writer) {
            let (t, v) = self.expr(args[0], None);
            self.arg_ty(pt, t, args[0], found);
            writer = v;
        }
        let Some(ty) = found[0].filter(|&t| t != ERROR) else {
            if !self.broken {
                self.refuse_open_type_parameters(n, g, found, &[0]);
            }
            return (ERROR, None);
        };
        let tys: Vec<TyId> = found.iter().map(|t| t.unwrap_or(ERROR)).collect();
        let result = subst(&mut self.t, g.result, &tys);
        let wty = subst(&mut self.t, pt, &tys);
        let v = self.emit_value(writer, wty, ty, args[1], result, n);
        (result, v)
    }
    fn emit_value(
        &mut self,
        writer: Option<ValueId>,
        wty: TyId,
        ty: TyId,
        x: NodeId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let shape = self.shape(ty);
        if matches!(shape, Shape::Seq | Shape::Indexed) {
            let _ = self.expr(x, None);
            self.refuse(
                "MEM-4",
                x,
                "a `SeqSpan` or `IndexedSpan` writer is completed by `writer.close`",
            );
            return None;
        }
        let frame = writer?;
        if !self.live() {
            let _ = self.expr(x, None);
            return None;
        }
        let (_, args) = self.role_of(wty)?;
        let region = self.lexical_region(args[1], n)?;
        let bare = self.bare(ty);
        if let TyKind::Scalar(s) = *self.t.kind(bare) {
            let mark = self.owner_mark();
            let (_, value) = self.expr(x, expect(ty));
            let value = value?;
            let input = self.new_slot(PlaceTy::Value(Ty::Scalar(s)), n);
            self.inst(
                Inst::Store {
                    address: input,
                    value,
                },
                n,
            );
            self.end_owners(mark, None, true, n);
            return self.emit_leaf(frame, region, s, input, result, n);
        }
        if shape == Shape::Text {
            let mark = self.owner_mark();
            let text = self.string_view(x)?;
            self.append_text(frame, region, text, false, n)?;
            self.end_owners(mark, None, true, n);
            return self.finish_writer(
                frame,
                region,
                hirsel_core_ir::RtOp::WriterCloseText,
                result,
                n,
            );
        }
        if let Some((d, _)) = self.compact_adt(bare) {
            return self.emit_compact(frame, region, wty, bare, d, x, result, n);
        }
        if let Some((Role::FixedSpan, span_args)) = self.role_of(bare) {
            let elem = self.named(
                span_args.first().copied(),
                "a fixed span without an element type is not built",
                x,
            )?;
            if self.packed_plain_size(elem).is_none() {
                self.unencoded_element(elem, x);
                return None;
            }
            let list = self.prelude("List", x)?;
            let list = self.t.mk(TyKind::Adt(list, vec![elem]));
            let mark = self.owner_mark();
            let (t, v) = self.operand(x, expect(list));
            self.coerce(t, Want::new(list), x);
            let xs = v?;
            let input = self.pointer_row(xs)?;
            let src = self.address(AddressBase::Value(xs), &[], PlaceTy::Declared(input), x);
            let out = self.emit_plain_writer(frame, region, input, src, result, n)?;
            self.end_owners(mark, None, true, x);
            return Some(out);
        }
        if self.packed_plain_size(bare).is_some() {
            let mark = self.owner_mark();
            let (_, v) = self.expr(x, expect(ty));
            let (input, src) = match self.rep_at(bare, x)? {
                Rep::Place(input) => {
                    let v = v?;
                    let src = self.address(AddressBase::Value(v), &[], PlaceTy::Declared(input), x);
                    (input, src)
                }
                Rep::None => {
                    let input =
                        self.place_row(bare, "a plain emitted value requires a place", x)?;
                    let src = self.new_slot(PlaceTy::Declared(input), x);
                    (input, src)
                }
                Rep::Scalar(Ty::Scalar(s)) => {
                    let v = v?;
                    let slot = self.new_slot(PlaceTy::Value(Ty::Scalar(s)), x);
                    self.inst(
                        Inst::Store {
                            address: slot,
                            value: v,
                        },
                        x,
                    );
                    self.end_owners(mark, None, true, x);
                    return self.emit_leaf(frame, region, s, slot, result, n);
                }
                Rep::Scalar(_) => {
                    self.gap(x, "this emitted value is not built");
                    return None;
                }
            };
            let out = self.emit_plain_writer(frame, region, input, src, result, n)?;
            self.end_owners(mark, None, true, x);
            return Some(out);
        }
        self.gap(x, "this emitted value is not built");
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_compact(
        &mut self,
        frame: ValueId,
        region: ValueId,
        wty: TyId,
        ty: TyId,
        d: DeclId,
        a: NodeId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let Some(Pointee::Writer(FieldTy::Inline(row))) =
            self.e.pointee_of(self.b.values[frame.index()]).cloned()
        else {
            return None;
        };
        let row = TypeId(row.0);
        let Some((case, fields, labelled, args)) = self.literal_parts(a, d) else {
            let _ = self.expr(a, None);
            self.refuse(
                "MEM-4",
                a,
                "an emitted compact value is a construction literal of its type",
            );
            return None;
        };
        let plan = self.field_plan(a, fields, labelled, args)?;
        // A streaming writer writes each field once at its final offset (MEM-4).
        if let Some(s) = plan.iter().enumerate().find(|(i, s)| s.field != *i) {
            let (field, at) = (&fields[s.0].name, s.1.arg);
            let message = format!(
                "an emitted literal writes its fields in declaration order; `{field}` is next"
            );
            self.refuse("MEM-4", at, message);
            return None;
        }
        let ftys = self.compact_fields(ty, case);
        let ftys = self.named(
            ftys,
            "an emitted literal of a type without fields is not built",
            a,
        )?;
        let case_index = case.unwrap_or(0);
        let finish = self.new_block(&[]);
        if let Some(c) = case {
            let fit = self.writer_case(frame, region, row, c, a)?;
            let ok = self.read_bits(fit, Ty::Scalar(Scalar::Bool), a);
            let next = self.new_block(&[]);
            self.branch(ok, next, finish, a);
            self.start(next);
        }
        for s in plan {
            let field = s.field as u32;
            let fty = self.bare(ftys[s.field]);
            let operand = s.operand;
            let mark = self.owner_mark();
            let fit = if let Some((emit, head, f)) = self.emit_callback(operand) {
                let (_, types) = self.item.tree.callee_parts(head);
                if !types.is_empty() {
                    let mut scratch = self.call_scratch.pop().unwrap_or_default();
                    let previous = self
                        .diagnostic_callee
                        .replace(calls::DiagnosticCallee::Named(emit, operand, None));
                    let seeded = self.seed_call(emit, head, types, &mut scratch);
                    if seeded {
                        self.coerce(fty, Want::new(scratch.found[0].unwrap()), operand);
                    }
                    self.diagnostic_callee = previous;
                    self.call_scratch.push(scratch);
                    if !seeded {
                        return None;
                    }
                }
                let fty_fn = self.writer_fn(wty, fty)?;
                let (_, fv) = self.expr(f, Some(Want::new(fty_fn)));
                let fv = fv?;
                let callback = self.place_row(
                    fty_fn,
                    "a scoped writer callback needs a closure place",
                    operand,
                )?;
                let closure = self.address(
                    AddressBase::Value(fv),
                    &[],
                    PlaceTy::Declared(callback),
                    operand,
                );
                self.writer_field_callback(
                    frame, region, row, case_index, field, callback, closure, operand,
                )?
            } else if self.compact_adt(fty).is_some() {
                let _ = self.expr(operand, None);
                self.refuse(
                    "MEM-4",
                    operand,
                    "a nested compact field is written through `emit(f)`",
                );
                return None;
            } else if matches!(self.shape(fty), Shape::Seq | Shape::Indexed) {
                let _ = self.expr(operand, None);
                self.refuse("MEM-4", operand, "a sequence is written through `emit(f)`");
                return None;
            } else if self.shape(fty) == Shape::Text {
                let s = self.string_view(operand)?;
                let input = self.pointer_row(s)?;
                let src = self.address(
                    AddressBase::Value(s),
                    &[],
                    PlaceTy::Declared(input),
                    operand,
                );
                self.writer_field_value(frame, region, row, case_index, field, input, src, operand)?
            } else if let Some((Role::FixedSpan, span_args)) = self.role_of(fty) {
                let elem = self.named(
                    span_args.first().copied(),
                    "a fixed span without an element type is not built",
                    operand,
                )?;
                if self.packed_plain_size(elem).is_none() {
                    self.unencoded_element(elem, operand);
                    return None;
                }
                let list = self.prelude("List", operand)?;
                let list = self.t.mk(TyKind::Adt(list, vec![elem]));
                let (t, v) = self.operand(operand, expect(list));
                self.coerce(t, Want::new(list), operand);
                let xs = v?;
                let input = self.pointer_row(xs)?;
                let src = self.address(
                    AddressBase::Value(xs),
                    &[],
                    PlaceTy::Declared(input),
                    operand,
                );
                self.writer_field_value(frame, region, row, case_index, field, input, src, operand)?
            } else if let TyKind::Scalar(scalar) = *self.t.kind(fty) {
                let (_, v) = self.expr(operand, expect(fty));
                let v = v?;
                let slot = self.new_slot(PlaceTy::Value(Ty::Scalar(scalar)), operand);
                self.inst(
                    Inst::Store {
                        address: slot,
                        value: v,
                    },
                    operand,
                );
                self.writer_field_scalar(
                    frame, region, row, case_index, field, scalar, slot, operand,
                )?
            } else if self.packed_plain_size(fty).is_some() {
                let (_, v) = self.expr(operand, expect(fty));
                let (input, src) = match self.rep_at(fty, operand)? {
                    Rep::Place(input) => {
                        let v = v?;
                        let src = self.address(
                            AddressBase::Value(v),
                            &[],
                            PlaceTy::Declared(input),
                            operand,
                        );
                        (input, src)
                    }
                    Rep::None => {
                        let input =
                            self.place_row(fty, "a plain emitted field requires a place", operand)?;
                        let src = self.new_slot(PlaceTy::Declared(input), operand);
                        (input, src)
                    }
                    Rep::Scalar(_) => {
                        self.gap(operand, "this field of an emitted literal is not built");
                        return None;
                    }
                };
                self.writer_field_value(frame, region, row, case_index, field, input, src, operand)?
            } else {
                self.gap(operand, "this field of an emitted literal is not built");
                return None;
            };
            self.end_owners(mark, None, true, operand);
            let ok = self.read_bits(fit, Ty::Scalar(Scalar::Bool), operand);
            let next = self.new_block(&[]);
            self.branch(ok, next, finish, operand);
            self.start(next);
        }
        self.jump(finish, &[], n);
        self.start(finish);
        self.finish_writer(
            frame,
            region,
            hirsel_core_ir::RtOp::WriterFinishRecord {
                row,
                case: case_index,
            },
            result,
            n,
        )
    }
    /// A pointer to the `String` a `Text` is written from: a place is viewed for the
    /// copy, never moved (OWN-7); any other operand is a `String` value.
    fn string_view(&mut self, a: NodeId) -> Option<ValueId> {
        let string = self.prelude("String", a)?;
        let string = self.t.mk(TyKind::Adt(string, vec![]));
        let (t, v) = self.operand(a, expect(string));
        self.coerce(t, Want::new(string), a);
        v
    }
    /// `writer.*`, `text.*`, `build_stream_in`, `finish` and `finish_trim`.
    pub(super) fn writer_op(
        &mut self,
        f: usize,
        tys: &[TyId],
        vals: &[Option<ValueId>],
        n: NodeId,
    ) -> Option<ValueId> {
        if tys.contains(&ERROR) || !self.live() {
            return None;
        }
        let g = &self.p.fns[f];
        let module = g.path.0.modules[0].as_str();
        let name = g.path.0.name.as_str();
        let result = subst(&mut self.t, g.result, tys);
        match (module, name) {
            ("core", "clone") => self.clone_value(tys[0], vals[0]?, result, n),
            ("core", "clone_in") => self.clone_region_value(tys[1], vals[0]?, vals[1]?, result, n),
            ("core", "build_in") => {
                let fty = subst(&mut self.t, g.params[2].ty, tys);
                self.build_in(tys[0], vals[0]?, vals[1]?, fty, vals[2]?, result, n)
            }
            ("core", "build_stream_in") => {
                let fty = subst(&mut self.t, g.params[2].ty, tys);
                self.build_stream_in(tys[0], vals[0]?, vals[1]?, fty, vals[2]?, result, n)
            }
            ("core", "finish" | "finish_trim") => {
                let builder = vals[0]?;
                let region = self.lexical_region(tys[1], n)?;
                let input = self.pointer_row(builder)?;
                let output = self.place_row(result, "a finished builder requires a locator", n)?;
                let from = self.address(
                    AddressBase::Value(builder),
                    &[],
                    PlaceTy::Declared(input),
                    n,
                );
                let op = RtOp::FinishBuilder {
                    input,
                    output,
                    trim: name == "finish_trim",
                };
                self.build_call(
                    output,
                    op,
                    vec![
                        (
                            Param::Address {
                                place: PlaceTy::Declared(input),
                                loan: Loan::Take,
                            },
                            Arg::Address(from),
                        ),
                        (self.region_param(region)?, Arg::Value(region)),
                    ],
                    hirsel_core_ir::writer_lookup_anchors().to_vec(),
                    n,
                )
            }
            ("writer", "append") => {
                let shape = self.shape(tys[0]);
                let elem = self.role_of(tys[0]).and_then(|r| r.1.first().copied());
                if !matches!(shape, Shape::Seq | Shape::Indexed) || elem != Some(tys[1]) {
                    self.refuse(
                        "MEM-4",
                        n,
                        "`writer.append` writes the next element of a sequence",
                    );
                    return None;
                }
                let frame = vals[0]?;
                let region = self.lexical_region(tys[2], n)?;
                let fty = subst(&mut self.t, g.params[1].ty, tys);
                self.append(frame, region, fty, vals[1]?, result, n)
            }
            ("writer", name @ ("scalar" | "push")) => {
                let region = self.lexical_region(tys[0], n)?;
                let fit = self.append_text(vals[0]?, region, vals[1]?, name == "scalar", n)?;
                self.writer_result(result, fit, None, n)
            }
            ("writer", "close") => {
                let region = self.lexical_region(tys[1], n)?;
                let op = match self.shape(tys[0]) {
                    Shape::Text => hirsel_core_ir::RtOp::WriterCloseText,
                    Shape::Seq | Shape::Indexed => {
                        let row = self.place_row(tys[0], "sequence requires a locator row", n)?;
                        hirsel_core_ir::RtOp::WriterCloseSequence { row }
                    }
                    _ => {
                        self.refuse(
                            "MEM-4",
                            n,
                            "`writer.close` completes a `Text` or a sequence",
                        );
                        return None;
                    }
                };
                self.finish_writer(vals[0]?, region, op, result, n)
            }
            ("writer", op @ ("completed" | "last_completed")) => {
                let shape = self.shape(tys[0]);
                let elem = self.role_of(tys[0]).and_then(|r| r.1.first().copied());
                if !matches!(shape, Shape::Seq | Shape::Indexed) || elem != Some(tys[1]) {
                    self.refuse(
                        "MEM-4",
                        n,
                        "`writer.completed` views an element of a sequence",
                    );
                    return None;
                }
                let index = if op == "completed" {
                    Some(vals[1]?)
                } else {
                    None
                };
                let frame = vals[0]?;
                let region = self.lexical_region(tys[2], n)?;
                let last = index.is_none();
                if self.is_locator(tys[1]) {
                    let output =
                        self.place_row(result, "a completed locator requires an Option place", n)?;
                    let op = if last {
                        hirsel_core_ir::RtOp::WriterLast { output }
                    } else {
                        hirsel_core_ir::RtOp::WriterCompleted { output }
                    };
                    let to = self.writer_lookup(frame, region, index, output, op, n)?;
                    Some(self.pointer(to, n))
                } else {
                    let input = self.place_row(tys[0], "sequence requires a locator row", n)?;
                    let output = self.e.blob_carrier_row();
                    let index = match index {
                        Some(i) => i,
                        None => self.u64k(0, n)?,
                    };
                    let blob = self.writer_lookup(
                        frame,
                        region,
                        Some(index),
                        output,
                        hirsel_core_ir::RtOp::WriterPlain {
                            input,
                            output,
                            last,
                        },
                        n,
                    )?;
                    self.completed_plain(blob, tys[1], result, n)
                }
            }
            ("text", "len") => {
                let (blob, at, w) = self.locator(vals[0]?, n)?;
                self.word_in(blob, at, w, n)
            }
            ("text", "as_string") => self.as_string(vals[0]?, n),
            ("text", "copy_in") => self.copy_in(vals[0]?, vals[1]?, result, n),
            _ => {
                self.gap(n, "this writer operation is not built");
                None
            }
        }
    }
    /// Copy the selected encoding at its original width. Only streamable
    /// values can be extracted from a blob without invalidating internal links.
    fn clone_region_value(
        &mut self,
        ty: TyId,
        region: ValueId,
        from: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let ty = self.bare(ty);
        let rid = self.place_row(result, "a built-in result without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(rid), n);
        if let Some((Role::SeqIndex, args)) = self.role_of(ty) {
            let root = self.address(AddressBase::Value(from), &[], PlaceTy::Declared(rid), n);
            let [seq, offsets] = self.index_locator_places(args[0], n)?;
            let sequence = self.address(AddressBase::Address(root), &[Step::Field(0)], seq, n);
            let table = self.address(AddressBase::Address(root), &[Step::Field(1)], offsets, n);
            return self.index_with_offsets(to, sequence, table, offsets, region, n);
        }
        let source = self.address(AddressBase::Value(from), &[], PlaceTy::Declared(rid), n);
        self.copy_to_region(
            region,
            source,
            rid,
            to,
            hirsel_core_ir::RtOp::CloneLocator { row: rid },
            n,
        )
    }

    /// Record that this body roots a blob of `ty` whose `W` is `w` bytes: what
    /// `hirsel_core_ir::widths` reads to make a read of `W` a constant.
    fn compact_root(&mut self, ty: TyId, w: u64, n: NodeId) -> Option<()> {
        let ty = self.place_row(ty, "a blob root without a place is not built", n)?;
        let root = hirsel_core_ir::CompactRoot { ty, width: w as u8 };
        if !self.b.compact_roots.contains(&root) {
            self.b.compact_roots.push(root);
        }
        Some(())
    }
    /// The byte width of a compact type's declared `W` (MEM-9).
    fn compact_w(&self, ty: TyId) -> Option<u64> {
        let (d, _) = self.compact_adt(ty)?;
        Some(match self.p.decls[d.index()].compact? {
            hirsel_core_layout::Width::U16 => 2,
            hirsel_core_layout::Width::U32 => 4,
            hirsel_core_layout::Width::U64 => 8,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_stream_in(
        &mut self,
        ty: TyId,
        region: ValueId,
        bytes: ValueId,
        fty: TyId,
        f: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let width = match (self.compact_adt(ty), self.shape(ty)) {
            (Some(_), _) => self.compact_w(ty)?,
            (None, Shape::Text | Shape::Seq | Shape::Indexed) => 8,
            _ => {
                self.refuse(
                    "MEM-4",
                    n,
                    "a stream's root is a compact type, `Text` or a sequence",
                );
                return None;
            }
        };
        self.compact_root(ty, width, n)?;
        let output = self.place_row(result, "a builder result requires a place", n)?;
        let callback = self.place_row(fty, "a scoped writer callback needs a closure place", n)?;
        let closure = self.address(AddressBase::Value(f), &[], PlaceTy::Declared(callback), n);
        self.build_call(
            output,
            RtOp::BuildStream { callback, output },
            vec![
                (self.region_param(region)?, Arg::Value(region)),
                (Param::Value(Ty::Scalar(Scalar::U64)), Arg::Value(bytes)),
                (
                    Param::Address {
                        place: PlaceTy::Declared(callback),
                        loan: Loan::View,
                    },
                    Arg::Address(closure),
                ),
            ],
            vec![hirsel_core_ir::Kept {
                into: hirsel_core_ir::Held::Result,
                from: hirsel_core_ir::KeptFrom::Region(0),
                fields: vec![],
            }],
            n,
        )
    }

    pub(super) fn pointer_row(&self, v: ValueId) -> Option<TypeId> {
        match self.e.pointee_of(self.b.values[v.index()])? {
            Pointee::Place(PlaceTy::Declared(row)) => Some(*row),
            _ => None,
        }
    }

    pub(super) fn region_param(&self, region: ValueId) -> Option<Param> {
        let Ty::Ptr(pt) = self.b.values[region.index()] else {
            return None;
        };
        Some(Param::Borrow {
            pt,
            loan: Loan::View,
        })
    }

    fn build_call(
        &mut self,
        output: TypeId,
        op: RtOp,
        operands: Vec<(Param, Arg)>,
        anchors: Vec<hirsel_core_ir::Kept>,
        n: NodeId,
    ) -> Option<ValueId> {
        let to = self.new_slot(PlaceTy::Declared(output), n);
        let signature = self.e.sig(Signature {
            params: operands.iter().map(|(p, _)| *p).collect(),
            results: vec![],
            dest: Some(output),
            never: false,
            anchors,
        });
        let args = PoolRange::push(
            &mut self.b.pools.args,
            std::iter::once(Arg::Address(to)).chain(operands.into_iter().map(|(_, a)| a)),
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = op.fails().then(|| self.fail_to(n)).flatten();
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(self.pointer(to, n))
    }

    /// Admit a blob of `bytes` after its 16-byte head in `region`, charged round8(n)
    /// (MEM-24). Returns `(block, size, region_entry, charge)`.
    #[allow(clippy::too_many_arguments)]
    fn admit_blob(
        &mut self,
        region: ValueId,
        bytes: ValueId,
        n: NodeId,
    ) -> Option<(ValueId, ValueId, ValueId, ValueId)> {
        let u64t = Ty::Scalar(Scalar::U64);
        // A size past u64 is flagged as the charge's overflow, so the admission is
        // refused.
        let sized = self.new_block(&[u64t, u64t]);
        let limit = self.u64k(u64::MAX - HEAD - 7, n)?;
        let huge = self.test(CompareOp::Gt, bytes, limit, n);
        let (sat, fits) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(huge, sat, fits, n);
        self.start(sat);
        let max = self.u64k(u64::MAX, n)?;
        self.jump(sized, &[max, max], n);
        self.start(fits);
        let seven = self.u64k(7, n)?;
        let up = self.add(bytes, seven, n);
        let mask = self.u64k(!7, n)?;
        let charge = self.word_op(BinaryOp::BitAnd, up, mask, n);
        let size = self.add_k(bytes, HEAD, n)?;
        self.jump(sized, &[charge, size], n);
        self.start(sized);
        let p = self.block_params(sized);
        let (charge, size) = (p[0], p[1]);
        let blob_ty = self.e.byte_storage_ptr();
        let blob = self.value(blob_ty);
        let available = self.value(u64t);
        let region_entry = self.value(u64t);
        self.inst(
            Inst::Alloc {
                result: blob,
                available,
                region_entry: Some(region_entry),
                kind: AllocKind::Region,
                place: AllocPlace::Region(region),
                charge,
                overflow: Some(huge),
                size: AllocSize::Bytes(size),
                align: 8,
            },
            n,
        );
        let null = self.konst(blob_ty, 0, n)?;
        let admitted = self.test(CompareOp::Ne, blob, null, n);
        self.raise_unless(admitted, charge, available, n);
        Some((blob, size, region_entry, charge))
    }
    /// `x` rounded up to a multiple of 8; `x` is below the blob cap, so it does not wrap.
    pub(super) fn round8(&mut self, x: ValueId, n: NodeId) -> Option<ValueId> {
        let seven = self.u64k(7, n)?;
        let up = self.add(x, seven, n);
        let mask = self.u64k(!7, n)?;
        Some(self.word_op(BinaryOp::BitAnd, up, mask, n))
    }
    pub(super) fn is_put(&self, f: usize) -> bool {
        let g = &self.p.fns[f];
        g.body.is_none()
            && g.path.package_is("core", "1")
            && g.path.0.modules == ["dest"]
            && g.path.0.name == "put"
    }
    fn child_of(&mut self, ty: TyId) -> Option<TyId> {
        let child = self.p.core_decl("Child")?;
        Some(self.t.mk(TyKind::Adt(child, vec![ty])))
    }
    /// Evaluate the operand `a` of a put's `ty` into `pieces` (MEM-4): a literal's
    /// operands left to right as written, their pieces in declaration order.
    fn put_pieces(&mut self, ty: TyId, a: NodeId, pieces: &mut Vec<Piece>) -> Option<()> {
        let ty = self.bare(ty);
        if let Some((d, _)) = self.compact_adt(ty) {
            let Some((case, fields, labelled, args)) = self.literal_parts(a, d) else {
                let _ = self.expr(a, None);
                self.refuse(
                    "MEM-4",
                    a,
                    "a put writes a construction literal of a compact type",
                );
                return None;
            };
            let plan = self.field_plan(a, fields, labelled, args)?;
            let ftys = self.compact_fields(ty, case)?;
            if let Some(c) = case {
                pieces.push(Piece::Tag(Self::tag_scalar(self.variant_cases(ty)?), c));
            }
            let mut by_field: Vec<Vec<Piece>> = ftys.iter().map(|_| Vec::new()).collect();
            for s in plan {
                self.put_pieces(ftys[s.field], s.operand, &mut by_field[s.field])?;
            }
            pieces.extend(by_field.into_iter().flatten());
            return Some(());
        }
        let typed = |cx: &mut Self, want: TyId| -> Option<ValueId> {
            let (t, v) = cx.expr(a, expect(want));
            cx.coerce(t, Want::new(want), a);
            v
        };
        if let Some((Role::Link, args)) = self.role_of(ty) {
            let child = self.child_of(args[0])?;
            pieces.push(Piece::Link(typed(self, child)?));
            return Some(());
        }
        if let Some(target) = self.link_option(ty) {
            let child = self.child_of(target)?;
            let option = self.prelude("Option", a)?;
            let option = self.t.mk(TyKind::Adt(option, vec![child]));
            pieces.push(Piece::OptLink(typed(self, option)?, option));
            return Some(());
        }
        match self.shape(ty) {
            Shape::Text => {
                pieces.push(Piece::Text(self.string_view(a)?));
                Some(())
            }
            Shape::Seq | Shape::Indexed => {
                let _ = self.expr(a, None);
                self.gap(a, "a sequence field of a put is not built");
                None
            }
            Shape::Other => {
                let Some(size) = self.packed_plain_size(ty) else {
                    let _ = self.expr(a, None);
                    self.gap(a, "this field of a put is not built");
                    return None;
                };
                let v = typed(self, ty)?;
                pieces.push(Piece::Plain(ty, v, size));
                Some(())
            }
        }
    }
    /// The case of the `Option[Child]` at `o` (1 is `Some`), its address and payload row.
    fn opt_child(
        &mut self,
        o: ValueId,
        ty: TyId,
        n: NodeId,
    ) -> Option<(ValueId, AddressId, TypeId)> {
        let id = self.place_row(ty, "a built-in operand without a place is not built", n)?;
        let at = self.address(AddressBase::Value(o), &[], PlaceTy::Declared(id), n);
        let case = self.value(Ty::Scalar(Scalar::U32));
        self.inst(
            Inst::Case {
                result: case,
                address: at,
            },
            n,
        );
        let one = self.konst(Ty::Scalar(Scalar::U32), 1, n)?;
        let some = self.test(CompareOp::Eq, case, one, n);
        let words = self.t.mk(TyKind::Array(scalar(Scalar::U64), 2));
        let wid = self.place_row(words, "a builder's words without a place are not built", n)?;
        Some((some, at, wid))
    }
    /// Go on only when the child at `base` is one of the destination `id` (MEM-4).
    fn check_child(&mut self, base: AddressBase, id: ValueId, n: NodeId) -> Option<()> {
        let got = self.word_at(base, &[], 0, Ty::Scalar(Scalar::U64), n)?;
        let got = self.read_bits(got, Ty::Scalar(Scalar::U64), n);
        let same = self.test(CompareOp::Eq, got, id, n);
        self.or_bounds(same, n);
        Some(())
    }
    /// Store the distance back from `pos` to the child at `base` (MEM-10).
    fn store_link(
        &mut self,
        blob: AddressId,
        pos: ValueId,
        w: ValueId,
        base: AddressBase,
        n: NodeId,
    ) -> Option<()> {
        let u64t = Ty::Scalar(Scalar::U64);
        let at = self.word_at(base, &[], 8, u64t, n)?;
        let at = self.read_bits(at, u64t, n);
        let distance = self.word_op(BinaryOp::Sub, pos, at, n);
        self.put_w(blob, pos, w, distance, n)
    }

    /// The built-in form `dest.put(mut d, L)` (MEM-4).
    pub(super) fn put_form(
        &mut self,
        n: NodeId,
        f: usize,
        args: &[NodeId],
        want: Option<Want>,
        found: &mut [Option<TyId>],
    ) -> (TyId, Option<ValueId>) {
        let g = &self.p.fns[f];
        if args.len() != 2 {
            self.refuse_arity_at(
                self.span(n),
                args.len(),
                2,
                "expected 2 arguments".to_owned(),
            );
            return (ERROR, None);
        }
        if let Some(w) = want
            && let Some(result) = self.expected_part(g.result, w)
        {
            self.unify(result, w.ty, found);
        }
        self.call_seq += 1;
        let call = self.call_seq;
        let holds = self.freezes.len();
        let mut dest = None;
        let pt = g.params[0].ty;
        if !self.argument(Mode::Mut, pt, call, 0, args[0], found, &mut dest) {
            let (t, v) = self.expr(args[0], None);
            self.arg_ty(pt, t, args[0], found);
            dest = v;
        }
        let out = self.put_typed(n, f, args, found, dest);
        // The put completes: the destination's `mut` loan ends (OWN-9).
        self.unfreeze(holds, |h| match h {
            Hold::CallMut(c, _) if c == call => None,
            h => Some(h),
        });
        out
    }
    fn put_typed(
        &mut self,
        n: NodeId,
        f: usize,
        args: &[NodeId],
        found: &[Option<TyId>],
        dest: Option<ValueId>,
    ) -> (TyId, Option<ValueId>) {
        let g = &self.p.fns[f];
        let Some(t) = found[0].filter(|&t| t != ERROR) else {
            let _ = self.expr(args[1], None);
            if !self.broken {
                self.refuse_open_type_parameters(n, g, found, &[0]);
            }
            return (ERROR, None);
        };
        // U is the literal's type: what the result expects, else the type its head
        // names, else the destination's own.
        let u =
            found[1]
                .filter(|&u| u != ERROR)
                .unwrap_or_else(|| match self.literal_head(args[1]) {
                    Some(d) if self.p.decls[d.index()].generics.is_empty() => {
                        self.t.mk(TyKind::Adt(d, vec![]))
                    }
                    _ => t,
                });
        let result = subst(&mut self.t, g.result, &[t, u]);
        if self.compact_adt(u).is_none() {
            let _ = self.expr(args[1], None);
            self.refuse(
                "MEM-4",
                n,
                "a put writes a construction literal of a compact type",
            );
            return (result, None);
        }
        let v = self.put_value(dest, t, u, args[1], result, n);
        (result, v)
    }
    /// The declaration a construction literal's head names, when it names a type.
    fn literal_head(&self, a: NodeId) -> Option<DeclId> {
        let callee = match self.kind(a) {
            NodeKind::Call => self.kids(a)[0],
            NodeKind::Path => a,
            _ => return None,
        };
        match self.p.target(self.at, callee)? {
            Target::Definition(id) => match self.p.by_definition[id.0 as usize].as_ref()? {
                Def::Type(d) => Some(*d),
                _ => None,
            },
            _ => None,
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn put_value(
        &mut self,
        dest: Option<ValueId>,
        t: TyId,
        u: TyId,
        x: NodeId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let mut pieces = vec![];
        self.put_pieces(u, x, &mut pieces)?;
        let place = dest?;
        if !self.live() {
            return None;
        }
        let state_ty = self.writer_state_ptr(6);
        let state_at = self.address(AddressBase::Value(place), &[], PlaceTy::Value(state_ty), n);
        let state = self.read_bits(state_at, state_ty, n);
        let id = self.state_word(state, 40, u64t, n)?;
        // `build_in` is the only maker of a `Dest[T]` and fixes its `W` to `T`'s
        // (MEM-4), so a put into a destination of a known compact `T` encodes with
        // a constant width; only a body generic over `T` reads it from the build.
        let w = match self.compact_w(t) {
            Some(w) => self.u64k(w, n)?,
            None => self.state_word(state, 24, u64t, n)?,
        };
        // Each link's identity, in field order, before the size (MEM-4).
        for p in &pieces {
            match *p {
                Piece::Link(c) => self.check_child(AddressBase::Value(c), id, n)?,
                Piece::OptLink(o, ty) => {
                    let (some, at, wid) = self.opt_child(o, ty, n)?;
                    let (yes, after) = (self.new_block(&[]), self.new_block(&[]));
                    self.branch(some, yes, after, n);
                    self.start(yes);
                    let payload = self.address(
                        AddressBase::Address(at),
                        &[Step::CaseField { case: 1, field: 0 }],
                        PlaceTy::Declared(wid),
                        n,
                    );
                    self.check_child(AddressBase::Address(payload), id, n)?;
                    self.jump(after, &[], n);
                    self.start(after);
                }
                _ => {}
            }
        }
        // The whole size: fixed parts, and a W-wide count before each text's bytes.
        let mut fixed = 0;
        let mut size = None;
        for p in &pieces {
            match *p {
                Piece::Tag(s, _) => fixed += s.size(),
                Piece::Plain(_, _, k) => fixed += k,
                Piece::Text(s) => {
                    let len = self.get_word(AddressBase::Value(s), 8, u64t, n)?;
                    let k = self.add(w, len, n);
                    size = Some(match size {
                        Some(x) => self.add(x, k, n),
                        None => k,
                    });
                }
                Piece::Link(_) | Piece::OptLink(..) => {
                    size = Some(match size {
                        Some(x) => self.add(x, w, n),
                        None => w,
                    });
                }
            }
        }
        let fixed = self.u64k(fixed, n)?;
        let size = match size {
            Some(x) => self.add(x, fixed, n),
            None => fixed,
        };
        let (to, eid) = self.build_result(result, n)?;
        let mut sinks = Sinks::default();
        let join = self.new_block(&[]);
        let start = self.reserve(state, size, &mut sinks, n)?;
        let blob = self.state_blob(state, n)?;
        let mut pos = start;
        for p in pieces {
            let k = match p {
                Piece::Tag(s, c) => {
                    let tag = self.konst(Ty::Scalar(s), u64::from(c), n)?;
                    self.store_at(blob, pos, tag, n)?;
                    self.u64k(s.size(), n)?
                }
                Piece::Plain(ty, v, k) => {
                    let r = self.rep_at(ty, n)?;
                    self.encode_plain(blob, pos, ty, r, v, n)?;
                    self.u64k(k, n)?
                }
                Piece::Text(s) => {
                    let len = self.get_word(AddressBase::Value(s), 8, u64t, n)?;
                    self.put_w(blob, pos, w, len, n)?;
                    let data = self.add(pos, w, n);
                    self.copy_string(blob, data, s, len, n)?;
                    self.add(w, len, n)
                }
                Piece::Link(c) => {
                    self.store_link(blob, pos, w, AddressBase::Value(c), n)?;
                    w
                }
                Piece::OptLink(o, ty) => {
                    let (some, at, wid) = self.opt_child(o, ty, n)?;
                    let (yes, no, after) = (
                        self.new_block(&[]),
                        self.new_block(&[]),
                        self.new_block(&[]),
                    );
                    self.branch(some, yes, no, n);
                    self.start(yes);
                    let payload = self.address(
                        AddressBase::Address(at),
                        &[Step::CaseField { case: 1, field: 0 }],
                        PlaceTy::Declared(wid),
                        n,
                    );
                    self.store_link(blob, pos, w, AddressBase::Address(payload), n)?;
                    self.jump(after, &[], n);
                    self.start(no);
                    let zero = self.u64k(0, n)?;
                    self.put_w(blob, pos, w, zero, n)?;
                    self.jump(after, &[], n);
                    self.start(after);
                    w
                }
            };
            pos = self.add(pos, k, n);
        }
        self.ok_child(to, id, start, n)?;
        self.jump(join, &[], n);
        // A put that does not fit writes nothing and leaves the destination usable.
        if let Some(over) = sinks.over {
            self.start(over);
            let e = self.error_place(to, eid, n);
            self.inst(
                Inst::SetCase {
                    address: e,
                    case: 0,
                },
                n,
            );
            self.jump(join, &[], n);
        }
        self.start(join);
        Some(self.pointer(to, n))
    }

    /// `build_in(r, bytes n, w)` (MEM-4).
    #[allow(clippy::too_many_arguments)]
    fn build_in(
        &mut self,
        ty: TyId,
        region: ValueId,
        bytes: ValueId,
        fty: TyId,
        f: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let Some(w) = self.compact_w(ty) else {
            self.refuse("MEM-4", n, "`build_in` builds a value of a compact type");
            return None;
        };
        self.compact_root(ty, w, n)?;
        let (to, eid) = self.build_result(result, n)?;
        let join = self.new_block(&[]);
        let (block, size, entry, charge) = self.admit_blob(region, bytes, n)?;
        // The room a put may use: n, but never past the blob cap of W (MEM-9).
        let cap = if w == 8 {
            u64::MAX - HEAD
        } else {
            (1 << (8 * w)) - 1
        };
        let cap = self.u64k(cap, n)?;
        let big = self.test(CompareOp::Gt, bytes, cap, n);
        let room = self.new_block(&[u64t]);
        let (capped, whole) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(big, capped, whole, n);
        self.start(capped);
        self.jump(room, &[cap], n);
        self.start(whole);
        self.jump(room, &[bytes], n);
        self.start(room);
        let room = self.block_params(room)[0];
        let end = self.add_k(room, HEAD, n)?;
        let id = self.runtime_row(RtOp::DestId, &[], n)?[0];
        let wv = self.u64k(w, n)?;
        let head = self.u64k(HEAD, n)?;
        let zero = self.u64k(0, n)?;
        let s = self.writer_state_slot(6, n);
        let blob_row = self.e.blob_buffer_row();
        let s_blob = self.address(
            AddressBase::Address(s),
            &[Step::Field(0)],
            PlaceTy::Declared(blob_row),
            n,
        );
        self.inst(
            Inst::Carrier {
                to: s_blob,
                kind: CarrierKind::Block {
                    block,
                    len: size,
                    capacity: size,
                },
            },
            n,
        );
        for (i, v) in [head, end, wv, zero, id].into_iter().enumerate() {
            let t = self.b.values[v.index()];
            let at = self.address(
                AddressBase::Address(s),
                &[Step::Field((i + 1) as u32)],
                PlaceTy::Value(t),
                n,
            );
            self.inst(
                Inst::Store {
                    address: at,
                    value: v,
                },
                n,
            );
        }
        let state = self.pointer(s, n);
        let TyKind::Fn(params, rt, _, _) = self.t.kind(fty).clone() else {
            self.gap(n, "a builder callback that is not a function is not built");
            return None;
        };
        let dest_row = self.runtime_type(params[0].1, n)?;
        let d = self.new_slot(PlaceTy::Declared(dest_row), n);
        let d_field = self.address(
            AddressBase::Address(d),
            &[Step::Field(0)],
            PlaceTy::Value(self.b.values[state.index()]),
            n,
        );
        self.inst(
            Inst::Store {
                address: d_field,
                value: state,
            },
            n,
        );
        let d = self.pointer(d, n);
        let r = self.call_lowered(fty, f, &[Some(d)], n)?;
        let rid = self.place_row(rt, "a built-in result without a place is not built", n)?;
        let at = self.address(AddressBase::Value(r), &[], PlaceTy::Declared(rid), n);
        let case = self.value(Ty::Scalar(Scalar::U32));
        self.inst(
            Inst::Case {
                result: case,
                address: at,
            },
            n,
        );
        let zero32 = self.konst(Ty::Scalar(Scalar::U32), 0, n)?;
        let ok = self.test(CompareOp::Eq, case, zero32, n);
        let (good, bad) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(ok, good, bad, n);
        // The writer's error is the build's.
        self.start(bad);
        let from = self.address(
            AddressBase::Address(at),
            &[Step::CaseField { case: 1, field: 0 }],
            PlaceTy::Declared(eid),
            n,
        );
        let from = self.pointer(from, n);
        let e = self.error_place(to, eid, n);
        self.copy_to(e, from, eid, n);
        self.jump(join, &[], n);
        // The root is a child of this destination (MEM-4); the blob's head records the
        // used prefix and W.
        self.start(good);
        let child_ty = self.child_of(ty)?;
        let cid = self.place_row(child_ty, "a child without a place is not built", n)?;
        let child = self.address(
            AddressBase::Address(at),
            &[Step::CaseField { case: 0, field: 0 }],
            PlaceTy::Declared(cid),
            n,
        );
        self.check_child(AddressBase::Address(child), id, n)?;
        let root = self.get_word(AddressBase::Address(child), 8, u64t, n)?;
        let root_at = self.word_op(BinaryOp::Sub, root, head, n);
        let cursor = self.state_word(state, 8, u64t, n)?;
        let used = self.word_op(BinaryOp::Sub, cursor, head, n);
        self.blob_put_u64(s_blob, 0, used, n)?;
        self.blob_put_u64(s_blob, 8, wv, n)?;
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        let builder_ty = match self.t.kind(result).clone() {
            TyKind::Adt(_, args) => args[0],
            _ => return None,
        };
        let builder_row = self.place_row(builder_ty, "a builder requires a place", n)?;
        let dest = self.address(
            AddressBase::Address(to),
            &[Step::CaseField { case: 0, field: 0 }],
            PlaceTy::Declared(builder_row),
            n,
        );
        let region_param = self.region_param(region)?;
        let signature = self.e.sig(Signature {
            params: vec![
                Param::Address {
                    place: PlaceTy::Declared(blob_row),
                    loan: Loan::Take,
                },
                region_param,
                Param::Value(u64t),
                Param::Value(u64t),
                Param::Value(u64t),
                Param::Value(u64t),
                Param::Value(u64t),
            ],
            results: vec![],
            dest: Some(builder_row),
            never: false,
            anchors: hirsel_core_ir::writer_lookup_anchors().to_vec(),
        });
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [
                Arg::Address(dest),
                Arg::Address(s_blob),
                Arg::Value(region),
                Arg::Value(root_at),
                Arg::Value(used),
                Arg::Value(wv),
                Arg::Value(entry),
                Arg::Value(charge),
            ],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(RtOp::SealBuilder {
                input: blob_row,
                output: builder_row,
            }),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        self.jump(join, &[], n);
        self.start(join);
        Some(self.pointer(to, n))
    }

    /// `text.as_string`: the `View[String]` carrier `{blob + at + W, count, count}`
    /// (FORM #56; a range view's capacity is its length, #61). It points into the text's blob and owns nothing, so it may be
    /// returned: the carrier is copied into the caller's dest like any view.
    fn as_string(&mut self, header: ValueId, n: NodeId) -> Option<ValueId> {
        let (blob, at, w) = self.locator(header, n)?;
        let len = self.word_in(blob, at, w, n)?;
        let (data, data_over) = self.list_arith(ArithOp::Add, ArithMode::Checked, at, w, n);
        let (end, end_over) = self.list_arith(ArithOp::Add, ArithMode::Checked, data, len, n);
        let no_data_over = self.emit_unary(UnaryOp::Not, BOOL, data_over, n)?;
        let no_end_over = self.emit_unary(UnaryOp::Not, BOOL, end_over, n)?;
        let ordered = self.test(CompareOp::Le, data, end, n);
        let total = self.blob_len(blob, n);
        let within = self.test(CompareOp::Le, end, total, n);
        let ok = self.list_bool(BinaryOp::BitAnd, no_data_over, no_end_over, n);
        let ok = self.list_bool(BinaryOp::BitAnd, ok, ordered, n);
        let ok = self.list_bool(BinaryOp::BitAnd, ok, within, n);
        self.or_bounds(ok, n);
        let string = self.prelude("String", n)?;
        let string = self.t.mk(TyKind::Adt(string, vec![]));
        let id = self.place_row(string, "a string without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.inst(
            Inst::Carrier {
                to,
                kind: CarrierKind::Slice {
                    from: blob,
                    lo: data,
                    hi: end,
                },
            },
            n,
        );
        Some(self.pointer(to, n))
    }

    /// `seq.nth` and `indexed.get` of a locator element: `Some` of its locator below
    /// the count, else `None`.
    pub(super) fn packed_get(
        &mut self,
        header: ValueId,
        index: ValueId,
        elem: TyId,
        indexed: bool,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let (_, _, _, count) = self.span_parts(header, n)?;
        // A zero-sized result has no value to build, and none is owed (FORM #120).
        let Some(place) = self.rep_at(result, n)?.stored() else {
            return None;
        };
        let to = self.new_slot(place, n);
        let more = self.test(CompareOp::Lt, index, count, n);
        let (load, empty, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.branch(more, load, empty, n);
        self.start(load);
        if self.is_locator(elem) {
            let Some(Pointee::Place(PlaceTy::Declared(input))) =
                self.e.pointee_of(self.b.values[header.index()]).cloned()
            else {
                return None;
            };
            let output =
                self.place_row(self.bare(elem), "a sequence element requires a locator", n)?;
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: 1,
                },
                n,
            );
            let dest = self.address(
                AddressBase::Address(to),
                &[Step::CaseField { case: 1, field: 0 }],
                PlaceTy::Declared(output),
                n,
            );
            let source = self.address(AddressBase::Value(header), &[], PlaceTy::Declared(input), n);
            self.project_locator(
                dest,
                source,
                output,
                hirsel_core_ir::RtOp::LocatorElement { input, output },
                Some(index),
                n,
            )?;
        } else {
            let (blob, off, w) = self.packed_element_offset(header, elem, index, indexed, n)?;
            self.some_element(to, blob, off, w, elem, n)?;
        }
        self.jump(done, &[], n);
        self.start(empty);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        Some(self.pointer(to, n))
    }
    fn index_locator_places(&mut self, elem: TyId, n: NodeId) -> Option<[PlaceTy; 2]> {
        let span = self.p.core_decl_uncached("SeqSpan")?;
        let offsets = self.p.core_decl_uncached("FixedSpan")?;
        let span = self.t.mk(TyKind::Adt(span, vec![elem]));
        let offsets = self.t.mk(TyKind::Adt(offsets, vec![scalar(Scalar::U64)]));
        Some([
            self.rep_at(span, n)?.stored()?,
            self.rep_at(offsets, n)?.stored()?,
        ])
    }

    /// `seq.index_in(r, s)` (MEM-12): one region block in `r`, charged
    /// round8(24 + 8 count) (MEM-24): `{capacity @0, W=8 @8, count @16, offsets[0..count] @24}`.
    /// `SeqIndex` holds `{ seq: Locator(SeqSpan), offsets: Locator(FixedSpan(u64)) }`.
    /// A refusal is `Capacity` and charges nothing.
    pub(super) fn seq_index_in(
        &mut self,
        region: ValueId,
        span: ValueId,
        elem: TyId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let rid = self.place_row(result, "a sequence index needs a place", n)?;
        let to = self.new_slot(PlaceTy::Declared(rid), n);
        let [seq, offsets] = self.index_locator_places(elem, n)?;
        let sequence = self.address(AddressBase::Value(span), &[], seq, n);
        self.index_with_offsets(to, sequence, sequence, offsets, region, n)
    }

    fn index_with_offsets(
        &mut self,
        to: AddressId,
        seq: AddressId,
        source: AddressId,
        offsets: PlaceTy,
        region: ValueId,
        n: NodeId,
    ) -> Option<ValueId> {
        let PlaceTy::Declared(input) = self.b.addresses[source.index()].ty else {
            return None;
        };
        let PlaceTy::Declared(output) = offsets else {
            return None;
        };
        let table = self.address(AddressBase::Address(to), &[Step::Field(1)], offsets, n);
        self.copy_to_region(
            region,
            source,
            output,
            table,
            RtOp::SequenceOffsets { input, output },
            n,
        )?;
        let sequence = self.address(
            AddressBase::Address(to),
            &[Step::Field(0)],
            self.b.addresses[seq.index()].ty,
            n,
        );
        self.inst(
            Inst::Copy {
                to: sequence,
                from: seq,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Plain,
            },
            n,
        );
        Some(self.pointer(to, n))
    }
    /// `seq.get(x, i)` (MEM-12): a bounds check against the block's count and one
    /// offset load, then `Some` view of element `i`; `None` past the count.
    pub(super) fn seq_index_get(
        &mut self,
        index: ValueId,
        i: ValueId,
        elem: TyId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        if !self.live() {
            return None;
        }
        let elem = self.bare(elem);
        let Some(Pointee::Place(index_place)) =
            self.e.pointee_of(self.b.values[index.index()]).cloned()
        else {
            return None;
        };
        let [seq_place, offsets_place] = self.index_locator_places(elem, n)?;
        let root = self.address(AddressBase::Value(index), &[], index_place, n);
        let seq = self.address(AddressBase::Address(root), &[Step::Field(0)], seq_place, n);
        let offsets = self.address(
            AddressBase::Address(root),
            &[Step::Field(1)],
            offsets_place,
            n,
        );
        let (seq_blob, seq_at, w) = self.locator_parts(seq, n);
        let (offs_blob, offs_at, offsets_w) = self.locator_parts(offsets, n);
        let count = self.word_in(offs_blob, offs_at, offsets_w, n)?;
        // A zero-sized result has no value to build, and none is owed (FORM #120).
        let Some(place) = self.rep_at(result, n)?.stored() else {
            return None;
        };
        let to = self.new_slot(place, n);
        let more = self.test(CompareOp::Lt, i, count, n);
        let (load, empty, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.branch(more, load, empty, n);
        self.start(load);
        if self.is_locator(elem) {
            let PlaceTy::Declared(input) = index_place else {
                return None;
            };
            let output = self.place_row(elem, "a sequence index element requires a locator", n)?;
            self.inst(
                Inst::SetCase {
                    address: to,
                    case: 1,
                },
                n,
            );
            let dest = self.address(
                AddressBase::Address(to),
                &[Step::CaseField { case: 1, field: 0 }],
                PlaceTy::Declared(output),
                n,
            );
            self.project_locator(
                dest,
                root,
                output,
                RtOp::SeqIndexElement { input, output },
                Some(i),
                n,
            )?;
        } else {
            let eight = self.u64k(8, n)?;
            let iw = self.mul(i, eight, n);
            let entries = self.add(offs_at, offsets_w, n);
            let slot = self.add(entries, iw, n);
            let a = self.byte_at(offs_blob, slot, PlaceTy::Value(u64t), n)?;
            let off = self.read_bits(a, u64t, n);
            let second = self.add(seq_at, w, n);
            let data = self.add(second, w, n);
            let el = self.add(data, off, n);
            self.some_element(to, seq_blob, el, w, elem, n)?;
        }
        self.jump(done, &[], n);
        self.start(empty);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        Some(self.pointer(to, n))
    }
    /// `Some` of the packed element at `blob + off` into the option slot `to`.
    fn some_element(
        &mut self,
        to: AddressId,
        blob: AddressId,
        off: ValueId,
        w: ValueId,
        elem: TyId,
        n: NodeId,
    ) -> Option<()> {
        let el = self.compact_value_at(blob, off, w, elem, n)?;
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let er = self.rep_at(elem, n)?;
        if let Some(place) = er.stored() {
            let dest = self.address(
                AddressBase::Address(to),
                &[Step::CaseField { case: 1, field: 0 }],
                place,
                n,
            );
            let value = match er {
                Rep::Scalar(t) => self.read_bits(el, t, n),
                _ => self.pointer(el, n),
            };
            self.install(dest, er, Some(value), n);
        }
        Some(())
    }
    fn writer_lookup(
        &mut self,
        frame: ValueId,
        region: ValueId,
        index: Option<ValueId>,
        output: TypeId,
        operation: hirsel_core_ir::RtOp,
        n: NodeId,
    ) -> Option<AddressId> {
        let mut parameters = [frame, region]
            .map(|v| {
                let Ty::Ptr(pt) = self.b.values[v.index()] else {
                    unreachable!("typed writer and region")
                };
                Param::Borrow {
                    pt,
                    loan: Loan::View,
                }
            })
            .to_vec();
        if index.is_some() {
            parameters.push(Param::Value(Ty::Scalar(Scalar::U64)));
        }
        let signature = self.e.sig(Signature {
            params: parameters,
            dest: Some(output),
            results: vec![],
            anchors: hirsel_core_ir::writer_lookup_anchors().into(),
            never: false,
        });
        let to = self.new_slot(PlaceTy::Declared(output), n);
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Address(to), Arg::Value(frame), Arg::Value(region)]
                .into_iter()
                .chain(index.map(Arg::Value)),
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(operation),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(to)
    }

    /// The closed lookup returns a nonempty byte window for a plain element.
    /// Decode from that exact window before the local carrier goes out of scope.
    fn completed_plain(
        &mut self,
        blob: AddressId,
        elem: TyId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let place = self.rep_at(result, n)?.stored()?;
        let to = self.new_slot(place, n);
        let len = self.blob_len(blob, n);
        let zero = self.u64k(0, n)?;
        let present = self.test(CompareOp::Ne, len, zero, n);
        let (load, empty, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.branch(present, load, empty, n);
        self.start(load);
        // Plain packed scalars and records have width-independent encodings.
        let w = self.u64k(8, n)?;
        self.some_element(to, blob, zero, w, elem, n)?;
        self.jump(done, &[], n);
        self.start(empty);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(done, &[], n);
        self.start(done);
        Some(self.pointer(to, n))
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// MEM-4: whether the call `n` is the operand of a `?` or in its body's returned
    /// tail (the operand of `return`, or the result reached through blocks and `if`
    /// and `match` arms), never a `let` initializer, an argument, a scrutinee or a
    /// discarded expression.
    pub(super) fn writer_placed(&mut self, n: NodeId) -> bool {
        if self.writer_sites.is_none() {
            let tree = &self.item.tree;
            let mut sites = HashSet::default();
            let mut stack = vec![(self.item.root, false)];
            while let Some((m, tail)) = stack.pop() {
                let kids = tree.children(m);
                match tree.node(m).kind {
                    NodeKind::Call => {
                        if tail {
                            sites.insert(m);
                        }
                        stack.extend(kids.iter().map(|&k| (k, false)));
                    }
                    NodeKind::Group | NodeKind::Return | NodeKind::Region | NodeKind::Labelled => {
                        let tail = tail || tree.node(m).kind == NodeKind::Return;
                        stack.extend(kids.iter().map(|&k| (k, tail)));
                    }
                    NodeKind::Try => {
                        stack.extend(kids.iter().enumerate().map(|(i, &k)| (k, i == 0)));
                    }
                    NodeKind::Block => {
                        for (i, &st) in kids.iter().enumerate() {
                            if i + 1 == kids.len()
                                && tree.node(st).kind == NodeKind::ExpressionStatement
                            {
                                stack.push((tree.children(st)[0], tail));
                            } else {
                                stack.push((st, false));
                            }
                        }
                    }
                    NodeKind::If => {
                        stack.extend(kids.iter().enumerate().map(|(i, &k)| (k, tail && i > 0)));
                    }
                    NodeKind::Arm => {
                        let last = kids.len().saturating_sub(1);
                        stack.extend(
                            kids.iter()
                                .enumerate()
                                .map(|(i, &k)| (k, tail && i == last)),
                        );
                    }
                    NodeKind::Match => {
                        stack.extend(kids.iter().enumerate().map(|(i, &k)| (k, tail && i > 0)));
                    }
                    NodeKind::Function
                    | NodeKind::Drop
                    | NodeKind::CloneHook
                    | NodeKind::Closure
                    | NodeKind::ScopedClosure => {
                        let last = kids.len().saturating_sub(1);
                        stack.extend(kids.iter().enumerate().map(|(i, &k)| (k, i == last)));
                    }
                    _ => stack.extend(kids.iter().map(|&k| (k, false))),
                }
            }
            self.writer_sites = Some(sites);
        }
        self.writer_sites.as_ref().is_some_and(|s| s.contains(&n))
    }
}
