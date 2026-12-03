use super::*;
use hirsel_core_layout::Encoding;

impl Code<'_> {
    pub(super) fn instruction(&mut self, i: usize, inst: &Inst) -> Result<()> {
        let at = self.site(self.body.inst_anchors[i]);
        match *inst {
            Inst::StorageLive { .. }
            | Inst::StorageDead { .. }
            | Inst::BuiltinUse { .. }
            | Inst::LoopIteration
            | Inst::Mark { .. }
            | Inst::Unmark { .. }
            | Inst::Prefetch { .. } => {}
            Inst::StackCheck { fail } => {
                writeln!(self.out, "if (invocation.stack_used > invocation.stack_limit) {{ cause(8, {at}); invocation.stack_limit = STACK_BYTES + CLEANUP_BYTES; {} }}", failure(fail)).unwrap();
            }
            Inst::Step { fail } => {
                writeln!(
                    self.out,
                    "if (!take_steps(1, {at})) {{ {} }}",
                    failure(fail)
                )
                .unwrap();
            }
            Inst::Pointer { result, address } => writeln!(
                self.out,
                "{} = {};",
                self.registers.value(result),
                self.registers.address(address)
            )
            .unwrap(),
            Inst::DescriptorRef {
                result, function, ..
            } => {
                writeln!(
                    self.out,
                    "{} = (addr)(uintptr_t)&descriptor{};",
                    self.registers.value(result),
                    function.0
                )
                .unwrap();
            }
            Inst::ReadStatic { result, data } => {
                writeln!(
                    self.out,
                    "{} = (addr)(uintptr_t)data{};",
                    self.registers.value(result),
                    data.0
                )
                .unwrap();
            }
            Inst::FunctionRef { result, function } => writeln!(
                self.out,
                "{} = (addr)(uintptr_t)enter{};",
                self.registers.value(result),
                function.0
            )
            .unwrap(),
            Inst::Address { address, fail } => self.address(address, fail, &at)?,
            Inst::Simd {
                result,
                op,
                first,
                second,
                fail,
            } => self.simd(result, op, first, second, fail, &at)?,
            Inst::SimdTernary {
                result,
                op,
                left,
                right,
                third,
            } => {
                self.simd_ternary(result, op, left, right, third);
            }
            Inst::SimdExtract {
                result,
                operand,
                index,
            } => {
                let lane = self.packet(operand).lane().name();
                self.set(
                    result,
                    &format!("{}.{lane}[{index}]", self.register(operand)),
                )?;
            }
            Inst::SimdShuffle {
                result,
                left,
                right,
                lanes,
            } => {
                self.simd_shuffle(result, left, right, lanes);
            }
            Inst::PutLanes { to, vector, count } => {
                self.put_lanes(to, vector, count);
            }
            Inst::Read {
                result, address, ..
            } if let Ty::Vector(shape) = self.body.values[result.index()] => {
                self.vector_load(result, &self.registers.address(address), shape.size());
            }
            Inst::Store { address, value }
                if matches!(self.body.values[value.index()], Ty::Vector(_)) =>
            {
                self.vector_store(address, value);
            }
            Inst::Read {
                result, address, ..
            } => {
                let t = self.body.values[result.index()];
                let bits = canonical_word(
                    t,
                    &format!("load({},{})", self.registers.address(address), size(t)?),
                )?;
                writeln!(
                    self.out,
                    "{} = {bits}; if (stopped()) return;",
                    self.registers.value(result)
                )
                .unwrap();
            }
            Inst::Store { address, value } => writeln!(
                self.out,
                "store({}, {}, {}); if (stopped()) return;",
                self.registers.address(address),
                self.registers.value(value),
                size(self.body.values[value.index()])?
            )
            .unwrap(),
            Inst::Copy { to, from, bytes } | Inst::Move { to, from, bytes } => {
                writeln!(
                    self.out,
                    "if (!copy_bytes({}, {}, {})) return;",
                    self.registers.address(to),
                    self.registers.address(from),
                    self.registers.value(bytes)
                )
                .unwrap();
            }
            Inst::LayoutConst { result, ref query } => {
                let n = query.physical(PHYSICAL, &self.module.types, self.recipes);
                writeln!(self.out, "{} = {n}ull;", self.registers.value(result)).unwrap();
            }
            Inst::CompactWidth { result, word, .. } => {
                writeln!(
                    self.out,
                    "{} = {};",
                    self.registers.value(result),
                    self.registers.value(word)
                )
                .unwrap();
            }
            Inst::Case { address, .. } | Inst::SetCase { address, .. } => {
                let PlaceTy::Declared(t) = self.body.addresses[address.index()].ty else {
                    return Err(io::Error::other("case of scalar"));
                };
                let Layout::Fixed(fixed) = &self.recipes[t.index()].layout else {
                    return Err(io::Error::other("compact case lowering unavailable"));
                };
                let tag = fixed.tag.ok_or_else(|| io::Error::other("missing tag"))?;
                let p = format!("({}+{})", self.registers.address(address), tag.offset);
                match *inst {
                    Inst::Case { result, .. } => {
                        writeln!(self.out, "{{ word tag = load({p}, {});", tag.width).unwrap();
                        let expr = match tag.encoding {
                            Encoding::Direct => "tag".into(),
                            Encoding::Niche {
                                dataful,
                                first,
                                last,
                                start,
                            } => {
                                writeln!(
                                    self.out,
                                    "word rel = (uint{}_t)(tag - {start}ull);",
                                    8 * tag.width
                                )
                                .unwrap();
                                format!("rel <= {}u ? rel + {first}u : {dataful}u", last - first)
                            }
                        };
                        writeln!(self.out, "{} = {expr}; }}", self.registers.value(result))
                            .unwrap();
                    }
                    Inst::SetCase { case, .. } => {
                        if let Some(w) = hirsel_core_layout::case_word(&tag, case) {
                            writeln!(self.out, "store({p},{w}ull,{});", tag.width).unwrap();
                        }
                    }
                    _ => unreachable!(),
                }
            }
            Inst::Alloc {
                result,
                available,
                kind: AllocKind::Own { .. },
                region_entry: None,
                place: AllocPlace::LentFrame(frame),
                size,
                charge,
                overflow,
                ..
            } => {
                writeln!(
                    self.out,
                    "{} = lend({}, {}, {}, {}, &{});",
                    self.registers.value(result),
                    self.registers.value(frame),
                    self.registers.value(size),
                    self.registers.value(charge),
                    overflow.map_or_else(|| "0".into(), |id| self.registers.value(id)),
                    self.registers.value(available)
                )
                .unwrap();
            }
            Inst::PromoteFrame { carrier } => {
                if let Some(FieldTy::Seq(item)) = hirsel_core_ir::sequence_edge(
                    &self.module.types,
                    self.body.addresses[carrier.index()].ty,
                ) {
                    let stride = PHYSICAL
                        .held_size(&self.module.types, self.recipes, Repr::Own, item)
                        .0;
                    writeln!(
                        self.out,
                        "promote_frame({}, {stride}ull); if (stopped()) return;",
                        self.registers.address(carrier)
                    )
                    .unwrap();
                }
            }
            Inst::Alloc {
                result,
                available,
                place: AllocPlace::ConstantCharge,
                ..
            } => {
                writeln!(
                    self.out,
                    "{} = {}ull; {} = 0;",
                    self.registers.value(result),
                    hirsel_core_ir::CONSTANT_CHARGE_SKIPPED,
                    self.registers.value(available)
                )
                .unwrap();
            }
            Inst::Alloc {
                result,
                available,
                kind: AllocKind::Own { ref edge },
                ..
            } if **edge == FieldTy::FrozenBytes => {
                writeln!(
                    self.out,
                    "{} = {}ull; {} = 0;",
                    self.registers.value(result),
                    hirsel_core_layout::FROZEN_STATIC_UNCHARGED,
                    self.registers.value(available)
                )
                .unwrap();
            }
            Inst::Alloc {
                result,
                available,
                region_entry,
                place: AllocPlace::Region(region),
                charge,
                overflow,
                size,
                align,
                ..
            } => {
                let entry_arg = region_entry.map_or_else(
                    || "0".into(),
                    |tok| format!("&{}", self.registers.value(tok)),
                );
                writeln!(
                    self.out,
                    "{} = region_alloc((addr){}, {}, {}, {align}u, {}, &{}, {entry_arg}); if (invocation.status==2) return;",
                    self.registers.value(result),
                    self.registers.value(region),
                    self.registers.value(charge),
                    self.registers.value(size),
                    overflow.map_or_else(|| "0".into(), |id| self.registers.value(id)),
                    self.registers.value(available),
                )
                .unwrap();
            }
            Inst::Alloc {
                result,
                available,
                ref kind,
                place,
                charge,
                overflow,
                size,
                align,
                region_entry: None,
            } if matches!(kind, AllocKind::Own { .. } | AllocKind::Environment { .. })
                && matches!(
                    place,
                    AllocPlace::Current
                        | AllocPlace::Like(_)
                        | AllocPlace::ByteHead
                        | AllocPlace::ByteTail(_)
                ) =>
            {
                writeln!(
                    self.out,
                    "{} = allocate({}, {}, {align}u, {}, &{}); if (invocation.status==2) return;",
                    self.registers.value(result),
                    self.registers.value(charge),
                    self.registers.value(size),
                    overflow.map_or_else(|| "0".into(), |id| self.registers.value(id)),
                    self.registers.value(available)
                )
                .unwrap();
                if kind.counted().is_some() {
                    writeln!(
                        self.out,
                        "if ({}) store({},1,8);",
                        self.registers.value(result),
                        self.registers.value(result)
                    )
                    .unwrap();
                } else if let AllocKind::Environment { ty } = *kind {
                    writeln!(
                        self.out,
                        "if ({}) store({},{}ull,8);",
                        self.registers.value(result),
                        self.registers.value(result),
                        ty.0
                    )
                    .unwrap();
                }
            }
            Inst::RegionOpen { result } => {
                writeln!(
                    self.out,
                    "{} = region_open(); if (stopped()) return;",
                    self.registers.value(result)
                )
                .unwrap();
            }
            Inst::RegionClose { region } => {
                writeln!(
                    self.out,
                    "region_close((addr){});",
                    self.registers.value(region)
                )
                .unwrap();
            }
            Inst::Trim {
                block,
                region,
                entry,
                previous,
                charge,
            } => {
                writeln!(
                    self.out,
                    "region_trim((addr){}, (addr){}, {}, {}, {});",
                    self.registers.value(block),
                    self.registers.value(region),
                    self.registers.value(entry),
                    self.registers.value(previous),
                    self.registers.value(charge),
                )
                .unwrap();
            }
            Inst::Share { node, .. } => {
                writeln!(
                    self.out,
                    "{{ addr n = (addr){}; word c = load(n, 8); if (stopped()) return; store(n, c + 1, 8); if (stopped()) return; }}",
                    self.registers.value(node)
                )
                .unwrap();
            }
            Inst::TryUnwrap { result, node, .. } => {
                writeln!(
                    self.out,
                    "{} = (load((addr){}, 8) == 1); if (stopped()) return;",
                    self.registers.value(result),
                    self.registers.value(node)
                )
                .unwrap();
            }
            Inst::Release { node, ty, .. } => {
                self.release_counted(i, node, ty, &at)?;
            }
            Inst::Alloc {
                result,
                available,
                kind: AllocKind::Resource { grant },
                place: AllocPlace::Current,
                charge,
                size,
                align,
                ..
            } => {
                writeln!(self.out,"{} = allocate_resource({}, {}, {align}u, {grant}ull, &{}); if (stopped()) return;",self.registers.value(result),self.registers.value(charge),self.registers.value(size),self.registers.value(available)).unwrap();
            }
            Inst::Free { block, charge } => writeln!(
                self.out,
                "free_value({},{});",
                self.registers.value(block),
                self.registers.value(charge)
            )
            .unwrap(),
            Inst::FrameAdmit {
                storage,
                admitted,
                available,
                charge,
                overflow,
                replace,
            } => {
                writeln!(
                    self.out,
                    "{} = frame_admit(&f->charge{}, {}, {}, {}, &{});",
                    self.registers.value(admitted),
                    storage.0,
                    self.registers.value(charge),
                    overflow.map_or_else(|| "0".into(), |id| self.registers.value(id)),
                    u8::from(replace),
                    self.registers.value(available)
                )
                .unwrap();
            }
            Inst::FrameActive { storage, result } => writeln!(
                self.out,
                "{} = f->charge{}.active;",
                self.registers.value(result),
                storage.0
            )
            .unwrap(),
            Inst::FrameRefund { storage } => {
                writeln!(self.out, "frame_refund(&f->charge{});", storage.0).unwrap()
            }
            Inst::Grow {
                result,
                available,
                carrier,
                charge,
                overflow,
                size,
                align,
                capacity,
                moved,
                refund,
            } => {
                writeln!(
                    self.out,
                    "{} = grow({}, {}, {}, {}, {align}u, {}, {}, {}, &{});",
                    self.registers.value(result),
                    self.registers.address(carrier),
                    self.registers.value(charge),
                    overflow.map_or_else(|| "0".into(), |id| self.registers.value(id)),
                    self.registers.value(size),
                    self.registers.value(capacity),
                    self.registers.value(moved),
                    self.registers.value(refund),
                    self.registers.value(available)
                )
                .unwrap();
                writeln!(self.out, "if (invocation.status == 2) return;").unwrap();
            }
            Inst::LimitEnter {
                admitted,
                available,
                bytes,
            } => writeln!(
                self.out,
                "{} = enter_bytes({}, &{}); if (invocation.status==2) return;",
                self.registers.value(admitted),
                self.registers.value(bytes),
                self.registers.value(available)
            )
            .unwrap(),
            Inst::LimitExit => {
                let exit = if self.empty_byte_exits.contains(&i) {
                    "leave_bytes_empty();"
                } else {
                    "leave_bytes();"
                };
                writeln!(self.out, "{exit}").unwrap();
            }
            Inst::Drop { ty, address, fail } => self.drop_value(i, ty, address, fail, &at)?,
            Inst::Call { call } => {
                let call = &self.body.calls[call.index()];
                let args = call.args.get(&self.body.pools.args).unwrap();
                let results = call.results.get(&self.body.pools.values).unwrap();
                if let Callee::Runtime(op) = call.callee {
                    return self.runtime(op, args, results, call.fail, &at);
                }
                for (k, arg) in args.iter().enumerate() {
                    let (dst, val) = match *arg {
                        Arg::Address(id) => (format!("exchange[{k}]"), self.registers.address(id)),
                        Arg::Value(id) => (self.exchange(id, k), self.register(id)),
                    };
                    writeln!(self.out, "{dst} = {val};").unwrap();
                }
                let enter = match call.callee {
                    Callee::Direct(f) => format!("enter{}", f.0),
                    Callee::Indirect(ptr) => {
                        format!("((void (*)(word))(uintptr_t){})", self.registers.value(ptr))
                    }
                    _ => return Err(io::Error::other("unavailable compute call")),
                };
                writeln!(
                    self.out,
                    "frame->pc = {}; {enter}({at}); return;\nresume{i}: ;",
                    i + 1
                )
                .unwrap();
                if !self.failures.call_is_infallible(call.callee) {
                    writeln!(
                        self.out,
                        "if (invocation.failed) {{ {} }}",
                        failure(call.fail)
                    )
                    .unwrap();
                }
                for (k, id) in results.iter().enumerate() {
                    writeln!(
                        self.out,
                        "{} = {};",
                        self.register(*id),
                        self.exchange(*id, k)
                    )
                    .unwrap();
                }
            }
            _ => self.scalar(inst, &at)?,
        }
        Ok(())
    }
}
