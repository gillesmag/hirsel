use super::*;

struct Build<'a> {
    old: &'a Body,
    n: Body,
    cur: Vec<(Inst, Option<Anchor>)>,
    done: Vec<Vec<(Inst, Option<Anchor>)>>,
    local: HashMap<ValueId, ValueId>,
    home: HashMap<ValueId, AddressId>,
}

impl Build<'_> {
    fn value(&mut self, ty: Ty) -> ValueId {
        self.n.values.push(ty);
        ValueId(self.n.values.len() as u32 - 1)
    }
    fn emit(&mut self, inst: Inst) {
        self.cur.push((inst, None));
    }
    fn konst(&mut self, ty: Ty, bits: u64) -> ValueId {
        let result = self.value(ty);
        self.emit(Inst::Const { result, bits });
        result
    }
    fn address(&mut self, base: AddressBase, steps: &[Step], ty: PlaceTy) -> AddressId {
        let steps = PoolRange::push(&mut self.n.pools.steps, steps.iter().copied());
        self.n.addresses.push(AddressInfo { base, steps, ty });
        AddressId(self.n.addresses.len() as u32 - 1)
    }
    fn in_record(&mut self, rec: ValueId, steps: &[Step], place: PlaceTy) -> AddressId {
        let a = self.address(AddressBase::Value(rec), steps, place);
        self.emit(Inst::Address {
            address: a,
            fail: None,
        });
        a
    }
    fn field(&mut self, row: &Row, rec: ValueId, offset: u64, place: PlaceTy) -> AddressId {
        let (field, bytes) = row.field(offset);
        if bytes {
            let zero = self.konst(Ty::Scalar(Scalar::U64), 0);
            self.in_record(rec, &[Step::Field(field), Step::Byte(zero)], place)
        } else {
            self.in_record(rec, &[Step::Field(field)], place)
        }
    }
    fn pointer(&mut self, pointees: &mut Vec<Pointee>, a: AddressId) -> ValueId {
        let ptr_ty = intern_pt(pointees, Pointee::Place(self.n.addresses[a.index()].ty));
        let result = self.value(ptr_ty);
        self.emit(Inst::Pointer { result, address: a });
        result
    }
    fn at_place(
        &mut self,
        pointees: &mut Vec<Pointee>,
        row: &Row,
        rec: ValueId,
        offset: u64,
        place: PlaceTy,
    ) -> ValueId {
        let a = self.field(row, rec, offset, place);
        self.pointer(pointees, a)
    }
    fn get(&mut self, v: ValueId) -> ValueId {
        if let Some(&x) = self.local.get(&v) {
            return x;
        }
        let Some(&home) = self.home.get(&v) else {
            return v;
        };
        let result = self.value(self.old.values[v.index()]);
        self.emit(Inst::Read {
            result,
            address: home,
            mode: ReadMode::Bits,
        });
        self.local.insert(v, result);
        result
    }
    fn defined(&mut self, v: ValueId) {
        if let Some(&home) = self.home.get(&v) {
            self.emit(Inst::Store {
                address: home,
                value: v,
            });
        }
        self.local.insert(v, v);
    }
    fn block(&mut self) -> BlockId {
        self.n.blocks.push(Block {
            params: PoolRange::EMPTY,
            insts: PoolRange::EMPTY,
            anchor: None,
            decision: false,
        });
        self.n.terminators.push(Terminator::Unreachable);
        BlockId(self.n.blocks.len() as u32 - 1)
    }
    fn close(&mut self, id: BlockId, terminator: Terminator, anchor: Option<Anchor>) {
        if self.done.len() <= id.index() {
            self.done.resize_with(id.index() + 1, Vec::new);
        }
        self.done[id.index()] = std::mem::take(&mut self.cur);
        self.n.blocks[id.index()].anchor = anchor;
        self.n.terminators[id.index()] = terminator;
    }

    fn return_to_dispatcher(
        &mut self,
        block: BlockId,
        continuation: AddressId,
        site: ValueId,
        dummies: &[ValueId],
    ) {
        self.emit(Inst::Store {
            address: continuation,
            value: site,
        });
        let values = PoolRange::push(&mut self.n.pools.values, dummies.iter().copied());
        self.n.parked_returns.insert(block);
        self.close(block, Terminator::Return(values), None);
    }
    fn finish(mut self) -> Body {
        for (id, insts) in std::mem::take(&mut self.done).into_iter().enumerate() {
            let start = self.n.insts.len() as u32;
            for (inst, a) in insts {
                self.n.insts.push(inst);
                self.n.inst_anchors.push(a);
            }
            let len = self.n.insts.len() as u32 - start;
            self.n.blocks[id].insts = PoolRange::new(start, len);
        }
        self.n
    }
    fn edge(&mut self, target: BlockId, args: Vec<ValueId>, cold: bool) -> EdgeId {
        let args = PoolRange::push(&mut self.n.pools.values, args);
        self.n.edges.push(Edge { target, args, cold });
        EdgeId(self.n.edges.len() as u32 - 1)
    }
}

fn intern_pt(pointees: &mut Vec<Pointee>, pt: Pointee) -> Ty {
    if let Some(i) = pointees.iter().position(|p| *p == pt) {
        return Ty::Ptr(PtRef(i as u32));
    }
    let id = PtRef(pointees.len() as u32);
    pointees.push(pt);
    Ty::Ptr(id)
}

pub(super) struct Calls<'a> {
    pub(super) variant: &'a dyn Fn(FuncId) -> (FuncId, SigId),
    pub(super) returnable: &'a dyn Fn(RtOp, SigId) -> SigId,
    pub(super) transfer: &'a dyn Fn(FuncId) -> (FuncId, RtOp, SigId, Ty, bool),
}

pub(super) fn build(
    pointees: &mut Vec<Pointee>,
    old: &Body,
    s: &Shape,
    row: &Row,
    root: bool,
    results_ty: &[Ty],
    calls: &Calls,
) -> (Body, Vec<BlockId>) {
    let nb = old.blocks.len();
    let mut b = Build {
        old,
        n: Body {
            callable_parameters: old.callable_parameters.clone(),
            values: old.values.clone(),
            addresses: old.addresses.clone(),
            pools: Pools {
                values: vec![],
                steps: old.pools.steps.clone(),
                args: vec![],
                arms: vec![],
            },
            compact_roots: old.compact_roots.clone(),
            ..Body::default()
        },
        cur: vec![],
        done: vec![],
        local: HashMap::new(),
        home: HashMap::new(),
    };
    for _ in 0..=nb {
        b.block();
    }
    let map = |x: BlockId| if x.0 == 0 { BlockId(nb as u32) } else { x };
    let u64_ = Ty::Scalar(Scalar::U64);
    let mut entry: Vec<ValueId> = params(old, 0).to_vec();
    for inst in &old.insts {
        if hoisted(inst).is_some() {
            b.emit(inst.clone());
        }
    }
    let rec = if root {
        let size = b.konst(u64_, s.area);
        let rec = b.value(row.ptr);
        let args = PoolRange::push(&mut b.n.pools.args, [Arg::Value(size)]);
        let results = PoolRange::push(&mut b.n.pools.values, [rec]);
        b.n.calls.push(CallSite {
            callee: Callee::Runtime(RtOp::FrameRecord(row.ty)),
            signature: row.record,
            args,
            results,
            fail: None,
            cold: false,
        });
        b.emit(Inst::Call {
            call: CallId(b.n.calls.len() as u32 - 1),
        });
        rec
    } else {
        let rec = b.value(row.ptr);
        entry.push(rec);
        rec
    };
    b.n.blocks[0].params = PoolRange::push(&mut b.n.pools.values, entry);
    let own = b.field(row, rec, 0, PlaceTy::Value(u64_));
    let word = PlaceTy::Value(u64_);
    let leaf_word = match row.children.keys().next() {
        Some(&g) => {
            let (field, _) = row.field(s.child_at[&g]);
            b.in_record(rec, &[Step::Field(field), Step::Field(0)], word)
        }
        None => b.field(row, rec, CHILD, word),
    };
    let child_u64 = b.pointer(pointees, leaf_word);
    let mut children: BTreeMap<FuncId, (ValueId, AddressId)> = BTreeMap::new();
    for (&g, &child_row) in &row.children {
        let (field, _) = row.field(s.child_at[&g]);
        let record = b.in_record(rec, &[Step::Field(field)], PlaceTy::Declared(child_row));
        let ptr = b.pointer(pointees, record);
        let own = b.in_record(rec, &[Step::Field(field), Step::Field(0)], word);
        children.insert(g, (ptr, own));
    }
    let child_word = |site: Site| match site {
        Site::Callee(g) => children[&g].1,
        Site::Leaf(_) | Site::Transfer(_) => leaf_word,
    };
    let zero = b.konst(u64_, 0);
    let shadowed = slot_checks::shadowed_scalar_slots(old, &s.slot_at, &s.site_slots);
    let mut shadow_addrs: HashMap<usize, (AddressId, AddressId, Ty)> = HashMap::new();
    let mut slot_base = Vec::with_capacity(s.slot_at.len());
    for (k, off) in s.slot_at.iter().enumerate() {
        slot_base.push(match *off {
            Some(off) if shadowed[k] => {
                let PlaceTy::Value(ty) = old.slots[k] else {
                    unreachable!("only scalar value slots are shadowed")
                };
                b.n.slots.push(old.slots[k]);
                let local_slot = SlotId(b.n.slots.len() as u32 - 1);
                let local_addr = b.address(AddressBase::Slot(local_slot), &[], old.slots[k]);
                b.emit(Inst::Address {
                    address: local_addr,
                    fail: None,
                });
                let zero = b.konst(ty, 0);
                b.emit(Inst::Store {
                    address: local_addr,
                    value: zero,
                });
                let rec_ptr = b.at_place(pointees, row, rec, off, old.slots[k]);
                let rec_addr = b.address(AddressBase::Value(rec_ptr), &[], old.slots[k]);
                b.emit(Inst::Address {
                    address: rec_addr,
                    fail: None,
                });
                shadow_addrs.insert(k, (local_addr, rec_addr, ty));
                AddressBase::Slot(local_slot)
            }
            Some(off) => AddressBase::Value(b.at_place(pointees, row, rec, off, old.slots[k])),
            None => {
                b.n.slots.push(old.slots[k]);
                AddressBase::Slot(SlotId(b.n.slots.len() as u32 - 1))
            }
        });
    }
    let dest = s.dest.map(|(d, t, off, size)| {
        (
            d,
            t,
            b.at_place(pointees, row, rec, off, PlaceTy::Declared(t)),
            size,
        )
    });
    for info in &mut b.n.addresses[..old.addresses.len()] {
        match info.base {
            AddressBase::Slot(slot) => info.base = slot_base[slot.index()],
            AddressBase::Value(v) => {
                if let Some((d, _, home, _)) = dest
                    && d == v
                {
                    info.base = AddressBase::Value(home);
                }
            }
            AddressBase::Address(_) => {}
        }
    }
    let mut saved = BTreeMap::new();
    for (&address, &off) in &s.saved_addresses {
        let original = b.n.addresses[address.index()].clone();
        let saved_ptr_ty = intern_pt(pointees, Pointee::Place(original.ty));
        let p = b.at_place(pointees, row, rec, off, PlaceTy::Value(saved_ptr_ty));
        let cell = b.address(AddressBase::Value(p), &[], PlaceTy::Value(saved_ptr_ty));
        b.emit(Inst::Address {
            address: cell,
            fail: None,
        });
        let evaluated = AddressId(b.n.addresses.len() as u32);
        b.n.addresses.push(original);
        b.n.addresses[address.index()].base = AddressBase::Value(p);
        b.n.addresses[address.index()].steps = PoolRange::push(&mut b.n.pools.steps, [Step::Deref]);
        saved.insert(address, (evaluated, cell, saved_ptr_ty));
    }
    let dest_out = dest.map(|(d, t, home, _size)| {
        let to = b.address(AddressBase::Value(d), &[], PlaceTy::Declared(t));
        let from = b.address(AddressBase::Value(home), &[], PlaceTy::Declared(t));
        (to, from)
    });
    for &k in &s.prologue {
        let Inst::Pointer { address, .. } = old.insts[k] else {
            unreachable!("the prologue plan records indices of pointer instructions here")
        };
        for a in chain(old, address) {
            b.emit(Inst::Address {
                address: a,
                fail: None,
            });
        }
        b.emit(old.insts[k].clone());
    }
    let skip: BTreeSet<usize> = s.prologue.iter().copied().collect();
    let mut homes = Vec::with_capacity(s.demoted.len());
    for &v in &s.demoted {
        let ty = PlaceTy::Value(old.values[v.index()]);
        b.n.slots.push(ty);
        let slot = SlotId(b.n.slots.len() as u32 - 1);
        let home = b.address(AddressBase::Slot(slot), &[], ty);
        b.emit(Inst::Address {
            address: home,
            fail: None,
        });
        b.home.insert(v, home);
        homes.push(home);
    }
    let mut kept_at: HashMap<(usize, ValueId), AddressId> = HashMap::new();
    for (&k, values) in &s.kept {
        for &v in values {
            let ty = PlaceTy::Value(old.values[v.index()]);
            let p = b.at_place(pointees, row, rec, s.kept_at[&(k, v)], ty);
            let in_record = b.address(AddressBase::Value(p), &[], ty);
            b.emit(Inst::Address {
                address: in_record,
                fail: None,
            });
            kept_at.insert((k, v), in_record);
        }
    }
    let copy_kept = |b: &mut Build, k: usize, to_record: bool| {
        for &v in &s.kept[&k] {
            let (home, in_record) = (b.home[&v], kept_at[&(k, v)]);
            let (from, to) = if to_record {
                (home, in_record)
            } else {
                (in_record, home)
            };
            let x = b.value(old.values[v.index()]);
            b.emit(Inst::Read {
                result: x,
                address: from,
                mode: ReadMode::Bits,
            });
            b.emit(Inst::Store {
                address: to,
                value: x,
            });
        }
        for &slot_idx in s.site_slots.get(&k).into_iter().flatten() {
            if let Some(&(local_addr, rec_addr, ty)) = shadow_addrs.get(&slot_idx) {
                let (from, to) = if to_record {
                    (local_addr, rec_addr)
                } else {
                    (rec_addr, local_addr)
                };
                let x = b.value(ty);
                b.emit(Inst::Read {
                    result: x,
                    address: from,
                    mode: ReadMode::Bits,
                });
                b.emit(Inst::Store {
                    address: to,
                    value: x,
                });
            }
        }
    };
    let sites: Vec<(usize, Site)> = s.sites.iter().map(|(&k, &v)| (k, v)).collect();
    let site_const: Vec<ValueId> = (0..sites.len())
        .map(|i| b.konst(u64_, i as u64 + 1))
        .collect();
    let dummies: Vec<ValueId> = results_ty.iter().map(|&t| b.konst(t, 0)).collect();
    let own_word = b.value(u64_);
    b.emit(Inst::Read {
        result: own_word,
        address: own,
        mode: ReadMode::Bits,
    });
    let resume: Vec<BlockId> = sites.iter().map(|_| b.block()).collect();
    let check: Vec<BlockId> = sites.iter().map(|_| b.block()).collect();
    let park: Vec<BlockId> = sites.iter().map(|_| b.block()).collect();
    let post: Vec<BlockId> = sites.iter().map(|_| b.block()).collect();
    let mut arms = vec![];
    for (i, &r) in resume.iter().enumerate() {
        let edge = b.edge(r, vec![], true);
        arms.push(SwitchArm {
            value: i as u64 + 1,
            edge,
        });
    }
    let otherwise = b.edge(BlockId(nb as u32), vec![], false);
    let arms = PoolRange::push(&mut b.n.pools.arms, arms);
    b.close(
        BlockId(0),
        Terminator::Switch {
            value: own_word,
            arms,
            otherwise,
        },
        None,
    );
    let site_call = |b: &mut Build,
                     call: &CallSite,
                     site: Site,
                     results: Vec<ValueId>,
                     fresh: &HashMap<AddressId, AddressId>|
     -> CallId {
        let old_args: Vec<Arg> = call.args.get(&old.pools.args).unwrap_or_default().to_vec();
        let mut args: Vec<Arg> = old_args
            .iter()
            .map(|a| match *a {
                Arg::Value(v) => Arg::Value(b.get(v)),
                Arg::Address(a) => Arg::Address(*fresh.get(&a).unwrap_or(&a)),
            })
            .collect();
        let (callee, signature) = match site {
            Site::Leaf(op) => {
                args.insert(0, Arg::Value(child_u64));
                (Callee::Runtime(op), (calls.returnable)(op, call.signature))
            }
            Site::Callee(g) => {
                args.push(Arg::Value(children[&g].0));
                let (v, sig) = (calls.variant)(g);
                (Callee::Direct(v), sig)
            }
            Site::Transfer(_) => unreachable!("a transfer site makes its own calls"),
        };
        let args = PoolRange::push(&mut b.n.pools.args, args);
        let results = PoolRange::push(&mut b.n.pools.values, results);
        b.n.calls.push(CallSite {
            callee,
            signature,
            args,
            results,
            fail: call.fail.map(map),
            cold: call.cold,
        });
        CallId(b.n.calls.len() as u32 - 1)
    };
    let fresh_params = |b: &mut Build, bi: usize| -> PoolRange<ValueId> {
        let ps = params(old, bi).to_vec();
        PoolRange::push(&mut b.n.pools.values, ps)
    };
    let mut ends = Vec::with_capacity(nb);
    for bi in 0..nb {
        let id = map(BlockId(bi as u32));
        if bi != 0 {
            b.n.blocks[id.index()].params = fresh_params(&mut b, bi);
        }
        b.local.clear();
        let mut current = id;
        for &p in params(old, bi) {
            b.defined(p);
        }
        if bi == 0 {
            b.local.clear();
        }
        let range = old.blocks[bi].insts;
        let first = range.start as usize;
        for (j, inst) in range.get(&old.insts).unwrap_or_default().iter().enumerate() {
            let k = first + j;
            let anchor = old.inst_anchors.get(k).copied().flatten();
            if hoisted(inst).is_some() || skip.contains(&k) {
                continue;
            }
            if let Inst::StorageLive { slot } | Inst::StorageDead { slot } = *inst {
                if !shadowed[slot.index()]
                    && let AddressBase::Slot(slot) = slot_base[slot.index()]
                {
                    b.cur.push((
                        match *inst {
                            Inst::StorageLive { .. } => Inst::StorageLive { slot },
                            _ => Inst::StorageDead { slot },
                        },
                        anchor,
                    ));
                }
                continue;
            }
            if let Some(&site) = s.sites.get(&k) {
                let Inst::Call { call } = *inst else {
                    unreachable!("returnable sites index calls in the original body")
                };
                let i = sites.iter().position(|(x, _)| *x == k).unwrap();
                let old_call = &old.calls[call.index()];
                let results: Vec<ValueId> = old_call
                    .results
                    .get(&old.pools.values)
                    .unwrap_or_default()
                    .to_vec();
                if let Site::Transfer(g) = site {
                    let (target, op, signature, fn_ty, dead) = (calls.transfer)(g);
                    let old_args = old_call.args.get(&old.pools.args).unwrap_or_default();
                    let Some(&Arg::Address(job)) = old_args.get(1) else {
                        unreachable!("a transfer target takes one job")
                    };
                    let code = b.value(fn_ty);
                    b.emit(Inst::FunctionRef {
                        result: code,
                        function: target,
                    });
                    let dead = b.konst(Ty::Scalar(Scalar::U8), u64::from(dead));
                    let moved = b.value(Ty::Scalar(Scalar::Bool));
                    let args = PoolRange::push(
                        &mut b.n.pools.args,
                        [Arg::Address(job), Arg::Value(code), Arg::Value(dead)],
                    );
                    let out = PoolRange::push(&mut b.n.pools.values, [moved]);
                    b.n.calls.push(CallSite {
                        callee: Callee::Runtime(op),
                        signature,
                        args,
                        results: out,
                        fail: None,
                        cold: false,
                    });
                    let c = CallId(b.n.calls.len() as u32 - 1);
                    b.cur.push((Inst::Call { call: c }, anchor));
                    let gone = b.block();
                    let kept = b.block();
                    let yes = b.edge(gone, vec![], false);
                    let no = b.edge(kept, vec![], true);
                    b.close(
                        current,
                        Terminator::Branch {
                            condition: moved,
                            yes,
                            no,
                        },
                        None,
                    );
                    b.local.clear();
                    b.return_to_dispatcher(gone, own, site_const[i], &dummies);
                    b.local.clear();
                    let args: Vec<Arg> = old_args
                        .iter()
                        .map(|a| match *a {
                            Arg::Value(v) => Arg::Value(b.get(v)),
                            Arg::Address(a) => Arg::Address(a),
                        })
                        .collect();
                    let args = PoolRange::push(&mut b.n.pools.args, args);
                    let out = PoolRange::push(&mut b.n.pools.values, results.clone());
                    b.n.calls.push(CallSite {
                        callee: Callee::Direct(g),
                        signature: old_call.signature,
                        args,
                        results: out,
                        fail: old_call.fail.map(map),
                        cold: old_call.cold,
                    });
                    let c = CallId(b.n.calls.len() as u32 - 1);
                    b.cur.push((Inst::Call { call: c }, anchor));
                    for &r in &results {
                        b.defined(r);
                    }
                    let e = b.edge(post[i], vec![], false);
                    b.close(kept, Terminator::Jump(e), None);
                    for x in [resume[i], check[i], park[i]] {
                        b.close(x, Terminator::Unreachable, None);
                    }
                    current = post[i];
                    continue;
                }
                // A fresh call starts with a clear word: the callee reads a
                // nonzero word as its own resume, and the child area may still
                // hold what an earlier sibling call kept there.
                b.emit(Inst::Store {
                    address: child_word(site),
                    value: zero,
                });
                let c = site_call(&mut b, old_call, site, results.clone(), &HashMap::new());
                b.cur.push((Inst::Call { call: c }, anchor));
                for &r in &results {
                    b.defined(r);
                }
                let e = b.edge(check[i], vec![], false);
                b.close(current, Terminator::Jump(e), None);
                b.local.clear();
                b.emit(Inst::Store {
                    address: own,
                    value: zero,
                });
                copy_kept(&mut b, k, false);
                for &a in &s.reevaluated[&k] {
                    let fail = old.insts.iter().find_map(|x| match *x {
                        Inst::Address { address, fail } if address == a => Some(fail),
                        _ => None,
                    });
                    b.emit(Inst::Address {
                        address: a,
                        fail: if saved.contains_key(&a) {
                            None
                        } else {
                            fail.flatten().map(map)
                        },
                    });
                }
                let mut fresh = HashMap::new();
                for &a in &s.cloned[&k] {
                    let mut info = old.addresses[a.index()].clone();
                    info.base = match info.base {
                        AddressBase::Slot(slot) => slot_base[slot.index()],
                        AddressBase::Value(v) => AddressBase::Value(match dest {
                            Some((d, _, home, _)) if d == v => home,
                            _ => b.get(v),
                        }),
                        AddressBase::Address(x) => {
                            AddressBase::Address(*fresh.get(&x).unwrap_or(&x))
                        }
                    };
                    let steps: Vec<Step> = info
                        .steps
                        .get(&old.pools.steps)
                        .unwrap_or_default()
                        .iter()
                        .map(|s| match *s {
                            Step::Index(x) => Step::Index(b.get(x)),
                            Step::Element(x) => Step::Element(b.get(x)),
                            Step::Byte(x) => Step::Byte(b.get(x)),
                            other => other,
                        })
                        .collect();
                    let copy = b.address(info.base, &steps, info.ty);
                    let fail = old.insts.iter().find_map(|x| match *x {
                        Inst::Address { address, fail } if address == a => Some(fail),
                        _ => None,
                    });
                    b.emit(Inst::Address {
                        address: copy,
                        fail: fail.flatten().map(map),
                    });
                    fresh.insert(a, copy);
                }
                let again: Vec<ValueId> = results
                    .iter()
                    .map(|r| b.value(old.values[r.index()]))
                    .collect();
                let c = site_call(&mut b, old_call, site, again.clone(), &fresh);
                b.cur.push((Inst::Call { call: c }, anchor));
                for (r, x) in results.iter().zip(&again) {
                    if let Some(&home) = b.home.get(r) {
                        b.emit(Inst::Store {
                            address: home,
                            value: *x,
                        });
                    }
                }
                let e = b.edge(check[i], vec![], false);
                b.close(resume[i], Terminator::Jump(e), None);
                b.local.clear();
                let w = b.value(u64_);
                b.emit(Inst::Read {
                    result: w,
                    address: child_word(site),
                    mode: ReadMode::Bits,
                });
                let parked = b.value(Ty::Scalar(Scalar::Bool));
                b.emit(Inst::Compare {
                    result: parked,
                    op: CompareOp::Ne,
                    left: w,
                    right: zero,
                });
                let yes = b.edge(park[i], vec![], true);
                let no = b.edge(post[i], vec![], false);
                b.close(
                    check[i],
                    Terminator::Branch {
                        condition: parked,
                        yes,
                        no,
                    },
                    None,
                );
                copy_kept(&mut b, k, true);
                b.return_to_dispatcher(park[i], own, site_const[i], &dummies);
                current = post[i];
                continue;
            }
            if let Inst::Address { address, .. } = *inst {
                let (values, _) = address_values(old, address);
                if values.iter().any(|v| b.home.contains_key(v)) {
                    let mut info = old.addresses[address.index()].clone();
                    if let AddressBase::Slot(slot) = info.base {
                        info.base = slot_base[slot.index()];
                    }
                    if let AddressBase::Value(v) = info.base {
                        let v = match dest {
                            Some((d, _, home, _)) if d == v => home,
                            _ => b.get(v),
                        };
                        info.base = AddressBase::Value(v);
                    }
                    let steps: Vec<Step> = info
                        .steps
                        .get(&old.pools.steps)
                        .unwrap_or_default()
                        .iter()
                        .map(|s| match *s {
                            Step::Index(x) => Step::Index(b.get(x)),
                            Step::Element(x) => Step::Element(b.get(x)),
                            Step::Byte(x) => Step::Byte(b.get(x)),
                            other => other,
                        })
                        .collect();
                    info.steps = PoolRange::push(&mut b.n.pools.steps, steps);
                    let evaluated = saved.get(&address).map_or(address, |&(a, _, _)| a);
                    b.n.addresses[evaluated.index()] = info;
                }
            }
            if let Inst::Address { address, fail } = *inst
                && let Some(&(evaluated, cell, saved_ptr_ty)) = saved.get(&address)
            {
                b.cur.push((
                    Inst::Address {
                        address: evaluated,
                        fail: fail.map(map),
                    },
                    anchor,
                ));
                let value = b.value(saved_ptr_ty);
                b.emit(Inst::Pointer {
                    result: value,
                    address: evaluated,
                });
                b.emit(Inst::Store {
                    address: cell,
                    value,
                });
                b.emit(Inst::Address {
                    address,
                    fail: None,
                });
                continue;
            }
            let mut new = if let Inst::Call { call } = *inst {
                let old_call = &old.calls[call.index()];
                let callee = match old_call.callee {
                    Callee::Indirect(v) => Callee::Indirect(b.get(v)),
                    Callee::PackExport(v) => Callee::PackExport(b.get(v)),
                    c => c,
                };
                let args: Vec<Arg> = old_call
                    .args
                    .get(&old.pools.args)
                    .unwrap_or_default()
                    .iter()
                    .map(|a| match *a {
                        Arg::Value(v) => Arg::Value(b.get(v)),
                        Arg::Address(a) => Arg::Address(a),
                    })
                    .collect();
                let args = PoolRange::push(&mut b.n.pools.args, args);
                let results = PoolRange::push(
                    &mut b.n.pools.values,
                    old_call
                        .results
                        .get(&old.pools.values)
                        .unwrap_or_default()
                        .iter()
                        .copied(),
                );
                b.n.calls.push(CallSite {
                    callee,
                    signature: old_call.signature,
                    args,
                    results,
                    fail: old_call.fail.map(map),
                    cold: old_call.cold,
                });
                Inst::Call {
                    call: CallId(b.n.calls.len() as u32 - 1),
                }
            } else {
                map_uses(inst, &mut |v| b.get(v))
            };
            map_fail(&mut new, map);
            b.cur.push((new, anchor));
            let (_, defs) = operands(old, inst);
            for d in defs {
                if d < old.values.len() {
                    b.defined(ValueId(d as u32));
                }
            }
        }
        let edge = |b: &mut Build, e: EdgeId| -> EdgeId {
            let old_edge = &old.edges[e.index()];
            let args: Vec<ValueId> = old_edge
                .args
                .get(&old.pools.values)
                .unwrap_or_default()
                .iter()
                .map(|&v| b.get(v))
                .collect();
            b.edge(map(old_edge.target), args, old_edge.cold)
        };
        let terminator = match &old.terminators[bi] {
            Terminator::Jump(e) => Terminator::Jump(edge(&mut b, *e)),
            Terminator::Branch { condition, yes, no } => {
                let condition = b.get(*condition);
                let yes = edge(&mut b, *yes);
                let no = edge(&mut b, *no);
                Terminator::Branch { condition, yes, no }
            }
            Terminator::Switch {
                value,
                arms,
                otherwise,
            } => {
                let value = b.get(*value);
                let old_arms = arms.get(&old.pools.arms).unwrap_or_default().to_vec();
                let mut new_arms = vec![];
                for arm in old_arms {
                    new_arms.push(SwitchArm {
                        value: arm.value,
                        edge: edge(&mut b, arm.edge),
                    });
                }
                let otherwise = edge(&mut b, *otherwise);
                Terminator::Switch {
                    value,
                    arms: PoolRange::push(&mut b.n.pools.arms, new_arms),
                    otherwise,
                }
            }
            Terminator::Return(r) => {
                if let Some((to, from)) = dest_out {
                    b.emit(Inst::Address {
                        address: to,
                        fail: None,
                    });
                    b.emit(Inst::Address {
                        address: from,
                        fail: None,
                    });
                    b.emit(Inst::Copy {
                        to,
                        from,
                        len: CopyLen::Whole,
                        transfer: Transfer::Move,
                    });
                }
                let values: Vec<ValueId> = r
                    .get(&old.pools.values)
                    .unwrap_or_default()
                    .to_vec()
                    .into_iter()
                    .map(|v| b.get(v))
                    .collect();
                Terminator::Return(PoolRange::push(&mut b.n.pools.values, values))
            }
            Terminator::Raise { cause, cleanup } => {
                let cause = match *cause {
                    RaiseCause::Capacity {
                        requested,
                        available,
                    } => RaiseCause::Capacity {
                        requested: b.get(requested),
                        available: b.get(available),
                    },
                    other => other,
                };
                Terminator::Raise {
                    cause,
                    cleanup: cleanup.map(map),
                }
            }
            t @ (Terminator::Propagate | Terminator::Unreachable) => t.clone(),
        };
        b.close(current, terminator, old.blocks[bi].anchor);
        b.n.blocks[current.index()].decision = old.blocks[bi].decision;
        ends.push(current);
    }
    let mut body = b.finish();
    reuse::reuse_demoted_values(pointees, &mut body, &homes);
    (body, ends)
}
