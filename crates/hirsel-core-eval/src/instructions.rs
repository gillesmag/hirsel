use super::*;

impl<'m, H: Host<'m>> Machine<'m, H> {
    /// Count a call in a [`run_counting_calls`] run.
    pub(super) fn count_call(&mut self, key: CallKey) {
        if let Some(calls) = &mut self.calls {
            *calls.entry(key).or_default() += 1;
        }
    }

    /// Address `a` of `f`'s body `b`: a null pointer its walk would leave stops
    /// the run ([`NullGuard`]), in step order with its `element` bounds checks.
    pub(super) fn address(
        &self,
        f: FuncId,
        b: &Body,
        slots: &[u64],
        vals: &[u64],
        places: &[(u64, At)],
        a: AddressId,
    ) -> X<(u64, At)> {
        let info = &b.addresses[a.index()];
        if let AddressBase::Value(v) = info.base
            && vals[v.index()] == 0
            && self.null_guard(f, b).base(a)
        {
            return self.null_walk();
        }
        let (mut p, mut at) = match info.base {
            AddressBase::Slot(s) => (slots[s.index()], self.at_place(b.slots[s.index()])),
            AddressBase::Value(v) => {
                let base_at = match b.values[v.index()] {
                    Ty::Ptr(pt) => match self.m.pointees[pt.index()] {
                        Pointee::Storage(_) => match info.ty {
                            PlaceTy::Declared(t) if info.steps.len == 0 => self.at_of(TypeRef(t.0)),
                            _ => At::Other,
                        },
                        _ => self.at_pointee(pt),
                    },
                    _ => At::Other,
                };
                (vals[v.index()], base_at)
            }
            AddressBase::Address(x) => places[x.index()],
        };
        let mut carrier_cap: Option<u64> = None;
        for step in info.steps.get(&b.pools.steps).unwrap() {
            let (case, field) = match *step {
                Step::Deref => {
                    let uw = self.unwrap_at(at);
                    if let At::Carrier(idx) = uw {
                        let data = self.load(p, 8);
                        if matches!(self.carriers[idx], FieldTy::Columns(_) | FieldTy::Map(..)) {
                            carrier_cap = Some(self.load(p + 16, 8));
                        } else {
                            carrier_cap = None;
                        }
                        p = data;
                        at = At::Storage(idx);
                        continue;
                    }
                    carrier_cap = None;
                    let target = self.load(p, 8);
                    if target == 0 {
                        return self.null_walk();
                    }
                    (p, at) = match uw {
                        At::Ptr(t) => (target, At::Decl(t)),
                        At::Box(t) => (target, self.at_of(t)),
                        At::Counted(t) => (target + 8, self.at_of(t)),
                        At::PtrVal(pt) => (target, self.at_pointee(pt)),
                        _ => panic!("deref of an untyped place"),
                    };
                    continue;
                }
                Step::Field(f) => match at {
                    At::Storage(idx) => {
                        let cap = carrier_cap.expect("multi-region storage deref loads cap");
                        let region = &self.carrier_regions[idx][f as usize];
                        let off = region.offset(cap);
                        if off != 0 {
                            p += off;
                        }
                        at = At::StorageRegion(idx, f);
                        continue;
                    }
                    At::MapEntry(idx) => {
                        (p, at) = self.entry_field(idx, f, p);
                        continue;
                    }
                    At::Node(t) => match f {
                        0 => {
                            at = At::Other;
                            continue;
                        }
                        1 => {
                            p += 8;
                            at = self.at_of(t);
                            continue;
                        }
                        _ => panic!("counted node has only fields 0 and 1"),
                    },
                    At::Env(t) => match f {
                        1 => {
                            p += 8;
                            at = At::Decl(t);
                            continue;
                        }
                        _ => panic!("environment block payload is field 1"),
                    },
                    At::Words => {
                        p += u64::from(f) * 8;
                        at = At::Other;
                        continue;
                    }
                    _ => (None, f),
                },
                Step::CaseField { case, field } => (Some(case), field),
                Step::Element(i) => {
                    let At::Array(k) = at else {
                        panic!("element of a place that is not an inline array")
                    };
                    let i = vals[i.index()];
                    if i >= self.arrays[k].1 {
                        return Err(Stop::Cause("Bounds"));
                    }
                    let (stride, element) = self.array_steps[k];
                    p += i * stride;
                    at = element;
                    continue;
                }
                Step::Byte(n) => {
                    p += vals[n.index()];
                    at = self.at_place(info.ty);
                    continue;
                }
                Step::Seq(w) => {
                    let Some(size) = self.unwrap_seq(at) else {
                        panic!("seq word of a place that is not a seq field")
                    };
                    p += w.offset();
                    at = match size {
                        Some(size) => At::Word(w, size),
                        None => At::Other,
                    };
                    continue;
                }
                Step::Index(i) => {
                    let idx_val = vals[i.index()];
                    match at {
                        At::Array(k) => {
                            let (stride, element) = self.array_steps[k];
                            p += idx_val * stride;
                            at = element;
                        }
                        At::Storage(ci) => {
                            let region = &self.carrier_regions[ci][0];
                            p += idx_val * region.stride;
                            at = self.at_field(&region.element);
                        }
                        At::StorageRegion(ci, r) => {
                            let region = &self.carrier_regions[ci][r as usize];
                            p += idx_val * region.stride;
                            at = match (&self.carriers[ci], r) {
                                (FieldTy::Map(..), 0) => At::MapEntry(ci),
                                (FieldTy::Map(..), _) => At::Other,
                                _ => self.at_field(&region.element),
                            };
                        }
                        _ => {
                            p += idx_val * self.place_size(info.ty);
                            at = self.at_place(info.ty);
                        }
                    }
                    continue;
                }
            };
            let At::Decl(t) = at else {
                panic!("field of an untyped place")
            };
            let off;
            (off, at) = self.field_step(t, case, field);
            p += off;
        }
        Ok((p, at))
    }

    pub(super) fn call_inst(
        &mut self,
        t: &mut Task,
        b: &Body,
        vals: &mut [u64],
        vectors: &mut simd::Vectors,
        places: &[(u64, At)],
        site: &CallSite,
    ) -> X<()> {
        let args = site.args.get(&b.pools.args).unwrap();
        let mut words = self.take_words();
        let sig = &self.m.signatures[site.signature.index()];
        let closure_target = if let Callee::Closure(at) = site.callee {
            let p = places[at.index()].0;
            self.touch(at, p, 16, false);
            let code = self.read_scalar(p, 8);
            let env = self.read_scalar(p + 8, 8);
            let dest_n = usize::from(sig.dest.is_some());
            for arg in &args[..dest_n] {
                match *arg {
                    Arg::Value(v) => vectors.push(b, vals, v, &mut words),
                    Arg::Address(a) => words.push(places[a.index()].0),
                }
            }
            words.push(env);
            for arg in &args[dest_n..] {
                match *arg {
                    Arg::Value(v) => vectors.push(b, vals, v, &mut words),
                    Arg::Address(a) => words.push(places[a.index()].0),
                }
            }
            Some(FuncId((code - FN_BASE) as u32))
        } else {
            for arg in args {
                match *arg {
                    Arg::Value(v) => vectors.push(b, vals, v, &mut words),
                    Arg::Address(a) => words.push(places[a.index()].0),
                }
            }
            None
        };
        let args = words;
        let held = self.frozen.len();
        if self.checks {
            self.lend(sig, &args);
        }
        let r = match site.callee {
            Callee::Direct(f) => {
                self.count_call(CallKey::Direct(f));
                self.call(t, f, &args)
            }
            Callee::Indirect(v) | Callee::PackExport(v) => {
                let callee = FuncId((vals[v.index()] - FN_BASE) as u32);
                let signature = site.signature;
                self.count_call(CallKey::Indirect { signature, callee });
                self.call(t, callee, &args)
            }
            Callee::Closure(_) => {
                let callee = closure_target.unwrap();
                let signature = site.signature;
                self.count_call(CallKey::Indirect { signature, callee });
                self.call(t, callee, &args)
            }
            Callee::Runtime(op) => self.rt(t, op, &args).map(|r| {
                self.results.clear();
                self.results.extend_from_slice(&r);
            }),
        };
        self.frozen.truncate(held);
        self.words.push(args);
        r?;
        vectors.unpack(
            b,
            vals,
            site.results.get(&b.pools.values).unwrap(),
            &self.results,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn inst(
        &mut self,
        t: &mut Task,
        b: &Body,
        slots: &[u64],
        vals: &mut [u64],
        vectors: &mut simd::Vectors,
        places: &mut [(u64, At)],
        frame_charges: &mut HashMap<AddressId, u64>,
        inst: &Inst,
    ) -> X<()> {
        let ty = |v: ValueId| b.values[v.index()];
        match *inst {
            Inst::Const { result, bits } => vals[result.index()] = bits,
            Inst::Simd { .. }
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. }
            | Inst::PutLanes { .. } => self.simd_inst(b, vals, vectors, places, inst)?,
            Inst::LayoutConst { .. } => unreachable!("engine-private operands are resolved"),
            Inst::FunctionRef { result, function } => {
                vals[result.index()] = FN_BASE + u64::from(function.0)
            }
            Inst::DescriptorRef {
                result, function, ..
            } => vals[result.index()] = self.descriptors[function.index()],
            // Statics are the first blocks, in module order.
            Inst::ReadStatic { result, data } => vals[result.index()] = ptr(data.index(), 0),
            Inst::CompactWidth { result, word, .. } => vals[result.index()] = vals[word.index()],
            Inst::Unary {
                result,
                op,
                operand,
                ..
            } => {
                let (t, x) = (ty(operand), vals[operand.index()]);
                vals[result.index()] = match op {
                    UnaryOp::Not => x ^ 1,
                    UnaryOp::BitNot => mask(t, !x),
                    UnaryOp::Neg if t.is_float() => scalar::float_neg(t, x),
                    UnaryOp::Neg => fit(t, -int(t, x)).ok_or(Stop::Cause("Overflow"))?,
                };
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                ..
            } => {
                let t = ty(left);
                let (a, c) = (vals[left.index()], vals[right.index()]);
                vals[result.index()] = if t.is_float() {
                    float_binary(t, op, a, c)
                } else {
                    let division = matches!(op, BinaryOp::Div | BinaryOp::Rem);
                    int_binary(t, op, a, c).ok_or(Stop::Cause(if division && c == 0 {
                        "Division"
                    } else {
                        "Overflow"
                    }))?
                };
            }
            Inst::Compare {
                result,
                op,
                left,
                right,
            } => {
                let t = ty(left);
                let (a, c) = (vals[left.index()], vals[right.index()]);
                vals[result.index()] = u64::from(if t.is_float() {
                    scalar::float_compare(t, op, a, c)
                } else {
                    scalar::compare(op, Some(int(t, a).cmp(&int(t, c))))
                });
            }
            Inst::Convert {
                result,
                flag,
                operand,
                mode,
            } => {
                let (r, fl) = convert(mode, ty(operand), ty(result), vals[operand.index()]);
                vals[result.index()] = r;
                if let Some(f) = flag {
                    vals[f.index()] = fl;
                }
            }
            Inst::IntArith {
                result,
                flag,
                op,
                mode,
                left,
                right,
            } => {
                let t = ty(left);
                let (a, c) = (int(t, vals[left.index()]), int(t, vals[right.index()]));
                let exact = match op {
                    ArithOp::Add => Some(a + c),
                    ArithOp::Sub => Some(a - c),
                    ArithOp::Mul => Some(a.saturating_mul(c)),
                    ArithOp::Div => (c != 0).then(|| a / c),
                };
                let fits = exact.and_then(|e| fit(t, e));
                vals[result.index()] = match mode {
                    ArithMode::Checked if op == ArithOp::Div => fits.unwrap_or(0),
                    ArithMode::Wrapping | ArithMode::Checked if op == ArithOp::Mul => {
                        mask(t, vals[left.index()].wrapping_mul(vals[right.index()]))
                    }
                    ArithMode::Wrapping | ArithMode::Checked => mask(t, exact.unwrap() as u64),
                    ArithMode::Saturating => {
                        let (lo, hi) = range(t);
                        fit(t, exact.unwrap().clamp(lo, hi)).unwrap()
                    }
                };
                if let Some(f) = flag {
                    vals[f.index()] = u64::from(fits.is_none());
                }
            }
            Inst::MulAdd {
                result,
                left,
                right,
                addend,
            } => {
                let t = ty(result);
                let [a, c, d] = [left, right, addend].map(|v| vals[v.index()]);
                vals[result.index()] = scalar::float_mul_add(t, a, c, d);
            }
            Inst::ScalarUnary {
                result,
                op,
                operand,
            } => {
                let (t, x) = (ty(operand), vals[operand.index()]);
                let w = width(t);
                let f = || float(t, x);
                vals[result.index()] = match op {
                    ScalarUnaryOp::Sqrt => scalar::float_sqrt(t, x),
                    ScalarUnaryOp::Floor => bits(t, f().floor()),
                    ScalarUnaryOp::Ceil => bits(t, f().ceil()),
                    ScalarUnaryOp::Trunc => bits(t, f().trunc()),
                    ScalarUnaryOp::Round => bits(t, f().round()),
                    ScalarUnaryOp::RoundEven => bits(t, f().round_ties_even()),
                    ScalarUnaryOp::Abs => scalar::float_abs(t, x),
                    ScalarUnaryOp::LeadingZeros => u64::from(x.leading_zeros() - (64 - w)),
                    ScalarUnaryOp::TrailingZeros => u64::from(x.trailing_zeros().min(w)),
                    ScalarUnaryOp::CountOnes => u64::from(x.count_ones()),
                    ScalarUnaryOp::SwapBytes => x.swap_bytes() >> (64 - w),
                    ScalarUnaryOp::ReverseBits => x.reverse_bits() >> (64 - w),
                };
            }
            Inst::Address { address, .. } => {
                let f = t.at.last().unwrap().f;
                places[address.index()] = self.address(f, b, slots, vals, places, address)?;
            }
            Inst::Case { result, address } => {
                let (p, At::Decl(ty)) = places[address.index()] else {
                    panic!("case of an untyped place")
                };
                vals[result.index()] = u64::from(self.case_at(p, ty));
            }
            Inst::SetCase { address, case } => {
                let (p, At::Decl(ty)) = places[address.index()] else {
                    panic!("set_case of an untyped place")
                };
                let tag = self.fixed(ty).tag.expect("a variant");
                // A niche variant's dataful case is made by its payload alone.
                if let Some(word) = hirsel_core_layout::case_word(&tag, case) {
                    self.store(p + tag.offset, tag.width as usize, word);
                }
            }
            Inst::Read {
                result,
                address,
                mode,
            } => {
                let n = bytes_of(ty(result));
                let p = places[address.index()].0 + mode.locator_offset().unwrap_or(0);
                if matches!(mode, ReadMode::DescriptorCode | ReadMode::PackEntry) {
                    vals[result.index()] = self.read_code(address, p, mode == ReadMode::PackEntry);
                } else {
                    self.touch(address, p, n, false);
                    if matches!(ty(result), Ty::Vector(_)) {
                        vectors.set(result, self.load_vector(p, n));
                    } else {
                        vals[result.index()] = self.read_scalar(p, n);
                    }
                }
                if let (p, At::Word(w, size)) = places[address.index()] {
                    self.check_carrier(p - w.offset(), size, None);
                }
            }
            Inst::Store { address, value } => {
                let (t, x) = (ty(value), vals[value.index()]);
                if let Ty::Vector(shape) = t {
                    let ptr = places[address.index()].0;
                    let n = shape.size() as usize;
                    self.touch(address, ptr, n, true);
                    self.store_vector(ptr, shape, &vectors.value(value), n);
                    return Ok(());
                }
                let x = if t.is_float() {
                    self.float_store_word(t, x)
                } else {
                    x
                };
                let n = bytes_of(t);
                self.touch(address, places[address.index()].0, n, true);
                self.store(places[address.index()].0, n, x);
                if let (p, At::Word(w, size)) = places[address.index()] {
                    self.check_carrier(p - w.offset(), size, Some(w));
                }
            }
            // `StorageLive` begins the slot's storage unwritten, whether or not
            // it was live; after `StorageDead` a use of an address into it is a
            // stop until it begins again (crate docs, "Values, slots and
            // addresses").
            Inst::StorageLive { slot } => {
                let size = self.place_size(b.slots[slot.index()]) as usize;
                let blk = &mut self.mem[split(slots[slot.index()]).0];
                blk.bytes.clear();
                blk.bytes.resize(size, 0);
                blk.live = true;
            }
            // The record stays in the table until the activation ends, so a
            // later `StorageLive` revives the same identity; reads of it stop
            // while it is not live.
            Inst::StorageDead { slot } => {
                let blk = &mut self.mem[split(slots[slot.index()]).0];
                blk.live = false;
                blk.bytes.clear();
            }
            Inst::UpdateMask {
                result,
                mask: mv,
                field,
                initialized,
            } => {
                let x = vals[mv.index()];
                vals[result.index()] = if initialized {
                    x | (1 << field)
                } else {
                    x & !(1 << field)
                };
            }
            Inst::Call { .. } => unreachable!("calls dispatch from the block loop"),
            Inst::Alloc {
                result,
                available,
                region_entry,
                ref kind,
                place,
                charge,
                overflow,
                size,
                align,
            } => {
                if place == AllocPlace::ConstantCharge && !self.host.constant_budget() {
                    vals[result.index()] = hirsel_core_ir::CONSTANT_CHARGE_SKIPPED;
                    vals[available.index()] = 1;
                    return Ok(());
                }
                let l = t.limits.last().unwrap().clone();
                if let Some(token) = region_entry {
                    vals[token.index()] = 0;
                }
                let bytes = match (size, kind) {
                    (AllocSize::Bytes(v), _) => vals[v.index()],
                    (AllocSize::Capacity(c), AllocKind::Own { edge }) => {
                        self.storage_bytes(edge, vals[c.index()])
                    }
                    (AllocSize::Capacity(_), _) => {
                        unreachable!("wf: only a carrier states a capacity")
                    }
                };
                let n = vals[charge.index()];
                match self.guest_admission(&l, n, overflow.is_some_and(|v| vals[v.index()] != 0))? {
                    Err(room) => (vals[result.index()], vals[available.index()]) = (0, room),
                    Ok(()) if let AllocPlace::LentFrame(at) = place => {
                        let p = places[at.index()].0;
                        let slot = &mut self.mem[split(p).0];
                        slot.limit = Some(l);
                        slot.charge = n;
                        slot.lent_size = Some(bytes);
                        slot.class = Some(kind.cleanup(&self.m.types, &self.recipes));
                        (vals[result.index()], vals[available.index()]) = (p, 0);
                    }
                    Ok(()) => {
                        let res = match kind {
                            AllocKind::Resource { grant, .. } => Some(Res {
                                grant: *grant,
                                creator: self.host.current(),
                                settled: false,
                                cell_used: false,
                            }),
                            _ => None,
                        };
                        let size = if place == AllocPlace::ConstantCharge {
                            0
                        } else {
                            bytes
                        };
                        let p = self.try_block(size, Some(l.clone()), n, res)?;
                        self.mem[split(p).0].align = align;
                        self.mem[split(p).0].private = place == AllocPlace::PrivateBytes
                            || kind.private_resource(&self.m.types);
                        if let AllocKind::Environment { ty } = kind {
                            self.store(p, 8, ENV_BASE + u64::from(ty.0));
                        }
                        if let Some(count) = kind.counted() {
                            self.mem[split(p).0].counted = Some(count);
                            self.store(p, 8, 1);
                            if count == Counted::Arc {
                                self.event(ARC_NEW, 0, 1);
                            }
                        }
                        self.mem[split(p).0].class =
                            Some(kind.cleanup(&self.m.types, &self.recipes));
                        if let AllocPlace::Region(r) = place {
                            let region =
                                &mut self.regions[(vals[r.index()] - REGION_BASE) as usize];
                            if let Some(token) = region_entry {
                                vals[token.index()] = region.len() as u64;
                            }
                            region.push(split(p).0);
                        }
                        (vals[result.index()], vals[available.index()]) = (p, 0);
                    }
                }
            }
            Inst::Free { block, charge } => {
                let p = vals[block.index()];
                assert!(self.mem[split(p).0].live, "free of a non-block");
                assert_eq!(
                    self.mem[split(p).0].charge,
                    vals[charge.index()],
                    "free refunds another charge"
                );
                self.free(p);
            }
            Inst::PromoteFrame { carrier } => {
                let at = places[carrier.index()].0;
                if let Some(FieldTy::Seq(elem)) =
                    sequence_edge(&self.m.types, b.addresses[carrier.index()].ty)
                {
                    let old = self.load(at, 8);
                    if old != 0 && self.mem[split(old).0].lent_size.is_some() {
                        let bytes = (self.load(at + 8, 8) * self.stride(elem)) as usize;
                        let slot = &mut self.mem[split(old).0];
                        let size = slot.lent_size.take().unwrap();
                        let charge = std::mem::take(&mut slot.charge);
                        let payer = slot.limit.take();
                        let class = slot.class.take();
                        let data = self.try_block(size, payer, charge, None)?;
                        let heap = &mut self.mem[split(data).0];
                        heap.class = class;
                        self.copy_bytes(old, data, bytes);
                        self.store(at, 8, data);
                    }
                }
            }
            Inst::FrameAdmit { .. } | Inst::FrameActive { .. } | Inst::FrameRefund { .. } => {
                self.frame_budget(t, vals, frame_charges, inst)?;
            }
            Inst::Pointer { result, address } => vals[result.index()] = places[address.index()].0,
            Inst::Trim {
                block,
                region,
                entry: _,
                previous,
                charge,
            } => {
                let (blk, o) = split(vals[block.index()]);
                let (n, old) = (vals[charge.index()], self.mem[blk].charge);
                assert_eq!(old, vals[previous.index()], "writer retained charge");
                assert!(self.regions[(vals[region.index()] - REGION_BASE) as usize].contains(&blk));
                assert!(
                    o == 0 && n <= old,
                    "trim of a non-block or above its charge"
                );
                self.mem[blk].charge = n;
                self.refund(
                    self.mem[blk].limit.clone().expect("a region block"),
                    old - n,
                );
            }
            Inst::RegionOpen { result } => {
                self.regions.push(Vec::new());
                vals[result.index()] = REGION_BASE + self.regions.len() as u64 - 1;
            }
            Inst::RegionClose { region } => {
                let blocks = std::mem::take(
                    &mut self.regions[(vals[region.index()] - REGION_BASE) as usize],
                );
                for blk in blocks {
                    self.free(ptr(blk, 0));
                }
            }
            Inst::Step { .. } => self.take_steps(t, 1)?,
            Inst::StackCheck { .. } => self.stack_check(t)?,
            Inst::LimitEnter {
                admitted,
                available,
                bytes,
            } => {
                let cur = t.limits.last().unwrap();
                let n = vals[bytes.index()];
                let (ok, room) = match self.guest_admission(cur, n, false)? {
                    Ok(()) => (1, 0),
                    Err(room) => (0, room),
                };
                if ok == 1 {
                    let l = Limit::new(n, Some(cur.clone()), self.host.current());
                    t.limits.push(l);
                }
                (vals[admitted.index()], vals[available.index()]) = (ok, room);
            }
            // A read hint has no observable effect (core.md, Prefetch).
            Inst::BuiltinUse { .. } | Inst::LoopIteration | Inst::Prefetch { .. } => {}
            Inst::LimitExit => {
                let l = t.limits.pop().unwrap();
                self.end_limit(l, None);
            }
            Inst::Drop { address, ty, .. } => {
                let at = places[address.index()].0;
                if self.clean(t, cleanup::CleanupWork::value(at, TypeRef(ty.0)))? {
                    return Err(Stop::Chained);
                }
            }
            Inst::Copy { to, from, len, .. } => {
                let bytes = match len {
                    CopyLen::Whole => self.place_size(b.addresses[to.index()].ty),
                    CopyLen::Elements(n) => {
                        vals[n.index()].wrapping_mul(self.place_size(b.addresses[to.index()].ty))
                    }
                    CopyLen::Bytes(bytes) => vals[bytes.index()],
                };
                self.copies += u64::from(self.copy_size == Some(bytes));
                let n = bytes as usize;
                if n == 0 {
                    // Zero bytes touch no storage; a zero-sized `List`'s null data is
                    // a valid operand (SEM-4).
                    return Ok(());
                }
                self.touch(from, places[from.index()].0, n, false);
                self.touch(to, places[to.index()].0, n, true);
                work_tally::bytes(n as u64);
                let (f, t) = (places[from.index()].0, places[to.index()].0);
                // The whole source is read before the target is written: the
                // ranges may overlap.
                self.copy_bytes(f, t, n);
            }
            Inst::Move { to, from, len } => {
                let bytes = match len {
                    CopyLen::Whole => self.place_size(b.addresses[to.index()].ty),
                    CopyLen::Elements(n) => {
                        vals[n.index()].wrapping_mul(self.place_size(b.addresses[to.index()].ty))
                    }
                    CopyLen::Bytes(bytes) => vals[bytes.index()],
                };
                let n = bytes as usize;
                if n == 0 {
                    return Ok(());
                }
                self.touch(from, places[from.index()].0, n, false);
                self.touch(to, places[to.index()].0, n, true);
                let f = places[from.index()].0;
                work_tally::bytes(n as u64);
                // Read the whole source first, so an overlapping target sees the old bytes.
                self.copy_bytes(f, places[to.index()].0, n);
            }
            Inst::Grow {
                result,
                available,
                carrier,
                charge,
                overflow,
                capacity,
                moved,
                refund,
                ..
            } => {
                let at = places[carrier.index()].0;
                let edge = sequence_edge(&self.m.types, b.addresses[carrier.index()].ty)
                    .expect("wf: grow of a sequence carrier")
                    .clone();
                let FieldTy::Seq(elem) = &edge else {
                    unreachable!("a sequence edge")
                };
                self.touch(carrier, at, hirsel_core_layout::SEQ_CARRIER as usize, true);
                let (old, len, cap) = (
                    self.load(at, 8),
                    self.load(at + 8, 8),
                    self.load(at + 16, 8),
                );
                // Capacity 0 owns nothing (empty, or static bytes): its producer
                // allocates in the current limit and copies instead.
                assert!(
                    cap != 0,
                    "grow of a carrier with capacity 0, which owns no storage"
                );
                let ob = split(old).0;
                assert!(
                    split(old).1 == 0 && self.mem[ob].live && !self.mem[ob].fixed,
                    "grow of storage its carrier does not own"
                );
                self.edge(old, &edge, "grow's old storage");
                let l = t.limits.last().unwrap().clone();
                let n = vals[charge.index()];
                match self.guest_admission(&l, n, overflow.is_some_and(|v| vals[v.index()] != 0))? {
                    // Refused: the carrier, its block and the block's elements stay.
                    Err(room) => (vals[result.index()], vals[available.index()]) = (0, room),
                    Ok(()) => {
                        let (bytes, new_cap) = (vals[moved.index()], vals[capacity.index()]);
                        let size = self.storage_bytes(&edge, new_cap);
                        assert_eq!(
                            bytes,
                            len * self.stride(elem),
                            "grow moves another byte count than its carrier's length times the stride"
                        );
                        assert_eq!(
                            vals[refund.index()],
                            self.mem[ob].charge,
                            "grow refunds another charge than its old block's"
                        );
                        assert!(
                            len <= new_cap && bytes <= size,
                            "grow to a block that does not hold the carrier's elements"
                        );
                        let p = self.try_block(size, Some(l.clone()), n, None)?;
                        let nb = split(p).0;
                        self.mem[nb].class =
                            Some(cleanup_class(&self.m.types, &self.recipes, &edge));
                        self.copy_bytes(old, p, bytes as usize);
                        // The carrier takes the new block before the old one's refund.
                        self.store(at, 8, p);
                        self.store(at + 16, 8, new_cap);
                        self.free(old);
                        (vals[result.index()], vals[available.index()]) = (p, 0);
                    }
                }
            }
            Inst::SeqPush { .. } | Inst::SeqPop { .. } | Inst::Exchange { .. } => {
                self.closed(b, places, inst)
            }
            Inst::SeqTruncate { carrier, to, .. } => {
                let cut = self.truncate(b, vals, places, carrier, to);
                if self.clean(t, cleanup::CleanupWork::cut(cut))? {
                    return Err(Stop::Chained);
                }
            }
            Inst::Share { to, node, kind } => {
                self.share_counted(vals[node.index()], kind);
                vals[to.index()] = vals[node.index()];
            }
            Inst::Release { node, ty, kind } => {
                self.kind(vals[node.index()], kind);
                self.clean(
                    t,
                    cleanup::CleanupWork::release(vals[node.index()], TypeRef(ty.0), false),
                )?;
            }
            Inst::TryUnwrap { result, node, kind } => {
                self.kind(vals[node.index()], kind);
                let unique = self.load(vals[node.index()], 8) == 1;
                vals[result.index()] = u64::from(unique);
                if kind == Counted::Arc {
                    self.event(ARC_UNWRAP, 0, u64::from(unique));
                }
            }
            Inst::Closure { to, code, env } => {
                let p = places[to.index()].0;
                self.touch(to, p, 16, true);
                self.store(p, 8, vals[code.index()]);
                self.store(p + 8, 8, vals[env.index()]);
            }
            Inst::Carrier { to, kind } => {
                let p = places[to.index()].0;
                self.touch(to, p, hirsel_core_layout::SEQ_CARRIER as usize, true);
                let (data, len, cap) = match kind {
                    CarrierKind::Empty => {
                        let zst = match carrier_edge(&self.m.types, b.addresses[to.index()].ty) {
                            Some(FieldTy::Seq(e)) => self.stride(e) == 0,
                            _ => false,
                        };
                        (0, 0, if zst { u64::MAX } else { 0 })
                    }
                    CarrierKind::MapStrongEmpty => (1, 0, 0),
                    CarrierKind::Block {
                        block,
                        len,
                        capacity,
                    } => (
                        vals[block.index()],
                        vals[len.index()],
                        vals[capacity.index()],
                    ),
                    CarrierKind::Slice { from, lo, hi } => {
                        let fp = places[from.index()].0;
                        let lo = vals[lo.index()];
                        let hi = vals[hi.index()];
                        let stride = match carrier_edge(&self.m.types, b.addresses[to.index()].ty) {
                            Some(FieldTy::Seq(e)) => self.stride(e),
                            _ => 0,
                        };
                        let len = hi - lo;
                        let data = if carrier_edge(&self.m.types, b.addresses[from.index()].ty)
                            .is_some()
                        {
                            self.touch(from, fp, hirsel_core_layout::SEQ_CARRIER as usize, false);
                            let src_data = self.read_scalar(fp, 8);
                            if src_data == 0 {
                                0
                            } else {
                                src_data + lo * stride
                            }
                        } else {
                            fp + lo * stride
                        };
                        (data, len, len)
                    }
                    CarrierKind::Column { from, field } => {
                        let fp = places[from.index()].0;
                        self.touch(from, fp, hirsel_core_layout::SEQ_CARRIER as usize, false);
                        let src_data = self.read_scalar(fp, 8);
                        let src_len = self.read_scalar(fp + 8, 8);
                        let src_cap = self.read_scalar(fp + 16, 8);
                        let mut off = 0u64;
                        if let Some(FieldTy::Columns(row)) =
                            carrier_edge(&self.m.types, b.addresses[from.index()].ty)
                        {
                            let strides = hirsel_core_layout::column_strides(
                                &self.m.types,
                                &self.recipes,
                                row,
                            );
                            for (_, stride) in strides.into_iter().take(field as usize) {
                                off += (src_cap * stride).next_multiple_of(8);
                            }
                        }
                        let data = if src_data == 0 { 0 } else { src_data + off };
                        (data, src_len, src_len)
                    }
                    CarrierKind::StaticLocator { data, at } => {
                        let (bytes, width) = self.m.statics[data.index()]
                            .compact_window()
                            .expect("checked frozen locator");
                        let len = bytes.len() as u64;
                        self.touch(to, p, 32, true);
                        self.store(p + 24, 8, width.bytes());
                        (ptr(data.index(), 16), len, at)
                    }
                    CarrierKind::Static { data, len } => (ptr(data.index(), 0), len, 0),
                    CarrierKind::StaticComputed { data } => {
                        let base = ptr(data.index(), 0);
                        let len = self.load(base, 8);
                        (if len == 0 { 0 } else { base + 8 }, len, 0)
                    }
                    CarrierKind::DescriptorIdentity { descriptor } => {
                        let d = vals[descriptor.index()];
                        let len = self.load(d + 8, 8);
                        (if len == 0 { 0 } else { d + 24 }, len, 0)
                    }
                    CarrierKind::DescriptorRevision { descriptor } => {
                        let d = vals[descriptor.index()];
                        let rev = d.wrapping_add(self.load(d + 16, 8));
                        let len = if rev == 0 { 0 } else { self.load(rev, 8) };
                        (if len == 0 { 0 } else { rev + 8 }, len, 0)
                    }
                    CarrierKind::Frame {
                        storage,
                        len,
                        capacity,
                    } => (
                        places[storage.index()].0,
                        vals[len.index()],
                        vals[capacity.index()],
                    ),
                    CarrierKind::MapGroups { from } => {
                        let fp = places[from.index()].0;
                        self.touch(from, fp, hirsel_core_layout::SEQ_CARRIER as usize, false);
                        let src_data = self.read_scalar(fp, 8);
                        let src_cap = self.read_scalar(fp + 16, 8);
                        if src_cap == 0 || src_data == 0 {
                            (0, 0, 0)
                        } else if let Some(map_ft) =
                            carrier_edge(&self.m.types, b.addresses[from.index()].ty)
                        {
                            let regions = hirsel_core_layout::storage::regions(
                                hirsel_core_layout::PhysicalLayout::Native64,
                                &self.m.types,
                                &self.recipes,
                                map_ft,
                            )
                            .expect("wf: map_groups requires a map carrier");
                            let off = regions[2].offset(src_cap);
                            let bytes = regions[2].count(src_cap);
                            (src_data + off, bytes, bytes)
                        } else {
                            (0, 0, 0)
                        }
                    }
                    CarrierKind::LocatorWindow { from } => {
                        let fp = places[from.index()].0;
                        self.touch(from, fp, 16, false);
                        let base = self.read_scalar(fp, 8);
                        let len = self.read_scalar(fp + 8, 8);
                        (base, len, len)
                    }
                    CarrierKind::FrozenView { from } => {
                        let fp = places[from.index()].0;
                        self.touch(from, fp, hirsel_core_layout::SEQ_CARRIER as usize, false);
                        let src_data = self.read_scalar(fp, 8);
                        let meta = self.read_scalar(fp + 8, 8);
                        let src_cap = self.read_scalar(fp + 16, 8);
                        let len = if meta & 1 != 0 { src_cap } else { meta >> 1 };
                        // Word 2 is a static carrier's length, a heap one's capacity.
                        if len == 0 {
                            (0, 0, 0)
                        } else {
                            (src_data, len, src_cap)
                        }
                    }
                };
                self.store(p, 8, data);
                self.store(p + 8, 8, len);
                self.store(p + 16, 8, cap);
            }
        }
        Ok(())
    }
}
