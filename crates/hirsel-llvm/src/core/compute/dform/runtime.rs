use super::*;
use hirsel_core_ir::HostOp;

/// The tag of a packet service's fault (`packet_rt.c`).
const PACKET_FAULT: u64 = 255;

impl Dfn<'_, '_> {
    pub(super) fn storage_bytes(&mut self, form: &FieldTy, capacity: ValueId) -> (Value, Type) {
        let (c, t) = self.typed(capacity);
        let c = self.code.coerce(&c, &t, &Type::I64);
        let rule = hirsel_core_layout::storage::StorageBytes::of(
            PHYSICAL,
            &self.module().types,
            self.input.recipes,
            form,
        )
        .expect("wf: a capacity sizes only a carrier's storage");
        let bytes = rule.lower(&mut crate::core::build::Steps(self), &c);
        (bytes, Type::I64)
    }
    fn alloc_bytes(&mut self, kind: &AllocKind, size: AllocSize) -> (Value, Type) {
        match (size, kind) {
            (AllocSize::Bytes(v), _) => self.typed(v),
            (AllocSize::Capacity(v), AllocKind::Own { edge }) => self.storage_bytes(edge, v),
            (AllocSize::Capacity(_), _) => unreachable!("wf: a capacity sizes an owned carrier"),
        }
    }
    /// Zero a slot at its `StorageLive` when
    /// [`zeroed_slot`](hirsel_core_layout::storage::zeroed_slot) says it must
    /// be; the runtime zeroes blocks.
    pub(super) fn zero_slot(&mut self, slot: SlotId) -> Lower<()> {
        let place = self.body.slots[slot.index()];
        let PlaceTy::Declared(t) = place else {
            return Ok(());
        };
        let row = FieldTy::Inline(hirsel_core_layout::TypeRef(t.0));
        if hirsel_core_layout::storage::zeroed_slot(&self.module().types, &row) {
            let (bytes, _) = self.place(place)?;
            let home: Value = Local::Slot(slot.index()).into();
            self.intrinsic(
                "llvm.memset.p0.i32",
                Type::Void,
                &[
                    ptr(home),
                    arg(Type::I8, int(0)),
                    arg(Type::I32, int(bytes)),
                    arg(Type::I1, FALSE),
                ],
            );
        }
        Ok(())
    }
    pub(super) fn flag(&mut self, v: Option<ValueId>) -> (Value, Type) {
        match v {
            Some(v) => self.typed(v),
            None => (int(0), Type::I32),
        }
    }
    pub(super) fn charge_slot(&mut self, storage: AddressId) -> (Value, Type) {
        (Local::FrameCharge(storage.index()).into(), Type::Ptr)
    }

    pub(super) fn alloc(&mut self, inst: &Inst) -> Lower<()> {
        let Inst::Alloc {
            result,
            available,
            region_entry,
            ref kind,
            place,
            charge,
            overflow,
            size,
            align,
        } = *inst
        else {
            unreachable!(
                "runtime allocation lowering is dispatched only for an Allocate instruction"
            )
        };
        let constant = |this: &mut Self, word: u64, no_receipt: u64| {
            this.put_as(result, &int(word), &Type::I64);
            this.put_as(available, &int(no_receipt), &Type::I64);
        };
        match (kind, place, region_entry) {
            (AllocKind::Own { .. }, AllocPlace::LentFrame(frame), None) => {
                let frame_addr = self.addr(frame);
                let frame = (
                    self.code.coerce(&frame_addr, &Type::I64, &Type::I32),
                    Type::I32,
                );
                let size = self.alloc_bytes(kind, size);
                let charge = self.typed(charge);
                let overflow = self.flag(overflow);
                let r = self
                    .rt("hirsel_rt_lend", &[frame, size, charge, overflow])
                    .unwrap();
                self.put_as(result, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
            }
            (_, AllocPlace::ConstantCharge, _) => {
                constant(self, hirsel_core_ir::CONSTANT_CHARGE_SKIPPED, 1)
            }
            (_, AllocPlace::Region(region), _) => {
                let region = self.typed(region);
                let charge = self.typed(charge);
                let size = self.typed(size.value());
                let overflow = self.flag(overflow);
                let r = self
                    .rt(
                        "hirsel_rt_region_alloc",
                        &[region, charge, size, (int(align), Type::I32), overflow],
                    )
                    .unwrap();
                self.put_as(result, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
                if let Some(entry) = region_entry {
                    let token = self.code.result_word(1);
                    self.put_as(entry, &token, &Type::I64);
                }
                self.stop_test();
            }
            (
                AllocKind::Own { .. } | AllocKind::Environment { .. },
                AllocPlace::Current
                | AllocPlace::Like(_)
                | AllocPlace::PrivateBytes
                | AllocPlace::ByteHead
                | AllocPlace::ByteTail(_),
                None,
            ) => {
                let charge = self.typed(charge);
                let size = self.alloc_bytes(kind, size);
                let overflow = self.flag(overflow);
                let r = self
                    .rt(
                        if place == AllocPlace::PrivateBytes {
                            "hirsel_rt_allocate_private"
                        } else {
                            "hirsel_rt_allocate"
                        },
                        &[charge, size, (int(align), Type::I32), overflow],
                    )
                    .unwrap();
                self.put_as(result, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
                self.stop_test();
                let header = if kind.counted().is_some() {
                    Some(1)
                } else if let AllocKind::Environment { ty } = *kind {
                    Some(u64::from(ty.0))
                } else {
                    None
                };
                if let Some(word) = header {
                    let p = self.code.coerce(&r, &Type::I32, &Type::I64);
                    let (set, done) = (self.label("header"), self.label("headed"));
                    let null = self.cmp(Predicate::Eq, &Type::I64, &p, &int(0));
                    self.cond(&null, done, set);
                    self.block(set);
                    self.store_at(&Type::I64, &int(word), &p, 8);
                    self.br(done);
                    self.block(done);
                }
            }
            (AllocKind::Resource { grant, .. }, AllocPlace::Current, _) => {
                let charge = self.typed(charge);
                let size = self.typed(size.value());
                let r = self
                    .rt(
                        "hirsel_rt_allocate_resource",
                        &[
                            charge,
                            size,
                            (int(align), Type::I32),
                            (int(*grant), Type::I64),
                            (
                                int(u64::from(kind.private_resource(&self.module().types))),
                                Type::I32,
                            ),
                        ],
                    )
                    .unwrap();
                self.put_as(result, &r, &Type::I32);
                let room = self.code.result_word(0);
                self.put_as(available, &room, &Type::I64);
                self.stop_test();
            }
            _ => return refuse(format!("allocation {kind:?} at {place:?}")),
        }
        Ok(())
    }

    pub(super) fn arg(&mut self, a: Arg) -> (Value, Type) {
        match a {
            Arg::Value(v) => self.typed(v),
            Arg::Address(a) => (self.addr(a), Type::I64),
        }
    }

    pub(super) fn direct(
        &mut self,
        g: FuncId,
        args: &[Arg],
        results: &[ValueId],
        fail: Option<BlockId>,
    ) -> Lower<()> {
        let module = self.module();
        if module.functions[g.index()].body.is_none() {
            return refuse(format!(
                "a call of {}, which has no body",
                module.render_instance(module.functions[g.index()].instance)
            ));
        }
        let site = self.plan.takes_site(module, g);
        let sig = signature(module, g, site);
        let mut values = Vec::with_capacity(sig.params.len());
        for (k, &a) in args.iter().enumerate() {
            let (x, t) = self.arg(a);
            let want = sig.params[k].ty.clone();
            values.push(self.code.coerce(&x, &t, &want));
        }
        for name in OUTS.iter().take(results.len().saturating_sub(1)) {
            values.push(Local::Named(name).into());
        }
        let high = results.first().and_then(|&v| wide(self.vty(v)));
        if high.is_some() {
            values.push(HIGH_HALF.into());
        }
        if site {
            values.push(self.site.clone());
        }
        let spends = !self.plan.neutral[g.index()];
        if spends {
            self.flush_steps();
        }
        let r = self
            .code
            .call_named(&self.plan.name(g), sig.clone(), &values);
        if spends {
            self.reload_steps();
        }
        self.stop_test();
        if !self.input.failures.call_is_infallible(Callee::Direct(g)) {
            let p = self.code.invocation(compute_rt::INVOCATION_FAILED);
            let failed = self.load(&Type::I32, &p, 4);
            let flag = self.cmp(Predicate::Ne, &Type::I32, &failed, &int(0));
            self.branch_failure(&flag, fail, None);
        }
        for (k, &v) in results.iter().enumerate() {
            if k == 0 {
                let low = r.clone().unwrap();
                let x = match &high {
                    Some(half) => self.code.join_halves(half, &low),
                    None => low,
                };
                self.put(v, &x);
            } else {
                let t = ty(self.vty(v));
                let x = self.load(&t, &Local::Named(OUTS[k - 1]).into(), 8);
                self.put(v, &x);
            }
        }
        Ok(())
    }

    pub(super) fn runtime(
        &mut self,
        op: RtOp,
        signature: SigId,
        args: &[Arg],
        results: &[ValueId],
        fail: Option<BlockId>,
    ) -> Lower<()> {
        let a: Vec<(Value, Type)> = args.iter().map(|&x| self.arg(x)).collect();
        let site = (self.site.clone(), Type::I64);
        let result = |this: &mut Self, i: usize, x: Value, t: Type| this.put_as(results[i], &x, &t);
        let entry = |op: RtOp| -> Option<&'static str> {
            Some(match op {
                RtOp::CtBarrier => "hirsel_rt_ct_barrier",
                RtOp::Sha256Blocks => "hirsel_rt_sha256_blocks",
                RtOp::Sha512Blocks => "hirsel_rt_sha512_blocks",
                RtOp::Sha1Blocks => "hirsel_rt_sha1_blocks",
                RtOp::Sha1Compress => "hirsel_rt_sha1_compress",
                RtOp::Xxh3Short => "hirsel_rt_xxh3_short",
                RtOp::Xxh3Stripes => "hirsel_rt_xxh3_stripes",
                RtOp::Xxh3Blocks => "hirsel_rt_xxh3_blocks",
                RtOp::MapHashWord => "hirsel_rt_map_hash_word",
                RtOp::MapStrongWord => "hirsel_rt_map_strong_word",
                RtOp::MapHashBytes => "hirsel_rt_map_hash_bytes",
                RtOp::MapStrongBytes => "hirsel_rt_map_strong_bytes",
                RtOp::MapPlaceWord => "hirsel_rt_map_place_word",
                RtOp::MapPlaceBytes => "hirsel_rt_map_place_bytes",
                RtOp::MapHashStart => "hirsel_rt_map_hash_start",
                RtOp::MapStrongStart => "hirsel_rt_map_strong_start",
                RtOp::MapHashAddWord => "hirsel_rt_map_add_word",
                RtOp::MapHashAddBytes => "hirsel_rt_map_add_bytes",
                RtOp::MapHashFinish => "hirsel_rt_map_finish",
                _ => return None,
            })
        };
        match op {
            RtOp::IsolateEnter => {
                let r = self.rt("hirsel_rt_isolate_enter", &[]).unwrap();
                result(self, 0, r, Type::I32);
                let room = self.code.result_word(0);
                result(self, 1, room, Type::I64);
                self.stop_test();
            }
            RtOp::IsolateLeave => {
                self.rt("hirsel_rt_isolate_leave", &[]);
            }
            RtOp::FailCauses => {
                let status = self.rt("hirsel_rt_fail_causes", &[a[0].clone()]).unwrap();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::IsolateCatch => {
                let r = self.rt("hirsel_rt_isolate_catch", &[]).unwrap();
                result(self, 0, r.clone(), Type::I32);
                let caught = self.cmp(Predicate::Eq, &Type::I32, &r, &int(0));
                self.branch_failure(&caught, fail, None);
            }
            RtOp::Closed(index)
                if matches!(
                    hirsel_core_ir::CLOSED.get(usize::from(index)),
                    Some(&"code.revision" | &"unique.new")
                ) => {}
            RtOp::WriterPush { .. } | RtOp::WriterScalar => {
                let entry = if op == RtOp::WriterScalar {
                    "hirsel_rt_writer_scalar"
                } else {
                    "hirsel_rt_writer_push"
                };
                let status = self
                    .rt(entry, &[a[0].clone(), a[2].clone(), a[3].clone(), site])
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::WriterEmitLeaf(s) => {
                let status = self
                    .rt(
                        "hirsel_rt_writer_emit_leaf",
                        &[
                            a[0].clone(),
                            a[2].clone(),
                            a[3].clone(),
                            a[4].clone(),
                            a[5].clone(),
                            (int(s.writer_leaf_code()), Type::I64),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::WriterCloseText => {
                let status = self
                    .rt(
                        "hirsel_rt_writer_close_text",
                        &[a[0].clone(), a[2].clone(), a[3].clone(), a[4].clone(), site],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::WriterCloseSequence { row } => {
                let table = hirsel_core_layout::writer::extent::close_table(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .expect("checked writer sequence extent");
                let global = self.code.unit.unwrap_program(table);
                let status = self
                    .rt(
                        "hirsel_rt_writer_close_sequence",
                        &[
                            a[0].clone(),
                            a[2].clone(),
                            a[3].clone(),
                            a[4].clone(),
                            (Value::global(global), Type::Ptr),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::FinishBuilder { trim, .. } => {
                self.rt(
                    "hirsel_rt_finish_builder",
                    &[
                        a[0].clone(),
                        a[1].clone(),
                        (int(u64::from(trim)), Type::I64),
                    ],
                );
            }
            RtOp::SealBuilder { .. }
            | RtOp::FreezeSpan { .. }
            | RtOp::LocatorStep { .. }
            | RtOp::SeqIndexElement { .. }
            | RtOp::WriterEmitPlain { .. }
            | RtOp::WriterCase { .. }
            | RtOp::WriterFieldScalar { .. }
            | RtOp::WriterFieldValue { .. }
            | RtOp::WriterFinishRecord { .. } => {
                self.writer_runtime(op, signature, &a, site, fail)?;
            }
            RtOp::LocatorElement { input: row, output } => {
                let table = hirsel_core_layout::writer::element::table(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                )
                .expect("checked sequence element projection");
                let global = self.code.unit.unwrap_program(table);
                let status = self
                    .rt(
                        "hirsel_rt_locator_element",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            a[2].clone(),
                            (Value::global(global), Type::Ptr),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::LocatorField {
                input: row,
                output,
                case,
                field,
            } => {
                let table = hirsel_core_layout::writer::projection::table(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                    hirsel_core_layout::TypeRef(output.0),
                    case,
                    field,
                )
                .expect("checked compact field projection");
                let global = self.code.unit.unwrap_program(table);
                let status = self
                    .rt(
                        "hirsel_rt_locator_field",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            (Value::global(global), Type::Ptr),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::SequenceOffsets { input: row, .. } => {
                let table = hirsel_core_layout::writer::extent::offsets_table(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .expect("checked SeqIndex source extent");
                let global = self.code.unit.unwrap_program(table);
                let status = self
                    .rt(
                        "hirsel_rt_sequence_offsets",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            a[2].clone(),
                            (Value::global(global), Type::Ptr),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::CloneLocator { row } => {
                let table = hirsel_core_layout::writer::clone::clone_table(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(row.0),
                )
                .expect("checked locator clone extent");
                let global = self.code.unit.unwrap_program(table);
                let status = self
                    .rt(
                        "hirsel_rt_clone_locator",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            a[2].clone(),
                            (Value::global(global), Type::Ptr),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::WriterCompleted { output } => {
                let table = hirsel_core_layout::writer::extent::lookup_table(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(output.0),
                )
                .expect("checked writer element extent");
                let global = self.code.unit.unwrap_program(table);
                let status = self
                    .rt(
                        "hirsel_rt_writer_completed",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            a[3].clone(),
                            (Value::global(global), Type::Ptr),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::WriterPlain { input, last, .. } => {
                let stride = hirsel_core_layout::writer::extent::plain_stride(
                    &self.module().types,
                    self.input.recipes,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .expect("checked plain writer element");
                let status = self
                    .rt(
                        "hirsel_rt_writer_plain",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            a[3].clone(),
                            (int(u64::from(last)), Type::I64),
                            (int(stride), Type::I64),
                            site,
                        ],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::WriterLast { .. } => {
                let status = self
                    .rt("hirsel_rt_writer_last", &[a[0].clone(), a[1].clone(), site])
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::TextCopyIn { .. } => {
                let status = self
                    .rt(
                        "hirsel_rt_text_copy_in",
                        &[a[0].clone(), a[1].clone(), a[2].clone(), site],
                    )
                    .unwrap();
                self.stop_test();
                let failed = self.cmp(Predicate::Ne, &Type::I32, &status, &int(0));
                self.branch_failure(&failed, fail, None);
            }
            RtOp::DestId => {
                let r = self.rt("hirsel_rt_dest_id", &[]).unwrap();
                result(self, 0, r, Type::I64);
                self.stop_test();
            }
            RtOp::CauseValue => {
                let (x, t) = a[0].clone();
                result(self, 0, x, t);
            }
            RtOp::CauseNext => {
                let (x, t) = a[0].clone();
                let p = self.code.coerce(&x, &t, &Type::I64);
                let at = self.offset_word(&p, 32);
                let next = self.load_at(&Type::I32, &at, 4);
                result(self, 0, next, Type::I32);
            }
            RtOp::StepEnter => {
                let r = self.rt("hirsel_rt_step_enter", &[a[0].clone()]).unwrap();
                result(self, 0, r, Type::I32);
                result(self, 1, site.0, Type::I64);
                self.stop_test();
            }
            RtOp::StepRemaining => {
                self.flush_steps();
                let remaining = self.load(&Type::I64, &Value::global(compute_rt::STEPS_NOW), 8);
                result(self, 0, remaining, Type::I64);
            }
            RtOp::StepEnterClamped => {
                self.flush_steps();
                let remaining = self.load(&Type::I64, &Value::global(compute_rt::STEPS_NOW), 8);
                let maximum = self.code.coerce(&a[0].0, &a[0].1, &Type::I64);
                let fits = self.cmp(Predicate::Ule, &Type::I64, &maximum, &remaining);
                let reserved = self.select(&Type::I64, &fits, &maximum, &remaining);
                self.code
                    .rt("hirsel_rt_step_enter", &[(reserved.clone(), Type::I64)]);
                self.reload_steps();
                self.stop_test();
                result(self, 0, reserved, Type::I64);
            }
            RtOp::StepLeave => {
                self.rt("hirsel_rt_step_leave", &[]);
            }
            RtOp::StepCatch => {
                let r = self.rt("hirsel_rt_step_catch", &[]).unwrap();
                result(self, 0, r, Type::I32);
                let at = self.code.result_word(0);
                result(self, 1, at, Type::I64);
            }
            RtOp::WorkSteps => {
                let r = self
                    .rt(
                        "hirsel_rt_work_steps",
                        &[a[0].clone(), a[1].clone(), a[2].clone(), site],
                    )
                    .unwrap();
                let out = self.cmp(Predicate::Eq, &Type::I32, &r, &int(0));
                self.branch_failure(&out, fail, None);
            }
            RtOp::CompareBytes => {
                let r = self.rt("hirsel_rt_compare_bytes", &a[..4]).unwrap();
                result(self, 0, r, Type::I32);
                self.stop_test();
            }
            RtOp::ZeroBytes => {
                let (p, pt) = a[1].clone();
                let (n, nt) = a[2].clone();
                let p = self.code.coerce(&p, &pt, &Type::I64);
                let n = self.code.coerce(&n, &nt, &Type::I64);
                let to = self.checked_span(&p, &n);
                let n = self.cast(Cast::Trunc, &Type::I64, &n, &Type::I32);
                self.intrinsic(
                    "llvm.memset.p0.i32",
                    Type::Void,
                    &[
                        ptr(to),
                        arg(Type::I8, int(0)),
                        arg(Type::I32, n),
                        arg(Type::I1, FALSE),
                    ],
                );
            }
            RtOp::GlueMark => {
                let r = self.rt("hirsel_rt_glue_mark", &[]).unwrap();
                result(self, 0, r, Type::I64);
            }
            RtOp::GluePush { frame } => {
                let Layout::Fixed(fx) = &self.input.recipes[frame.index()].layout else {
                    return Err(Lowering("glue worklist frame is not fixed".into()));
                };
                let size = fx.size as u32;
                let hash = self.module().abi_closure(frame).hash.0;
                let mut h = [0u64; 4];
                for (dst, chunk) in h.iter_mut().zip(hash.chunks_exact(8)) {
                    *dst = u64::from_le_bytes(chunk.try_into().unwrap());
                }
                self.rt(
                    "hirsel_rt_glue_push",
                    &[
                        a[0].clone(),
                        (int(u64::from(size)), Type::I32),
                        (int(h[0]), Type::I64),
                        (int(h[1]), Type::I64),
                        (int(h[2]), Type::I64),
                        (int(h[3]), Type::I64),
                    ],
                );
                self.stop_test();
            }
            RtOp::GluePop { frame } => {
                let Layout::Fixed(fx) = &self.input.recipes[frame.index()].layout else {
                    return Err(Lowering("glue worklist frame is not fixed".into()));
                };
                let size = fx.size as u32;
                let hash = self.module().abi_closure(frame).hash.0;
                let mut h = [0u64; 4];
                for (dst, chunk) in h.iter_mut().zip(hash.chunks_exact(8)) {
                    *dst = u64::from_le_bytes(chunk.try_into().unwrap());
                }
                let r = self
                    .rt(
                        "hirsel_rt_glue_pop",
                        &[
                            a[0].clone(),
                            a[1].clone(),
                            (int(u64::from(size)), Type::I32),
                            (int(h[0]), Type::I64),
                            (int(h[1]), Type::I64),
                            (int(h[2]), Type::I64),
                            (int(h[3]), Type::I64),
                        ],
                    )
                    .unwrap();
                self.stop_test();
                result(self, 0, r, Type::I32);
            }
            RtOp::GlueCut => {
                self.rt("hirsel_rt_glue_cut", &[a[0].clone()]);
            }
            RtOp::StaticString => {
                let (x, t) = a[0].clone();
                result(self, 0, x, t);
                result(self, 1, int(0), Type::I64);
            }
            RtOp::StaticFrozen => {
                let (x, t) = a[0].clone();
                result(self, 0, x, t);
                result(
                    self,
                    1,
                    int(hirsel_core_layout::FROZEN_STATIC_UNCHARGED),
                    Type::I64,
                );
            }
            RtOp::ShareStaticFrozen => {
                let (x, t) = a[0].clone();
                let x = self.code.coerce(&x, &t, &Type::I64);
                let r = self.cmp(
                    Predicate::Eq,
                    &Type::I64,
                    &x,
                    &int(hirsel_core_layout::FROZEN_STATIC_UNCHARGED),
                );
                let r = self.zext(&Type::I1, &r, &Type::I8);
                result(self, 0, r, Type::I8);
            }
            RtOp::ByteCapacity { .. } => {
                let (x, t) = a[0].clone();
                result(self, 0, x, t);
            }
            RtOp::ResourceOrigin { .. } | RtOp::DropStaticStrings | RtOp::ReleaseStaticBytes => {}
            RtOp::Host(host) => self.packet_call(host, &a, results, fail)?,
            op => {
                let Some(name) = entry(op) else {
                    return refuse(format!("runtime operation {op:?}"));
                };
                let verify = name.contains("verify");
                let r = self.rt(name, &a);
                if let (Some(r), Some(_)) = (r, results.first()) {
                    let t = rt_signature(name).result;
                    result(self, 0, r, t);
                }
                if verify {
                    self.stop_test();
                }
            }
        }
        Ok(())
    }

    /// A packet service: its value comes back, then its tag, code and room in
    /// `result[0..3]`; a fault tag is cause 1 at the caller's site.
    fn packet_call(
        &mut self,
        host: HostOp,
        a: &[(Value, Type)],
        results: &[ValueId],
        fail: Option<BlockId>,
    ) -> Lower<()> {
        let name = match host {
            HostOp::ScheduleImportTraffic => "hirsel_rt_packet_import",
            HostOp::ScheduleSealer => "hirsel_rt_packet_sealer",
            HostOp::ScheduleOpener => "hirsel_rt_packet_opener",
            HostOp::ScheduleRetire => "hirsel_rt_packet_retire",
            HostOp::PacketSealInto => "hirsel_rt_packet_seal_into",
            HostOp::PacketOpenInto => "hirsel_rt_packet_open_into",
            _ => {
                return refuse(format!("unavailable compute host operation {host:?}"));
            }
        };
        let value = self.rt(name, a).unwrap();
        self.stop_test();
        let tag = self.code.result_word(0);
        let fault = self.cmp(Predicate::Eq, &Type::I64, &tag, &int(PACKET_FAULT));
        self.branch_failure(&fault, fail, Some(1));
        for (k, &v) in results.iter().enumerate() {
            let x = if k == 0 {
                value.clone()
            } else {
                self.code.result_word(k as u64 - 1)
            };
            self.put_as(v, &x, &Type::I64);
        }
        Ok(())
    }
}
