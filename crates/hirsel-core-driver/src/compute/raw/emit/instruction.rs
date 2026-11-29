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
            Inst::Pointer { result, address } => {
                writeln!(self.out, "{} = {};", v(result), a(address)).unwrap()
            }
            Inst::ReadStatic { result, data } => {
                if !matches!(self.module.statics[data.index()], Static::Bytes { .. }) {
                    return Err(io::Error::other("unavailable compute aggregate static"));
                }
                writeln!(self.out, "{} = (addr)(uintptr_t)data{};", v(result), data.0).unwrap();
            }
            Inst::FunctionRef { result, function } => writeln!(
                self.out,
                "{} = (addr)(uintptr_t)enter{};",
                v(result),
                function.0
            )
            .unwrap(),
            Inst::Address { address, fail } => self.address(address, fail, &at)?,
            Inst::Read {
                result, address, ..
            } => {
                let t = self.body.values[result.index()];
                let bits = canonical_word(t, &format!("load({},{})", a(address), size(t)?))?;
                writeln!(self.out, "{} = {bits}; if (stopped()) return;", v(result)).unwrap();
            }
            Inst::Store { address, value } => writeln!(
                self.out,
                "store({}, {}, {}); if (stopped()) return;",
                a(address),
                v(value),
                size(self.body.values[value.index()])?
            )
            .unwrap(),
            Inst::Copy { to, from, bytes } | Inst::Move { to, from, bytes } => {
                writeln!(self.out,"if (!fits({},{}) || !fits({},{})) {{ invocation.status=2; return; }} __builtin_memmove((void*)(uintptr_t){},(const void*)(uintptr_t){},{});",a(to),v(bytes),a(from),v(bytes),a(to),a(from),v(bytes)).unwrap();
            }
            Inst::LayoutConst { result, ref query } => {
                let n = query.physical(PHYSICAL, &self.module.types, self.recipes);
                writeln!(self.out, "{} = {n}ull;", v(result)).unwrap();
            }
            Inst::Case { address, .. } | Inst::SetCase { address, .. } => {
                let PlaceTy::Declared(t) = self.body.addresses[address.index()].ty else {
                    return Err(io::Error::other("case of scalar"));
                };
                let Layout::Fixed(fixed) = &self.recipes[t.index()].layout else {
                    return Err(io::Error::other("compact case lowering unavailable"));
                };
                let tag = fixed.tag.ok_or_else(|| io::Error::other("missing tag"))?;
                let p = format!("({}+{})", a(address), tag.offset);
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
                        writeln!(self.out, "{} = {expr}; }}", v(result)).unwrap();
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
                    v(result),
                    v(frame),
                    v(size),
                    v(charge),
                    overflow.map_or("0".into(), v),
                    v(available)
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
                        a(carrier)
                    )
                    .unwrap();
                }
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
            } if matches!(kind, AllocKind::Own { .. })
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
                    v(result),
                    v(charge),
                    v(size),
                    overflow.map_or("0".into(), v),
                    v(available)
                )
                .unwrap();
                if kind.counted().is_some() {
                    writeln!(self.out, "if ({}) store({},1,8);", v(result), v(result)).unwrap();
                }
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
                writeln!(self.out,"{} = allocate_resource({}, {}, {align}u, {grant}ull, &{}); if (stopped()) return;",v(result),v(charge),v(size),v(available)).unwrap();
            }
            Inst::Free { block, charge } => {
                writeln!(self.out, "free_value({},{});", v(block), v(charge)).unwrap()
            }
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
                    v(admitted),
                    storage.0,
                    v(charge),
                    overflow.map_or("0".into(), v),
                    u8::from(replace),
                    v(available)
                )
                .unwrap();
            }
            Inst::FrameActive { storage, result } => {
                writeln!(self.out, "{} = f->charge{}.active;", v(result), storage.0).unwrap()
            }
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
                    v(result),
                    a(carrier),
                    v(charge),
                    overflow.map_or("0".into(), v),
                    v(size),
                    v(capacity),
                    v(moved),
                    v(refund),
                    v(available)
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
                v(admitted),
                v(bytes),
                v(available)
            )
            .unwrap(),
            Inst::LimitExit => writeln!(self.out, "leave_bytes();").unwrap(),
            Inst::Drop { ty, address, fail } => self.drop_value(ty, address, fail)?,
            Inst::Call { call } => {
                let call = &self.body.calls[call.index()];
                let args = call.args.get(&self.body.pools.args).unwrap();
                let results = call.results.get(&self.body.pools.values).unwrap();
                if let Callee::Runtime(op) = call.callee {
                    return self.runtime(op, args, results, call.fail, &at);
                }
                for (k, arg) in args.iter().enumerate() {
                    let val = match *arg {
                        Arg::Address(id) => a(id),
                        Arg::Value(id) => v(id),
                    };
                    writeln!(self.out, "exchange[{k}] = {val};").unwrap();
                }
                let enter = match call.callee {
                    Callee::Direct(f) => format!("enter{}", f.0),
                    Callee::Indirect(ptr) => format!("((void (*)(word))(uintptr_t){})", v(ptr)),
                    _ => return Err(io::Error::other("unavailable compute call")),
                };
                writeln!(self.out,"frame->pc = {}; {enter}({at}); return;\nresume{i}: if (invocation.failed) {{ {} }}",i+1,failure(call.fail)).unwrap();
                for (k, id) in results.iter().enumerate() {
                    writeln!(self.out, "{} = exchange[{k}];", v(*id)).unwrap();
                }
            }
            _ => self.scalar(inst, &at)?,
        }
        Ok(())
    }
}
