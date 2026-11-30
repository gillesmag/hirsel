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
    failed: Option<BlockId>,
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
        let which = usize::from(words == 6);
        let names = [
            hirsel_core_ir::WRITER_STATE_SHAPE,
            hirsel_core_ir::WRITER_DEST_STATE_SHAPE,
        ];
        let (row, _) = crate::layout::intern_shape(
            &mut self.e.module.types,
            &mut self.e.types,
            hirsel_core_layout::Shape {
                presentation: Default::default(),
                name: names[which].into(),
                repr: hirsel_core_layout::Repr::Scoped,
                carried: hirsel_core_layout::Carried::Address,
                body: hirsel_core_layout::Body::Record(
                    (0..words)
                        .map(|i| hirsel_core_layout::Field {
                            name: format!("w{i}"),
                            ty: hirsel_core_layout::FieldTy::Scalar(Scalar::U64),
                        })
                        .collect(),
                ),
                finalizer: None,
                clone: None,
                codec: None,
                key_codec: None,
                grant: 0,
                send: false,
                held: None,
            },
        );
        TypeId(row.0)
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
        let row = self.writer_state_type(if offset >= 40 { 6 } else { 5 });
        let root = self.address(AddressBase::Value(pointer), &[], PlaceTy::Declared(row), n);
        let offset = self.u64k(offset, n)?;
        Some(self.address(
            AddressBase::Address(root),
            &[Step::Byte(offset)],
            PlaceTy::Value(t),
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
    fn words(&mut self, k: u64, n: NodeId) -> Option<AddressId> {
        let ty = self.t.mk(TyKind::Array(scalar(Scalar::U64), k));
        let id = self.place_row(ty, "a built-in operand without a place is not built", n)?;
        Some(self.new_slot(PlaceTy::Declared(id), n))
    }
    fn over(&mut self, sinks: &mut Sinks) -> BlockId {
        *sinks.over.get_or_insert_with(|| self.new_block(&[]))
    }
    /// An operand evaluated since `mark` made temporaries: until they end, a write
    /// that does not fit leaves through a block that drops them first, so no drop
    /// runs on a path where they were never made (LANG-6).
    fn operand_over(&mut self, sinks: &mut Sinks, mark: usize) -> Option<(BlockId, BlockId)> {
        if self.owner_mark() == mark || !self.live() {
            return None;
        }
        let shared = self.over(sinks);
        let mine = self.new_block(&[]);
        sinks.over = Some(mine);
        Some((mine, shared))
    }
    /// The operand's bytes are copied: its temporaries end here, and on its
    /// overflow edge before the shared one.
    fn end_operand(
        &mut self,
        sinks: &mut Sinks,
        mark: usize,
        over: Option<(BlockId, BlockId)>,
        n: NodeId,
    ) {
        let Some((mine, shared)) = over else {
            return;
        };
        sinks.over = Some(shared);
        self.side(mine, |cx| {
            cx.clean_temps(mark, n);
            cx.jump(shared, &[], n);
        });
        self.end_owners(mark, None, true, n);
    }
    fn failed(&mut self, sinks: &mut Sinks) -> BlockId {
        *sinks
            .failed
            .get_or_insert_with(|| self.new_block(&[Ty::Ptr]))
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
        blob: ValueId,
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
            let a = self.address(
                AddressBase::Value(blob),
                &[Step::Byte(at)],
                PlaceTy::Value(Ty::Scalar(s)),
                n,
            );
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
    fn store_at(&mut self, blob: ValueId, at: ValueId, v: ValueId, n: NodeId) {
        let t = self.b.values[v.index()];
        let a = self.address(
            AddressBase::Value(blob),
            &[Step::Byte(at)],
            PlaceTy::Value(t),
            n,
        );
        self.inst(
            Inst::Store {
                address: a,
                value: v,
            },
            n,
        );
    }

    /// A new writer for a `ty` at the build's next byte, its header reserved.
    fn new_frame(
        &mut self,
        state: ValueId,
        ty: TyId,
        sinks: &mut Sinks,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let w = self.state_word(state, 24, u64t, n)?;
        let start = match self.shape(ty) {
            Shape::Text => self.reserve(state, w, sinks, n)?,
            Shape::Seq | Shape::Indexed => {
                let two = self.add(w, w, n);
                self.reserve(state, two, sinks, n)?
            }
            Shape::Other => {
                // A writer that reserves nothing still fails once the build has.
                let zero = self.u64k(0, n)?;
                self.reserve(state, zero, sinks, n)?
            }
        };
        let f = self.words(5, n)?;
        let zero = self.u64k(0, n)?;
        self.put_word(AddressBase::Address(f), &[], 0, state, n)?;
        self.put_word(AddressBase::Address(f), &[], 8, start, n)?;
        self.put_word(AddressBase::Address(f), &[], 16, zero, n)?;
        self.put_word(AddressBase::Address(f), &[], 24, zero, n)?;
        self.put_word(AddressBase::Address(f), &[], 32, zero, n)?;
        Some(self.pointer(f, n))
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
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        let ok = [Step::CaseField { case: 0, field: 0 }];
        self.put_word(AddressBase::Address(to), &ok, 0, blob, n)?;
        self.put_word(AddressBase::Address(to), &ok, 8, start, n)
    }
    fn poison_writer(&mut self, state: ValueId, n: NodeId) -> Option<()> {
        let one = self.u64k(1, n)?;
        self.store_state_word(state, 32, one, n)?;
        // Admission bounds bytes by MAX-HEAD-7, so end is at most MAX-7.
        // MAX is therefore above end; adding any positive size overflows,
        // while a zero-size reservation fails the unchanged capacity test.
        // Completed views use recorded frame offsets, never this cursor, and
        // publication reads it only after checking the sticky error flag.
        let stopped = self.u64k(u64::MAX, n)?;
        self.store_state_word(state, 8, stopped, n)
    }
    /// End an operation: its sinks write their errors into `to` and mark the build
    /// failed; everything continues at `join`.
    fn close_sinks(
        &mut self,
        sinks: Sinks,
        state: ValueId,
        to: AddressId,
        eid: TypeId,
        join: BlockId,
        n: NodeId,
    ) -> Option<()> {
        if let Some(over) = sinks.over {
            self.start(over);
            self.poison_writer(state, n)?;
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
        if let Some(failed) = sinks.failed {
            self.start(failed);
            let from = self.block_params(failed)[0];
            self.poison_writer(state, n)?;
            let e = self.error_place(to, eid, n);
            self.copy_to(e, from, eid, n);
            self.jump(join, &[], n);
        }
        self.start(join);
        Some(())
    }
    fn raise_bounds(&mut self, n: NodeId) {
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
    fn or_bounds(&mut self, c: ValueId, n: NodeId) {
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
            false,
            Callable::Scoped,
        )))
    }

    /// Call `f` (of type `fty`) with a new writer for a `ty`; continue once it returned
    /// the child of that writer's completed value. Its error goes to `failed`.
    fn run_callback(
        &mut self,
        state: ValueId,
        ty: TyId,
        fty: TyId,
        f: ValueId,
        sinks: &mut Sinks,
        n: NodeId,
    ) -> Option<()> {
        let u64t = Ty::Scalar(Scalar::U64);
        let frame = self.new_frame(state, ty, sinks, n)?;
        let r = self.call_lowered(fty, f, &[Some(frame)], n)?;
        let TyKind::Fn(_, rt, _, _) = self.t.kind(fty).clone() else {
            self.gap(n, "a builder callback that is not a function is not built");
            return None;
        };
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
        let zero = self.konst(Ty::Scalar(Scalar::U32), 0, n)?;
        let ok = self.test(CompareOp::Eq, case, zero, n);
        let (good, bad) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(ok, good, bad, n);
        self.start(bad);
        let error = self.prelude("BuildError", n)?;
        let error = self.t.mk(TyKind::Adt(error, vec![]));
        let eid = self.place_row(error, "a build error without a place is not built", n)?;
        let e = self.address(
            AddressBase::Address(at),
            &[Step::CaseField { case: 1, field: 0 }],
            PlaceTy::Declared(eid),
            n,
        );
        let e = self.pointer(e, n);
        let failed = self.failed(sinks);
        self.jump(failed, &[e], n);
        self.start(good);
        let child = [Step::CaseField { case: 0, field: 0 }];
        let id = self.word_at(AddressBase::Address(at), &child, 0, Ty::Ptr, n)?;
        let id = self.read_bits(id, Ty::Ptr, n);
        let offset = self.word_at(AddressBase::Address(at), &child, 8, u64t, n)?;
        let offset = self.read_bits(offset, u64t, n);
        let blob = self.state_word(state, 0, Ty::Ptr, n)?;
        let start = self.get_word(AddressBase::Value(frame), 8, u64t, n)?;
        let done = self.get_word(AddressBase::Value(frame), 24, u64t, n)?;
        // MEM-4: the child must be the one of the frame handed out.
        let same = self.test(CompareOp::Eq, id, blob, n);
        self.or_bounds(same, n);
        let here = self.test(CompareOp::Eq, offset, start, n);
        self.or_bounds(here, n);
        let zero = self.u64k(0, n)?;
        let complete = self.test(CompareOp::Ne, done, zero, n);
        self.or_bounds(complete, n);
        Some(())
    }

    /// Complete the frame: its child `{blob, start}`.
    fn complete(&mut self, frame: ValueId, n: NodeId) -> Option<(ValueId, ValueId)> {
        let u64t = Ty::Scalar(Scalar::U64);
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let blob = self.state_word(state, 0, Ty::Ptr, n)?;
        let start = self.get_word(AddressBase::Value(frame), 8, u64t, n)?;
        let one = self.u64k(1, n)?;
        self.put_word(AddressBase::Value(frame), &[], 24, one, n)?;
        Some((blob, start))
    }

    /// `n` is `emit(f)`: the callback node.
    fn emit_callback(&self, a: NodeId) -> Option<NodeId> {
        if self.kind(a) != NodeKind::Call {
            return None;
        }
        let c = self.kids(a);
        if c.len() != 2 || self.kind(c[0]) != NodeKind::Path {
            return None;
        }
        match self.p.target(self.at, c[0]) {
            Some(Target::Definition(id)) => match self.p.by_definition[id.0 as usize].as_ref() {
                Some(Def::Fn(f)) if self.is_emit(*f as usize) => Some(c[1]),
                _ => None,
            },
            _ => None,
        }
    }
    pub(super) fn is_emit(&self, f: usize) -> bool {
        let g = &self.p.fns[f];
        g.body.is_none()
            && g.path.package_is("core", "1")
            && g.path.0.modules == ["core"]
            && g.path.0.name == "emit"
    }

    /// The case, fields and operands of the construction literal `a` of decl `d`.
    #[allow(clippy::type_complexity)]
    fn literal_parts(
        &mut self,
        a: NodeId,
        d: DeclId,
    ) -> Option<(
        Option<u32>,
        &'c [crate::decls::FieldDecl],
        bool,
        &'c [NodeId],
    )> {
        let p: &'c Program<'a> = self.p;
        let (callee, args): (NodeId, &'c [NodeId]) = match self.kind(a) {
            NodeKind::Call => {
                let c: &'c [NodeId] = self.kids(a);
                (c[0], &c[1..])
            }
            NodeKind::Path => (a, &[]),
            _ => return None,
        };
        if self.kind(callee) != NodeKind::Path {
            return None;
        }
        let decl = &p.decls[d.index()];
        match p.target(self.at, callee)? {
            Target::ContextualConstructor { name } => {
                self.out.constructor_types.insert(decl.path.clone());
                let text = p.index.symbols.text(*name);
                match &decl.body {
                    DeclBody::Variant(cs) => {
                        let i = cs.iter().position(|c| c.name == text)?;
                        Some((Some(i as u32), &cs[i].fields, cs[i].labelled, args))
                    }
                    DeclBody::Record(fs) if decl.path.0.name == text => {
                        Some((None, fs, true, args))
                    }
                    _ => None,
                }
            }
            Target::Definition(id) => match (p.by_definition[id.0 as usize].as_ref(), &decl.body) {
                (Some(Def::Type(x)), DeclBody::Record(fs)) if *x == d && !args.is_empty() => {
                    Some((None, fs, true, args))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Write a `ty` from operand `a` at the build's next byte (MEM-4): `emit(f)`, a
    /// construction literal of a compact type, a view of a `String` for a `Text`, or a
    /// value of a plain type. `writer` is the writer type the build's writers share.
    fn write_operand(
        &mut self,
        state: ValueId,
        writer: TyId,
        ty: TyId,
        a: NodeId,
        sinks: &mut Sinks,
    ) -> Option<()> {
        // A field's anchor to its holder's region (MEM-6) is not part of its writer.
        let ty = self.bare(ty);
        if let Some(f) = self.emit_callback(a) {
            let fty = self.writer_fn(writer, ty)?;
            let (_, fv) = self.expr(
                f,
                Some(Want {
                    ty: fty,
                    view: false,
                    payload: 0,
                }),
            );
            return self.run_callback(state, ty, fty, fv?, sinks, a);
        }
        if let Some((d, _)) = self.compact_adt(ty) {
            let Some((case, fields, labelled, args)) = self.literal_parts(a, d) else {
                let _ = self.expr(a, None);
                self.refuse(
                    "MEM-4",
                    a,
                    "an emitted compact value is a construction literal of its type",
                );
                return None;
            };
            let k = fields.len();
            if args.len() != k {
                let at = self.span(args.get(k).copied().unwrap_or(a));
                self.refuse_arity_at(at, args.len(), k, format!("expected {k} arguments"));
                return None;
            }
            let ftys = self.compact_fields(ty, case);
            let ftys = self.named(
                ftys,
                "an emitted literal of a type without fields is not built",
                a,
            )?;
            if let Some(c) = case {
                let cases = self.variant_cases(ty);
                let s = Self::tag_scalar(self.named(
                    cases,
                    "an emitted case of a type without cases is not built",
                    a,
                )?);
                let size = self.u64k(s.size(), a)?;
                let at = self.reserve(state, size, sinks, a)?;
                let tag = self.konst(Ty::Scalar(s), u64::from(c), a)?;
                let blob = self.state_word(state, 0, Ty::Ptr, a)?;
                self.store_at(blob, at, tag, a);
            }
            for (i, (&e, f)) in args.iter().zip(fields).enumerate() {
                let e = self.constructor_argument(e, f, labelled)?;
                self.write_operand(state, writer, ftys[i], e, sinks)?;
            }
            return Some(());
        }
        match self.shape(ty) {
            Shape::Text => {
                let mark = self.owner_mark();
                let s = self.string_view(a)?;
                let over = self.operand_over(sinks, mark);
                let w = self.state_word(state, 24, Ty::Scalar(Scalar::U64), a)?;
                let len = self.get_word(AddressBase::Value(s), 8, Ty::Scalar(Scalar::U64), a)?;
                let k = self.add(w, len, a);
                let at = self.reserve(state, k, sinks, a)?;
                let blob = self.state_word(state, 0, Ty::Ptr, a)?;
                self.put_w(blob, at, w, len, a)?;
                let data = self.add(at, w, a);
                self.copy_string(blob, data, s, len, a)?;
                self.end_operand(sinks, mark, over, a);
                Some(())
            }
            Shape::Seq | Shape::Indexed => {
                let _ = self.expr(a, None);
                self.refuse("MEM-4", a, "a sequence is written through `emit(f)`");
                None
            }
            Shape::Other if self.role_of(ty).is_some_and(|r| r.0 == Role::FixedSpan) => {
                self.write_span(state, ty, a, sinks)
            }
            Shape::Other => {
                let (_, v) = self.expr(a, expect(ty));
                let v = v?;
                if let Some(size) = self.packed_plain_size(ty) {
                    let k = self.u64k(size, a)?;
                    let at = self.reserve(state, k, sinks, a)?;
                    let blob = self.state_word(state, 0, Ty::Ptr, a)?;
                    let r = self.rep_at(ty, a)?;
                    return self.encode_plain(blob, at, ty, r, v, a);
                }
                self.gap(a, "this field of an emitted literal is not built");
                None
            }
        }
    }
    /// Write a `FixedSpan[T]` from a view of a `List[T]` (MEM-4, MEM-12): one fit check
    /// for the `W`-wide count and the elements at `T`'s packed stride, then the count and
    /// each element encoded in order.
    fn write_span(&mut self, state: ValueId, ty: TyId, a: NodeId, sinks: &mut Sinks) -> Option<()> {
        let u64t = Ty::Scalar(Scalar::U64);
        let elem = self.role_of(ty).and_then(|(_, xs)| xs.first().copied());
        let elem = self.named(elem, "a fixed span without an element type is not built", a)?;
        let list = self.prelude("List", a)?;
        let list = self.t.mk(TyKind::Adt(list, vec![elem]));
        let mark = self.owner_mark();
        let (t, v) = self.operand(a, expect(list));
        self.coerce(
            t,
            Want {
                ty: list,
                view: false,
                payload: 0,
            },
            a,
        );
        let xs = v?;
        let Some(packed) = self.packed_plain_size(elem) else {
            self.unencoded_element(elem, a);
            return None;
        };
        let r = self.rep_at(elem, a)?;
        let over = self.operand_over(sinks, mark);
        let count = self.get_word(AddressBase::Value(xs), 8, u64t, a)?;
        let w = self.state_word(state, 24, u64t, a)?;
        let stride = self.u64k(packed, a)?;
        let bytes = self.mul(count, stride, a);
        let k = self.add(w, bytes, a);
        let at = self.reserve(state, k, sinks, a)?;
        let blob = self.state_word(state, 0, Ty::Ptr, a)?;
        self.put_w(blob, at, w, count, a)?;
        let first = self.add(at, w, a);
        let data = self.get_word(AddressBase::Value(xs), 0, Ty::Ptr, a)?;
        let size = self.layout_size(elem, false, a)?;
        let zero = self.u64k(0, a)?;
        let head = self.new_block(&[u64t]);
        let (body, done) = (self.new_block(&[]), self.new_block(&[]));
        self.jump(head, &[zero], a);
        self.start(head);
        let i = self.block_params(head)[0];
        let more = self.test(CompareOp::Lt, i, count, a);
        self.branch(more, body, done, a);
        self.start(body);
        let from = self.mul(i, size, a);
        let x = match r {
            Rep::Scalar(t) => {
                let place = self.address(
                    AddressBase::Value(data),
                    &[Step::Byte(from)],
                    PlaceTy::Value(t),
                    a,
                );
                let x = self.value(t);
                self.inst(
                    Inst::Read {
                        result: x,
                        address: place,
                        mode: ReadMode::Bits,
                    },
                    a,
                );
                x
            }
            Rep::Place(id) => {
                let place = self.address(
                    AddressBase::Value(data),
                    &[Step::Byte(from)],
                    PlaceTy::Declared(id),
                    a,
                );
                self.pointer(place, a)
            }
            _ => {
                self.unencoded_element(elem, a);
                return None;
            }
        };
        let off = self.mul(i, stride, a);
        let to = self.add(first, off, a);
        self.encode_plain(blob, to, elem, r, x, a)?;
        let one = self.u64k(1, a)?;
        let next = self.add(i, one, a);
        self.jump(head, &[next], a);
        self.start(done);
        self.end_operand(sinks, mark, over, a);
        Some(())
    }
    /// Copy the `len` bytes of the `String` that `s` points at to `blob + at`.
    fn copy_string(
        &mut self,
        blob: ValueId,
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
        let data = self.get_word(AddressBase::Value(s), 0, Ty::Ptr, n)?;
        let u8t = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let to = self.address(AddressBase::Value(blob), &[Step::Byte(at)], u8t, n);
        let from = self.address(AddressBase::Value(data), &[], u8t, n);
        self.inst(
            Inst::Copy {
                to,
                from,
                bytes: len,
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
        let mut found = vec![None; g.generics.len()];
        if let Some(w) = want
            && let Some(result) = self.expected_part(g.result, w)
        {
            self.unify(result, w.ty, &mut found);
        }
        self.call_seq += 1;
        let call = self.call_seq;
        let mut writer = None;
        let pt = g.params[0].ty;
        if !self.argument(Mode::Take, pt, call, 0, args[0], &mut found, &mut writer) {
            let (t, v) = self.expr(args[0], None);
            self.arg_ty(pt, t, args[0], &mut found);
            writer = v;
        }
        let Some(ty) = found[0].filter(|&t| t != ERROR) else {
            if !self.broken {
                self.refuse_open_type_parameters(n, g, &found, &[0]);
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
        let (to, eid) = self.build_result(result, n)?;
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let mut sinks = Sinks::default();
        let join = self.new_block(&[]);
        if shape == Shape::Text {
            // The header was reserved with the writer; the bytes follow it.
            let mark = self.owner_mark();
            let s = self.string_view(x)?;
            let over = self.operand_over(&mut sinks, mark);
            self.push_bytes(state, s, &mut sinks, n)?;
            self.end_operand(&mut sinks, mark, over, n);
            self.close_text(frame, n)?;
        } else {
            self.write_operand(state, wty, ty, x, &mut sinks)?;
        }
        let (blob, start) = self.complete(frame, n)?;
        self.ok_child(to, blob, start, n)?;
        self.jump(join, &[], n);
        self.close_sinks(sinks, state, to, eid, join, n)?;
        Some(self.pointer(to, n))
    }
    /// A pointer to the `String` a `Text` is written from: a place is viewed for the
    /// copy, never moved (OWN-7); any other operand is a `String` value.
    fn string_view(&mut self, a: NodeId) -> Option<ValueId> {
        let string = self.prelude("String", a)?;
        let string = self.t.mk(TyKind::Adt(string, vec![]));
        let (t, v) = self.operand(a, expect(string));
        self.coerce(
            t,
            Want {
                ty: string,
                view: false,
                payload: 0,
            },
            a,
        );
        v
    }
    fn push_bytes(
        &mut self,
        state: ValueId,
        s: ValueId,
        sinks: &mut Sinks,
        n: NodeId,
    ) -> Option<()> {
        let len = self.get_word(AddressBase::Value(s), 8, Ty::Scalar(Scalar::U64), n)?;
        let at = self.reserve(state, len, sinks, n)?;
        let blob = self.state_word(state, 0, Ty::Ptr, n)?;
        self.copy_string(blob, at, s, len, n)
    }
    /// Write a `Text` frame's byte count into its reserved header.
    fn close_text(&mut self, frame: ValueId, n: NodeId) -> Option<()> {
        let u64t = Ty::Scalar(Scalar::U64);
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let (blob, used) = (
            self.state_word(state, 0, Ty::Ptr, n)?,
            self.state_word(state, 8, u64t, n)?,
        );
        let w = self.state_word(state, 24, u64t, n)?;
        let start = self.get_word(AddressBase::Value(frame), 8, u64t, n)?;
        let body = self.add(start, w, n);
        let len = self.word_op(BinaryOp::Sub, used, body, n);
        self.put_w(blob, start, w, len, n)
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
            ("core", "clone") => self.clone_value(tys[0], tys[1], vals[0]?, result, n),
            ("core", "clone_in") => self.clone_region_value(tys[1], vals[0]?, vals[1]?, result, n),
            ("core", "build_in") => {
                let fty = subst(&mut self.t, g.params[2].ty, tys);
                self.build_in(tys[0], vals[0]?, vals[1]?, fty, vals[2]?, result, n)
            }
            ("core", "build_stream_in") => {
                let fty = subst(&mut self.t, g.params[2].ty, tys);
                self.build_stream_in(tys[0], vals[0]?, vals[1]?, fty, vals[2]?, result, n)
            }
            ("core", "finish") => {
                let blob = self.get_word(AddressBase::Value(vals[0]?), 0, Ty::Ptr, n)?;
                let root =
                    self.get_word(AddressBase::Value(vals[0]?), 8, Ty::Scalar(Scalar::U64), n)?;
                let to = self.new_locator(tys[0], blob, root, n)?;
                Some(self.pointer(to, n))
            }
            ("core", "finish_trim") => {
                // MEM-24: lower the blob's charge from round8(n) to round8(used), then
                // publish as `finish` does.
                let u64t = Ty::Scalar(Scalar::U64);
                let b = AddressBase::Value(vals[0]?);
                let blob = self.get_word(b, 0, Ty::Ptr, n)?;
                let root = self.get_word(b, 8, u64t, n)?;
                let used = self.get_word(b, 16, u64t, n)?;
                let region = self.get_word(b, 24, Ty::Ptr, n)?;
                let entry = self.get_word(b, 32, u64t, n)?;
                let bytes = self.get_word(AddressBase::Value(blob), 0, u64t, n)?;
                let previous = self.round8(bytes, n)?;
                let charge = self.round8(used, n)?;
                self.inst(
                    Inst::Trim {
                        block: blob,
                        region,
                        entry,
                        previous,
                        charge,
                    },
                    n,
                );
                let to = self.new_locator(tys[0], blob, root, n)?;
                Some(self.pointer(to, n))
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
                let frame = self.read_writer(vals[0]?, n)?;
                let fty = subst(&mut self.t, g.params[1].ty, tys);
                self.append(frame, tys[1], fty, vals[1]?, result, n)
            }
            ("writer", "scalar") => {
                let frame = self.read_writer(vals[0]?, n)?;
                self.writer_scalar(frame, vals[1]?, result, n)
            }
            ("writer", "push") => {
                let frame = self.read_writer(vals[0]?, n)?;
                let (to, eid) = self.build_result(result, n)?;
                let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
                let mut sinks = Sinks::default();
                let join = self.new_block(&[]);
                self.push_bytes(state, vals[1]?, &mut sinks, n)?;
                self.inst(
                    Inst::SetCase {
                        address: to,
                        case: 0,
                    },
                    n,
                );
                self.jump(join, &[], n);
                self.close_sinks(sinks, state, to, eid, join, n)?;
                Some(self.pointer(to, n))
            }
            ("writer", "close") => self.close(tys[0], vals[0]?, result, n),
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
                let frame = self.read_writer(vals[0]?, n)?;
                self.completed(frame, tys[1], index, result, n)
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
        let u64t = Ty::Scalar(Scalar::U64);
        let ty = self.bare(ty);
        let head = self.u64k(HEAD, n)?;
        let is_index = matches!(self.role_of(ty), Some((Role::SeqIndex, _)));
        let (source, start, bytes, locator) = if is_index {
            // An index holds a reference to the same sequence and its own offset table.
            let index = self.get_word(AddressBase::Value(from), 0, Ty::Ptr, n)?;
            let count = self.get_word(AddressBase::Value(index), 16, u64t, n)?;
            let eight = self.u64k(8, n)?;
            let slots = self.mul(count, eight, n);
            (index, self.u64k(0, n)?, self.add_k(slots, 24, n)?, None)
        } else {
            let (blob, offset, w) = self.locator(from, n)?;
            if has_bounds(&self.p.decls, &self.t, ty, &self.params) & crate::STREAMABLE != 0 {
                let end = self.skip(blob, offset, w, ty, n)?;
                (
                    blob,
                    offset,
                    self.word_op(BinaryOp::Sub, end, offset, n),
                    Some((head, w)),
                )
            } else {
                let used = self.get_word(AddressBase::Value(blob), 0, u64t, n)?;
                (blob, head, used, Some((offset, w)))
            }
        };
        let charge = self.round8(bytes, n)?;
        let size = if is_index {
            bytes
        } else {
            self.add(bytes, head, n)
        };
        let rid = self.place_row(result, "a built-in result without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(rid), n);
        let block = self.value(Ty::Ptr);
        let available = self.value(u64t);
        self.inst(
            Inst::Alloc {
                result: block,
                available,
                region_entry: None,
                kind: AllocKind::Region,
                place: AllocPlace::Region(region),
                charge,
                overflow: None,
                size,
                align: 8,
            },
            n,
        );
        let null = self.konst(Ty::Ptr, 0, n)?;
        let admitted = self.test(CompareOp::Ne, block, null, n);
        self.raise_unless(admitted, charge, available, n);
        let byte = PlaceTy::Value(Ty::Scalar(Scalar::U8));
        let from = self.address(AddressBase::Value(source), &[Step::Byte(start)], byte, n);
        let steps = [Step::Byte(head)];
        let data = self.address(
            AddressBase::Value(block),
            if is_index { &[] } else { &steps },
            byte,
            n,
        );
        self.inst(
            Inst::Copy {
                to: data,
                from,
                bytes,
            },
            n,
        );
        self.put_word(AddressBase::Address(to), &[], 0, block, n)?;
        if let Some((offset, w)) = locator {
            self.put_word(AddressBase::Value(block), &[], 0, bytes, n)?;
            self.put_word(AddressBase::Value(block), &[], 8, w, n)?;
            self.put_word(AddressBase::Address(to), &[], 8, offset, n)?;
        }
        Some(self.pointer(to, n))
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

    /// The frame a `mut` or viewed writer argument's place holds.
    fn read_writer(&mut self, place: ValueId, n: NodeId) -> Option<ValueId> {
        self.get_word(AddressBase::Value(place), 0, Ty::Ptr, n)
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
        let u64t = Ty::Scalar(Scalar::U64);
        let w: u64 = match (self.compact_adt(ty), self.shape(ty)) {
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
        self.compact_root(ty, w, n)?;
        let (to, eid) = self.build_result(result, n)?;
        let join = self.new_block(&[]);
        let mut sinks = Sinks::default();
        // The blob cap of `W` (MEM-9), checked before anything is admitted.
        let cap = if w == 8 { u64::MAX } else { (1 << (8 * w)) - 1 };
        let cap = self.u64k(cap, n)?;
        let big = self.test(CompareOp::Gt, bytes, cap, n);
        let (capped, admit) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(big, capped, admit, n);
        self.start(capped);
        let e = self.error_place(to, eid, n);
        self.inst(
            Inst::SetCase {
                address: e,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.start(admit);
        let (blob, entry) = self.admit_blob(region, bytes, true, n)?;
        let wv = self.u64k(w, n)?;
        let head = self.u64k(HEAD, n)?;
        self.put_word(AddressBase::Value(blob), &[], 0, bytes, n)?;
        self.put_word(AddressBase::Value(blob), &[], 8, wv, n)?;
        let s = self.writer_state_slot(5, n);
        let end = self.add(bytes, head, n);
        let zero = self.u64k(0, n)?;
        self.put_word(AddressBase::Address(s), &[], 0, blob, n)?;
        self.put_word(AddressBase::Address(s), &[], 8, head, n)?;
        self.put_word(AddressBase::Address(s), &[], 16, end, n)?;
        self.put_word(AddressBase::Address(s), &[], 24, wv, n)?;
        self.put_word(AddressBase::Address(s), &[], 32, zero, n)?;
        let state = self.pointer(s, n);
        self.run_callback(state, ty, fty, f, &mut sinks, n)?;
        // A build whose writes failed publishes nothing, whatever its callback returned.
        let failed = self.state_word(state, 32, u64t, n)?;
        let bad = self.test(CompareOp::Ne, failed, zero, n);
        let over = self.over(&mut sinks);
        let good = self.new_block(&[]);
        self.branch(bad, over, good, n);
        self.start(good);
        // The root is where the callback's frame started: the first byte after the head.
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        // The builder also keeps what `finish_trim` refunds against: the bytes used,
        // the region and the payer entry its blob was admitted under (MEM-24).
        let ok = [Step::CaseField { case: 0, field: 0 }];
        let used = self.state_word(state, 8, u64t, n)?;
        let used = self.word_op(BinaryOp::Sub, used, head, n);
        self.put_word(AddressBase::Address(to), &ok, 0, blob, n)?;
        self.put_word(AddressBase::Address(to), &ok, 8, head, n)?;
        self.put_word(AddressBase::Address(to), &ok, 16, used, n)?;
        self.put_word(AddressBase::Address(to), &ok, 24, region, n)?;
        self.put_word(AddressBase::Address(to), &ok, 32, entry?, n)?;
        self.jump(join, &[], n);
        self.close_build_sinks(sinks, state, to, eid, join, n)
    }
    /// Admit a blob of `bytes` after its 16-byte head in `region`, charged round8(n)
    /// (MEM-24). A refusal writes `Error(Capacity(c))` into `to` and goes to `join`; the
    /// block left current is the admitted one.
    #[allow(clippy::too_many_arguments)]
    fn admit_blob(
        &mut self,
        region: ValueId,
        bytes: ValueId,
        entry: bool,
        n: NodeId,
    ) -> Option<(ValueId, Option<ValueId>)> {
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
        let blob = self.value(Ty::Ptr);
        let available = self.value(u64t);
        let region_entry = entry.then(|| self.value(u64t));
        self.inst(
            Inst::Alloc {
                result: blob,
                available,
                region_entry,
                kind: AllocKind::Region,
                place: AllocPlace::Region(region),
                charge,
                overflow: Some(huge),
                size,
                align: 8,
            },
            n,
        );
        let null = self.konst(Ty::Ptr, 0, n)?;
        let admitted = self.test(CompareOp::Ne, blob, null, n);
        self.raise_unless(admitted, charge, available, n);
        Some((blob, region_entry))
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
    /// The literal arguments of `fields`, their labels checked (LANG-9, LANG-11).
    fn literal_args(
        &mut self,
        a: NodeId,
        fields: &[crate::decls::FieldDecl],
        labelled: bool,
        args: &[NodeId],
    ) -> Option<Vec<NodeId>> {
        let k = fields.len();
        if args.len() != k {
            let at = self.span(args.get(k).copied().unwrap_or(a));
            self.refuse_arity_at(at, args.len(), k, format!("expected {k} arguments"));
            return None;
        }
        let mut out = Vec::with_capacity(k);
        for (&e, f) in args.iter().zip(fields) {
            out.push(self.constructor_argument(e, f, labelled)?);
        }
        Some(out)
    }
    fn child_of(&mut self, ty: TyId) -> Option<TyId> {
        let child = self.p.core_decl("Child")?;
        Some(self.t.mk(TyKind::Adt(child, vec![ty])))
    }
    /// Evaluate the operand `a` of a put's `ty` into `pieces`, left to right (MEM-4).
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
            let args = self.literal_args(a, fields, labelled, args)?;
            let ftys = self.compact_fields(ty, case)?;
            if let Some(c) = case {
                pieces.push(Piece::Tag(Self::tag_scalar(self.variant_cases(ty)?), c));
            }
            for (fty, e) in ftys.into_iter().zip(args) {
                self.put_pieces(fty, e, pieces)?;
            }
            return Some(());
        }
        let typed = |cx: &mut Self, want: TyId| -> Option<ValueId> {
            let (t, v) = cx.expr(a, expect(want));
            cx.coerce(
                t,
                Want {
                    ty: want,
                    view: false,
                    payload: 0,
                },
                a,
            );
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
    /// The case of the `Option[Child]` at `o` (1 is `Some`) and its payload's address.
    fn opt_child(&mut self, o: ValueId, ty: TyId, n: NodeId) -> Option<(ValueId, AddressId)> {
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
        let payload = self.address(
            AddressBase::Address(at),
            &[Step::CaseField { case: 1, field: 0 }],
            PlaceTy::Declared(wid),
            n,
        );
        Some((some, payload))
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
        blob: ValueId,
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
        let mut found = vec![None; g.generics.len()];
        if let Some(w) = want
            && let Some(result) = self.expected_part(g.result, w)
        {
            self.unify(result, w.ty, &mut found);
        }
        self.call_seq += 1;
        let call = self.call_seq;
        let holds = self.freezes.len();
        let mut dest = None;
        let pt = g.params[0].ty;
        if !self.argument(Mode::Mut, pt, call, 0, args[0], &mut found, &mut dest) {
            let (t, v) = self.expr(args[0], None);
            self.arg_ty(pt, t, args[0], &mut found);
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
        found: Vec<Option<TyId>>,
        dest: Option<ValueId>,
    ) -> (TyId, Option<ValueId>) {
        let g = &self.p.fns[f];
        let Some(t) = found[0].filter(|&t| t != ERROR) else {
            let _ = self.expr(args[1], None);
            if !self.broken {
                self.refuse_open_type_parameters(n, g, &found, &[0]);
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
        let state = self.get_word(AddressBase::Value(place), 0, Ty::Ptr, n)?;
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
                    let (some, payload) = self.opt_child(o, ty, n)?;
                    let (yes, after) = (self.new_block(&[]), self.new_block(&[]));
                    self.branch(some, yes, after, n);
                    self.start(yes);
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
        let blob = self.state_word(state, 0, Ty::Ptr, n)?;
        let mut pos = start;
        for p in pieces {
            let k = match p {
                Piece::Tag(s, c) => {
                    let tag = self.konst(Ty::Scalar(s), u64::from(c), n)?;
                    self.store_at(blob, pos, tag, n);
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
                    let (some, payload) = self.opt_child(o, ty, n)?;
                    let (yes, no, after) = (
                        self.new_block(&[]),
                        self.new_block(&[]),
                        self.new_block(&[]),
                    );
                    self.branch(some, yes, no, n);
                    self.start(yes);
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
        let (blob, _) = self.admit_blob(region, bytes, false, n)?;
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
        for (i, v) in [blob, head, end, wv, zero, id].into_iter().enumerate() {
            self.put_word(AddressBase::Address(s), &[], 8 * i as u64, v, n)?;
        }
        let state = self.pointer(s, n);
        let d = self.words(1, n)?;
        self.put_word(AddressBase::Address(d), &[], 0, state, n)?;
        let d = self.pointer(d, n);
        let r = self.call_lowered(fty, f, &[Some(d)], n)?;
        let TyKind::Fn(_, rt, _, _) = self.t.kind(fty).clone() else {
            self.gap(n, "a builder callback that is not a function is not built");
            return None;
        };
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
        let child = self.address(
            AddressBase::Address(at),
            &[Step::CaseField { case: 0, field: 0 }],
            PlaceTy::Value(u64t),
            n,
        );
        let child = self.pointer(child, n);
        self.check_child(AddressBase::Value(child), id, n)?;
        let root = self.get_word(AddressBase::Value(child), 8, u64t, n)?;
        let cursor = self.state_word(state, 8, u64t, n)?;
        let used = self.word_op(BinaryOp::Sub, cursor, head, n);
        self.put_word(AddressBase::Value(blob), &[], 0, used, n)?;
        self.put_word(AddressBase::Value(blob), &[], 8, wv, n)?;
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        let okp = [Step::CaseField { case: 0, field: 0 }];
        self.put_word(AddressBase::Address(to), &okp, 0, blob, n)?;
        self.put_word(AddressBase::Address(to), &okp, 8, root, n)?;
        self.jump(join, &[], n);
        self.start(join);
        Some(self.pointer(to, n))
    }
    /// `close_sinks` for `build_stream_in`, whose state exists only after admission.
    fn close_build_sinks(
        &mut self,
        sinks: Sinks,
        state: ValueId,
        to: AddressId,
        eid: TypeId,
        join: BlockId,
        n: NodeId,
    ) -> Option<ValueId> {
        self.close_sinks(sinks, state, to, eid, join, n)?;
        Some(self.pointer(to, n))
    }

    fn append(
        &mut self,
        frame: ValueId,
        elem: TyId,
        fty: TyId,
        f: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let (to, eid) = self.build_result(result, n)?;
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let mut sinks = Sinks::default();
        let join = self.new_block(&[]);
        // The element starts at the build's next byte, where its writer is made.
        let at = self.state_word(state, 8, u64t, n)?;
        self.run_callback(state, elem, fty, f, &mut sinks, n)?;
        let count = self.get_word(AddressBase::Value(frame), 16, u64t, n)?;
        let next = self.add_k(count, 1, n)?;
        self.put_word(AddressBase::Value(frame), &[], 16, next, n)?;
        self.put_word(AddressBase::Value(frame), &[], 32, at, n)?;
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.close_sinks(sinks, state, to, eid, join, n)?;
        Some(self.pointer(to, n))
    }

    /// `writer.scalar`: `c` in UTF-8 after one fit check.
    fn writer_scalar(
        &mut self,
        frame: ValueId,
        c: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u32t = Ty::Scalar(Scalar::U32);
        let (to, eid) = self.build_result(result, n)?;
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let mut sinks = Sinks::default();
        let join = self.new_block(&[]);
        // MEM-9: a char's encoding is its scalar value; FORM widens it to that u32 (#57).
        let u = self.value(u32t);
        self.inst(
            Inst::Convert {
                result: u,
                flag: None,
                operand: c,
                mode: ConvertMode::Widen,
            },
            n,
        );
        let done = self.new_block(&[]);
        let limits = [(0x80u64, 1u64), (0x800, 2), (0x1_0000, 3)];
        for len in 1..=4u64 {
            let next = if len < 4 {
                let k = self.konst(u32t, limits[len as usize - 1].0, n)?;
                let small = self.test(CompareOp::Lt, u, k, n);
                let (yes, no) = (self.new_block(&[]), self.new_block(&[]));
                self.branch(small, yes, no, n);
                self.start(yes);
                Some(no)
            } else {
                None
            };
            let k = self.u64k(len, n)?;
            let at = self.reserve(state, k, &mut sinks, n)?;
            let blob = self.state_word(state, 0, Ty::Ptr, n)?;
            let lead: u64 = [0, 0, 0xC0, 0xE0, 0xF0][len as usize];
            for i in 0..len {
                let shift = 6 * (len - 1 - i);
                let shifted = if shift == 0 {
                    u
                } else {
                    let s = self.konst(u32t, shift, n)?;
                    self.u32_op(BinaryOp::Shr, u, s, n)
                };
                let (mask, mark) = if i == 0 {
                    (if len == 1 { 0x7F } else { 0x3F >> (len - 2) }, lead)
                } else {
                    (0x3F, 0x80)
                };
                let m = self.konst(u32t, mask, n)?;
                let bits = self.u32_op(BinaryOp::BitAnd, shifted, m, n);
                let mk = self.konst(u32t, mark, n)?;
                let byte = self.u32_op(BinaryOp::BitOr, bits, mk, n);
                let byte = self.narrow(byte, Scalar::U8, n);
                let off = self.add_k(at, i, n)?;
                self.store_at(blob, off, byte, n);
            }
            self.jump(done, &[], n);
            if let Some(no) = next {
                self.start(no);
            }
        }
        self.start(done);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);
        self.close_sinks(sinks, state, to, eid, join, n)?;
        Some(self.pointer(to, n))
    }
    fn u32_op(&mut self, op: BinaryOp, left: ValueId, right: ValueId, n: NodeId) -> ValueId {
        let result = self.value(Ty::Scalar(Scalar::U32));
        self.inst(
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail: None,
            },
            n,
        );
        result
    }

    /// `writer.close`: a `Text`'s count, or a sequence's count and byte length, into
    /// the header reserved with the writer; an `IndexedSpan`'s table, checked whole,
    /// then written in one walk of the elements.
    fn close(&mut self, ty: TyId, frame: ValueId, result: TyId, n: NodeId) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let shape = self.shape(ty);
        if shape == Shape::Other {
            self.refuse(
                "MEM-4",
                n,
                "`writer.close` completes a `Text` or a sequence",
            );
            return None;
        }
        let (to, eid) = self.build_result(result, n)?;
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let mut sinks = Sinks::default();
        let join = self.new_block(&[]);
        // A failed build completes nothing.
        let zero = self.u64k(0, n)?;
        let _ = self.reserve(state, zero, &mut sinks, n)?;
        if shape == Shape::Text {
            self.close_text(frame, n)?;
        } else {
            let blob = self.state_word(state, 0, Ty::Ptr, n)?;
            let w = self.state_word(state, 24, u64t, n)?;
            let used = self.state_word(state, 8, u64t, n)?;
            let start = self.get_word(AddressBase::Value(frame), 8, u64t, n)?;
            let count = self.get_word(AddressBase::Value(frame), 16, u64t, n)?;
            let second = self.packed_add(start, w, n);
            let data = self.packed_add(second, w, n);
            let len = self.word_op(BinaryOp::Sub, used, data, n);
            if shape == Shape::Indexed {
                let k = self.mul(count, w, n);
                let table = self.reserve(state, k, &mut sinks, n)?;
                let elem = self.role_of(ty)?.1[0];
                let lp = self.new_block(&[u64t, u64t]);
                self.jump(lp, &[zero, data], n);
                self.start(lp);
                let p = self.block_params(lp);
                let (i, at) = (p[0], p[1]);
                let more = self.test(CompareOp::Lt, i, count, n);
                let (body, after) = (self.new_block(&[]), self.new_block(&[]));
                self.branch(more, body, after, n);
                self.start(body);
                let iw = self.packed_mul(i, w, n);
                let slot = self.packed_add(table, iw, n);
                let off = self.word_op(BinaryOp::Sub, at, data, n);
                self.put_w(blob, slot, w, off, n)?;
                let next = self.skip(blob, at, w, elem, n)?;
                let i1 = self.packed_add_k(i, 1, n)?;
                self.jump(lp, &[i1, next], n);
                self.start(after);
            }
            self.put_w(blob, start, w, count, n)?;
            self.put_w(blob, second, w, len, n)?;
        }
        let (blob, start) = self.complete(frame, n)?;
        self.ok_child(to, blob, start, n)?;
        self.jump(join, &[], n);
        self.close_sinks(sinks, state, to, eid, join, n)?;
        Some(self.pointer(to, n))
    }

    /// `text.as_string`: the `View[String]` carrier `{blob + at + W, count, count}`
    /// (FORM #56; a range view's capacity is its length, #61). It points into the text's blob and owns nothing, so it may be
    /// returned: the carrier is copied into the caller's dest like any view.
    fn as_string(&mut self, header: ValueId, n: NodeId) -> Option<ValueId> {
        let (blob, at, w) = self.locator(header, n)?;
        let len = self.word_in(blob, at, w, n)?;
        let data = self.packed_add(at, w, n);
        let bytes = self.address(
            AddressBase::Value(blob),
            &[Step::Byte(data)],
            PlaceTy::Value(Ty::Scalar(Scalar::U8)),
            n,
        );
        let data = self.pointer(bytes, n);
        let string = self.prelude("String", n)?;
        let string = self.t.mk(TyKind::Adt(string, vec![]));
        let id = self.place_row(string, "a string without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        self.put_word(AddressBase::Address(to), &[], 0, data, n)?;
        self.put_word(AddressBase::Address(to), &[], 8, len, n)?;
        self.put_word(AddressBase::Address(to), &[], 16, len, n)?;
        Some(self.pointer(to, n))
    }
    /// `text.copy_in(r, s)`: `{_, W = 8 @8, count @16, bytes @24}`, charged
    /// `round8(8 + len)` (MEM-24), located at 16.
    fn copy_in(&mut self, region: ValueId, s: ValueId, result: TyId, n: NodeId) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let id = self.place_row(result, "a built-in result without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let len = self.get_word(AddressBase::Value(s), 8, u64t, n)?;
        let (blob, available, charge) =
            self.region_blob(region, len, super::spans::ElemSize::Known(1), n)?;
        let null = self.konst(Ty::Ptr, 0, n)?;
        let admitted = self.test(CompareOp::Ne, blob, null, n);
        self.raise_unless(admitted, charge, available, n);
        let w = self.u64k(8, n)?;
        self.put_word(AddressBase::Value(blob), &[], 8, w, n)?;
        self.put_word(AddressBase::Value(blob), &[], 16, len, n)?;
        let data = self.u64k(24, n)?;
        self.copy_string(blob, data, s, len, n)?;
        let at = self.u64k(16, n)?;
        self.put_word(AddressBase::Address(to), &[], 0, blob, n)?;
        self.put_word(AddressBase::Address(to), &[], 8, at, n)?;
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
        let (blob, off, w) = self.packed_element_offset(header, elem, index, indexed, n)?;
        self.some_element(to, blob, off, w, elem, n)?;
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
    /// `seq.index_in(r, s)` (MEM-12): one region block in `r`, charged
    /// round8(24 + 8 count) (MEM-24): `s`'s locator at 0, its count at 16, and each
    /// element's offset from the first element byte at 24 + 8i, found by one walk.
    /// A refusal is `Capacity` and charges nothing.
    pub(super) fn seq_index_in(
        &mut self,
        region: ValueId,
        span: ValueId,
        elem: TyId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let elem = self.bare(elem);
        let id = self.place_row(result, "a built-in result without a place is not built", n)?;
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let (blob, at, w, count) = self.span_parts(span, n)?;
        // Every element is at least one byte of an admitted blob, so 24 + 8 count fits.
        let eight = self.u64k(8, n)?;
        let words = self.mul(count, eight, n);
        let size = self.add_k(words, 24, n)?;
        let block = self.value(Ty::Ptr);
        let available = self.value(u64t);
        self.inst(
            Inst::Alloc {
                result: block,
                available,
                region_entry: None,
                kind: AllocKind::Region,
                place: AllocPlace::Region(region),
                charge: size,
                overflow: None,
                size,
                align: 8,
            },
            n,
        );
        let null = self.konst(Ty::Ptr, 0, n)?;
        let admitted = self.test(CompareOp::Ne, block, null, n);
        self.raise_unless(admitted, size, available, n);
        for (off, v) in [(0, blob), (8, at), (16, count)] {
            self.put_word(AddressBase::Value(block), &[], off, v, n)?;
        }
        let second = self.add(at, w, n);
        let data = self.add(second, w, n);
        let zero = self.u64k(0, n)?;
        let lp = self.new_block(&[u64t, u64t]);
        self.jump(lp, &[zero, data], n);
        self.start(lp);
        let p = self.block_params(lp);
        let (i, el) = (p[0], p[1]);
        let more = self.test(CompareOp::Lt, i, count, n);
        let (body, done) = (self.new_block(&[]), self.new_block(&[]));
        self.branch(more, body, done, n);
        self.start(body);
        let eight = self.u64k(8, n)?;
        let iw = self.mul(i, eight, n);
        let slot = self.add_k(iw, 24, n)?;
        let off = self.word_op(BinaryOp::Sub, el, data, n);
        let a = self.byte_at(block, slot, PlaceTy::Value(u64t), n);
        self.inst(
            Inst::Store {
                address: a,
                value: off,
            },
            n,
        );
        let next = self.skip(blob, el, w, elem, n)?;
        let i1 = self.add_k(i, 1, n)?;
        self.jump(lp, &[i1, next], n);
        self.start(done);
        self.put_word(AddressBase::Address(to), &[], 0, block, n)?;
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
        let block = self.read_sequence_word(index, 0, Ty::Ptr, n);
        let count = self.read_sequence_word(block, 16, u64t, n);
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
        let (blob, at, w) = self.locator(block, n)?;
        let eight = self.u64k(8, n)?;
        let iw = self.mul(i, eight, n);
        let slot = self.add_k(iw, 24, n)?;
        let a = self.byte_at(block, slot, PlaceTy::Value(u64t), n);
        let off = self.read_bits(a, u64t, n);
        let second = self.add(at, w, n);
        let data = self.add(second, w, n);
        let el = self.add(data, off, n);
        self.some_element(to, blob, el, w, elem, n)?;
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
        blob: ValueId,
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
    /// `writer.completed(w, i)` and, with no `index`, `writer.last_completed(w)`
    /// (MEM-4): `Some` view of complete element `i`, walked from the first, or of the
    /// last one appended, which the frame keeps; `None` past the count.
    fn completed(
        &mut self,
        frame: ValueId,
        elem: TyId,
        index: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let u64t = Ty::Scalar(Scalar::U64);
        let elem = self.bare(elem);
        // A zero-sized result has no value to build, and none is owed (FORM #120).
        let Some(place) = self.rep_at(result, n)?.stored() else {
            return None;
        };
        let to = self.new_slot(place, n);
        let count = self.get_word(AddressBase::Value(frame), 16, u64t, n)?;
        let more = match index {
            Some(i) => self.test(CompareOp::Lt, i, count, n),
            None => {
                let zero = self.u64k(0, n)?;
                self.test(CompareOp::Ne, count, zero, n)
            }
        };
        let (load, empty, done) = (
            self.new_block(&[]),
            self.new_block(&[]),
            self.new_block(&[]),
        );
        self.branch(more, load, empty, n);
        self.start(load);
        let state = self.get_word(AddressBase::Value(frame), 0, Ty::Ptr, n)?;
        let blob = self.state_word(state, 0, Ty::Ptr, n)?;
        let w = self.state_word(state, 24, u64t, n)?;
        let off = match index {
            None => self.get_word(AddressBase::Value(frame), 32, u64t, n)?,
            Some(index) => {
                let start = self.get_word(AddressBase::Value(frame), 8, u64t, n)?;
                let second = self.add(start, w, n);
                let data = self.add(second, w, n);
                let zero = self.u64k(0, n)?;
                let lp = self.new_block(&[u64t, u64t]);
                self.jump(lp, &[zero, data], n);
                self.start(lp);
                let p = self.block_params(lp);
                let (i, el) = (p[0], p[1]);
                let walk = self.test(CompareOp::Lt, i, index, n);
                let (body, after) = (self.new_block(&[]), self.new_block(&[]));
                self.branch(walk, body, after, n);
                self.start(body);
                let next = self.skip(blob, el, w, elem, n)?;
                let i1 = self.add_k(i, 1, n)?;
                self.jump(lp, &[i1, next], n);
                self.start(after);
                el
            }
        };
        self.some_element(to, blob, off, w, elem, n)?;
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
    /// MEM-4: whether `callee` takes a writer and returns a `Result`, read from its
    /// declared signature or, for a local callable, its type.
    pub(super) fn writer_call(&self, callee: NodeId) -> bool {
        let writer = |ty: TyId| {
            matches!(self.t.kind(ty), TyKind::Adt(d, _)
                if self.p.decls[d.index()].role == Some(Role::Writer))
        };
        let result = |ty: TyId| {
            matches!(self.t.kind(ty), TyKind::Adt(d, _)
                if is_core_prelude(&self.p.decls[d.index()].path, &["Result"]))
        };
        match self.call_target(callee) {
            Some(Target::Definition(id)) => match self.p.by_definition[id.0 as usize].as_ref() {
                Some(Def::Fn(f)) => {
                    let g = &self.p.fns[*f as usize];
                    result(g.result) && g.params.iter().any(|p| writer(p.ty))
                }
                _ => false,
            },
            Some(&Target::Binder(b)) => {
                self.vars
                    .get(b as usize)
                    .copied()
                    .flatten()
                    .is_some_and(|v| {
                        matches!(self.t.kind(v.ty), TyKind::Fn(ps, r, _, _)
                    if result(*r) && ps.iter().any(|&(_, p)| writer(p)))
                    })
            }
            _ => false,
        }
    }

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
