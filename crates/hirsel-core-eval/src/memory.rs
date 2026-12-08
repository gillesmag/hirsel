use super::*;

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn with_host(
        m: &'m Module,
        recipes: std::borrow::Cow<'m, [RecipeRow]>,
        limit: u64,
        input: &Core<'_>,
        host: H,
    ) -> Self {
        let maps = MapKeys {
            #[cfg(feature = "map-observation")]
            observed: input.observe_maps.then(MapObservation::default),
            ..MapKeys::new(input.map_hash_key.unwrap_or_else(map::fresh_key))
        };
        Self {
            step_book: step_accounts::StepBook::default(),
            m,
            show_programs: show_programs(m, &recipes),
            recipes,
            mem: Blocks::default(),
            peak_reserved: 0,
            root: Some(Limit::new(limit, None, 0)),
            regions: Vec::new(),
            causes: HashMap::new(),
            arrays: Vec::new(),
            array_steps: Vec::new(),
            trace: Some(Vec::new()),
            dests: 0,
            glue: Vec::new(),
            admissions: 0,
            instructions: input.instructions,
            wall_deadline: input.wall_deadline,
            owed: 0,
            steps: 0,
            step_floor: 0,
            observe_steps: input.meter.is_some(),
            step_injection: input.meter.and_then(|meter| meter.allowance),
            step_refusal: None,
            root_heads: None,
            injection: input.injection,
            frozen: Vec::new(),
            loans: 0,
            facts: input.checks.then(|| Arc::new(roles::Facts::new(m))),
            roles: vec![None; m.functions.len()],
            footprints: Vec::new(),
            role_checks: 0,
            copy_size: input.copy_size,
            copies: 0,
            calls: input.count_calls.then(BTreeMap::new),
            inherits: m
                .functions
                .iter()
                .map(|f| hirsel_core_ir::source::inherits_site(&m.instances[f.instance.index()]))
                .collect(),
            sites: if input.sites.is_empty() {
                hirsel_core_ir::source::module_sites(m).into()
            } else {
                input.sites.into()
            },
            scrambled: (input.nans == Nans::Scrambled).then_some(0),
            descriptors: vec![0; m.functions.len()],
            maps,
            checks: input.checks,
            activations: input.activations,
            results: Vec::new(),
            field_steps: m.types.iter().map(|_| std::cell::OnceCell::new()).collect(),
            null_guards: m
                .functions
                .iter()
                .map(|_| std::cell::OnceCell::new())
                .collect(),
            words: Vec::new(),
            spare: Vec::new(),
            places: Vec::new(),
            host,
        }
    }

    /// Place the module's statics, each a fixed block.
    pub(super) fn install_statics(&mut self) {
        for s in &self.m.statics {
            let (_, bytes) = s.native(&self.m.types, &self.recipes);
            let p = self.block(bytes.len() as u64, None, 0, None);
            self.mem[split(p).0].bytes.copy_from_slice(&bytes);
            self.mem[split(p).0].fixed = true;
        }
    }

    /// The root task, its primary obligation cell prepaid by `primary_charge`.
    pub(super) fn root_task(&self, primary_charge: u64) -> Task {
        let root = self.root().clone();
        Task {
            frame_bytes: 0,
            stack_released: false,
            step_bounds: Vec::new(),
            slice_steps: 0,
            limits: vec![root.clone()],
            chain: Vec::new(),
            cells: Vec::new(),
            obligations: vec![Some(Cell {
                limit: root,
                amount: primary_charge,
                resource: false,
            })],
            reserved: Vec::new(),
            at: Vec::new(),
            k: 0,
            shield: 0,
        }
    }

    /// The root call's destination for `f`, if its result is an aggregate: a
    /// block of the result's size, or of `given`'s with its bytes.
    pub(super) fn destination(&mut self, f: FuncId, given: Option<&[u8]>) -> Option<u64> {
        let signature = &self.m.signatures[self.m.functions[f.index()].signature.index()];
        signature.dest.map(|ty| {
            let size = given.map_or_else(|| self.held(TypeRef(ty.0)), |bytes| bytes.len() as u64);
            let p = self.block(size, None, 0, None);
            if let Some(bytes) = given {
                self.mem[split(p).0].bytes.copy_from_slice(bytes);
            }
            p
        })
    }
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    /// Rc and Arc counts differ only in whether their operations are events,
    /// what the evaluator checks is that every operation names its node's kind.
    pub(super) fn kind(&self, p: u64, kind: Counted) {
        let made = self.mem[split(p).0].counted;
        assert_eq!(
            made,
            Some(kind),
            "a counted operation names another kind than its alloc"
        );
    }
    pub(super) fn block(
        &mut self,
        size: u64,
        limit: Option<Limit>,
        charge: u64,
        res: Option<Res>,
    ) -> u64 {
        // An admitted block the host cannot provide is a run stop, as for
        // `hirsel_core_alloc_admitted`, never `Capacity`: a refusal is the limit's
        // (give the run `limit N`).
        assert!(
            size <= HOST_BYTES,
            "host out of memory: a block of {size} bytes was admitted (a run stop, not Capacity)"
        );
        let bytes = match self.spare.pop() {
            Some(mut bytes) => {
                bytes.clear();
                bytes.resize(size as usize, 0);
                bytes
            }
            None => vec![0; size as usize],
        };
        self.block_with_bytes(bytes, limit, charge, res)
    }
    pub(super) fn get(&self, p: u64, n: usize) -> &[u8] {
        let (b, o) = split(p);
        assert!(self.mem[b].live, "use of a freed block");
        &self.mem[b].bytes[o..o + n]
    }
    pub(super) fn load(&self, p: u64, n: usize) -> u64 {
        let bytes = self.get(p, n);
        if n == 8 {
            return u64::from_le_bytes(bytes.try_into().unwrap());
        }
        let mut x = [0u8; 8];
        x[..n].copy_from_slice(bytes);
        u64::from_le_bytes(x)
    }
    pub(super) fn put(&mut self, p: u64, bytes: &[u8]) {
        let (b, o) = self.check_write(p, bytes.len());
        self.mem[b].bytes[o..o + bytes.len()].copy_from_slice(bytes);
    }
    pub(super) fn check_write(&self, p: u64, len: usize) -> (usize, usize) {
        let (b, o) = split(p);
        let blk = &self.mem[b];
        assert!(blk.live, "use of a freed block");
        assert!(!blk.fixed, "a store into static data");
        if let Some(&(_, at, n)) = self
            .frozen
            .iter()
            .find(|&&(fb, fo, fn_)| fb == b && o < fo + fn_ && fo < o + len)
        {
            panic!(
                "a write of +{o}..+{} into a lent view or take place +{at}..+{} while its call runs",
                o + len,
                at + n
            );
        }
        (b, o)
    }
    pub(super) fn store(&mut self, p: u64, n: usize, v: u64) {
        if !matches!(n, 1 | 2 | 4 | 8) {
            return self.put(p, &v.to_le_bytes()[..n]);
        }
        let (b, o) = self.check_write(p, n);
        let bytes = &mut self.mem[b].bytes[o..o + n];
        match n {
            8 => bytes.copy_from_slice(&v.to_le_bytes()),
            4 => bytes.copy_from_slice(&(v as u32).to_le_bytes()),
            2 => bytes.copy_from_slice(&(v as u16).to_le_bytes()),
            _ => bytes[0] = v as u8,
        }
    }
    /// A producer's read of `n` bytes at `p` (`read`, or `copy` from `p`) must not
    /// touch a slot marked empty. Marked slots do not overlap, so walking back from
    /// the read's end stops at the first slot that ends at or before its start.
    pub(super) fn read_marked(&self, p: u64, n: usize) {
        let (b, o) = split(p);
        let marks = &self.mem[b].marks;
        if marks.is_empty() {
            return;
        }
        for (&at, &(live, size)) in marks.range(..o + n).rev() {
            if at + size <= o {
                break;
            }
            assert!(
                live,
                "read of the empty slot at +{at}: a slot kernel read a slot it took"
            );
        }
    }
    /// A typed read of `n <= 8` bytes at `p`: `read_marked`, then `load`.
    pub(super) fn read_scalar(&self, p: u64, n: usize) -> u64 {
        let (b, o) = split(p);
        let blk = &self.mem[b];
        if !blk.marks.is_empty() {
            self.read_marked(p, n);
        }
        assert!(blk.live, "use of a freed block");
        let bytes = &blk.bytes[o..o + n];
        match n {
            8 => u64::from_le_bytes(bytes.try_into().unwrap()),
            4 => u64::from(u32::from_le_bytes(bytes.try_into().unwrap())),
            2 => u64::from(u16::from_le_bytes(bytes.try_into().unwrap())),
            1 => u64::from(bytes[0]),
            _ => {
                let mut x = [0u8; 8];
                x[..n].copy_from_slice(bytes);
                u64::from_le_bytes(x)
            }
        }
    }
    /// `mark`: a put (`live`) needs a slot not marked live, a take (`empty`) one not
    /// marked empty. An unmarked slot may be either (storage a `List` handed over).
    /// A zero-size slot has no storage to tell it from its neighbours, so it is not
    /// shadowed.
    pub(super) fn mark(&mut self, p: u64, live: bool, size: usize) {
        if size == 0 {
            return;
        }
        let (b, o) = split(p);
        assert!(self.mem[b].live, "mark of a freed block");
        let was = self.mem[b].marks.insert(o, (live, size)).map(|m| m.0);
        match (was, live) {
            (Some(true), true) => panic!("put over the live slot at +{o}"),
            (Some(false), false) => panic!("take of the empty slot at +{o}"),
            _ => {}
        }
    }
    /// The slot at `p` leaves the shadow in the state the kernel claims; a slot never
    /// marked may be either, so it passes.
    pub(super) fn unmark(&mut self, p: u64, live: bool, size: usize) {
        if size == 0 {
            return;
        }
        let (b, o) = split(p);
        assert!(self.mem[b].live, "unmark of a freed block");
        match (self.mem[b].marks.remove(&o).map(|m| m.0), live) {
            (Some(false), true) => {
                panic!("unmark live of the empty slot at +{o}: a hole handed back as a value")
            }
            (Some(true), false) => {
                panic!("unmark empty of the live slot at +{o}: a value left behind")
            }
            _ => {}
        }
    }
    /// A `drop` of a value, or cleanup of a `List` element, at a marked slot is a
    /// take: the slot must be marked live, and is then marked empty. Cleanup that
    /// reaches a slot a kernel emptied is the bug this catches.
    pub(super) fn drop_marked(&mut self, p: u64, size: usize) {
        if size == 0 {
            return;
        }
        let (b, o) = split(p);
        if let Some(m) = self.mem[b].marks.get_mut(&o) {
            assert!(
                m.0,
                "drop of the empty slot at +{o}: cleanup reached a slot a kernel took"
            );
            m.0 = false;
        }
    }
    /// The block an owning edge cleans: its native prefix was fixed by the class its
    /// `alloc` named, and cleanup through the edge reads the edge's class, so the two
    /// must agree (crate docs, "Cleanup classes").
    pub(super) fn edge(&self, p: u64, edge: &FieldTy, what: &str) {
        if let Some(made) = self.mem[split(p).0].class {
            let cleaned = cleanup_class(&self.m.types, &self.recipes, edge);
            assert!(
                made == cleaned,
                "{what} was allocated as {made:?} storage, but its edge ({edge:?}) cleans \
                 {cleaned:?} storage: the block's prefix does not fit its cleanup"
            );
        }
    }
    /// Cleanup glue's free: native glue refunds the charge it computes from the
    /// recipe, not the one the block was admitted with, so a block allocated with
    /// another charge (or, given `size`, another native size) than the recipe's is a
    /// fault here, where the evaluator would otherwise refund what was admitted and
    /// hide the difference.
    pub(super) fn free_as(&mut self, p: u64, charge: Option<u64>, size: Option<u64>, what: &str) {
        let blk = &self.mem[split(p).0];
        assert!(blk.live, "free of a non-block");
        let charge = charge.expect("a cleanup charge in range");
        assert_eq!(
            blk.charge, charge,
            "cleanup of {what} refunds {charge}, but its block was charged {}: \
             the allocation and the recipe disagree",
            blk.charge
        );
        if let Some(size) = size {
            assert_eq!(
                blk.lent_size.unwrap_or(blk.bytes.len() as u64),
                size,
                "cleanup of {what} frees a block of the recipe's {size} bytes, but it was \
                 allocated with {}",
                blk.bytes.len()
            );
        }
        self.free(p);
    }
    /// Free a block and refund its charge, less a settled grant and a used cause
    /// cell, which left with the finalizer's hand-over and with the chain.
    pub(super) fn free(&mut self, p: u64) {
        let (b, o) = split(p);
        assert!(o == 0 && self.mem[b].live, "free of a non-block");
        assert!(
            !self.frozen.iter().any(|f| f.0 == b),
            "free of a block holding a lent view or take place while its call runs"
        );
        assert!(!self.mem[b].fixed, "a free of static data");
        if let Some((at, _)) = self.mem[b].marks.iter().find(|(_, m)| m.0) {
            panic!("free of a block whose slot at +{at} is live: a slot kernel left a value in it");
        }
        if self.mem[b].lent_size.take().is_some() {
            let slot = &mut self.mem[b];
            let charge = std::mem::take(&mut slot.charge);
            let payer = slot.limit.take().expect("a lent frame allocation's payer");
            slot.class = None;
            slot.marks.clear();
            self.refund(payer, charge);
            return;
        }
        let blk = self.mem.remove(b);
        let mut n = blk.charge;
        if let Some(r) = &blk.res {
            if !r.settled {
                let payer = blk.limit.as_ref().expect("a resource payer");
                let grant = Limit::new(r.grant, Some(payer.clone()), self.host.current());
                self.end_limit(grant, None);
            }
            n -= r.grant;
            n -= if r.cell_used { charge::CAUSE_CELL } else { 0 };
        }
        if let Some(l) = blk.limit {
            self.refund(l, n);
        }
    }

    // ---- limits
    pub(super) fn root(&self) -> &Limit {
        self.root.as_ref().unwrap()
    }

    /// Admit `n` against `l`, or Err(the room left). A successful admission reports
    /// no room: `available` is 0 then.
    pub(super) fn admit(&mut self, l: &Limit, n: u64) -> Result<(), u64> {
        let mut state = l.0.state.lock().unwrap();
        let room = state.cap - state.used;
        self.admissions += 1;
        let refused = self
            .injection
            .is_some_and(|(nth, later)| self.admissions == nth || (later && self.admissions > nth));
        if n <= room && !refused {
            state.used += n;
            drop(state);
            self.peak_reserved = self.peak_reserved.max(self.root().used());
            Ok(())
        } else {
            drop(state);
            self.event(CAPACITY, n, room);
            Err(room)
        }
    }
    /// An `alloc` or `grow` admission of `n`, refused outright when its exact
    /// charge overflowed: Err(the room left).
    pub(super) fn admit_charge(&mut self, l: &Limit, n: u64, overflowed: bool) -> Result<(), u64> {
        if overflowed {
            self.admissions += 1;
            let room = l.room();
            self.event(CAPACITY, u64::MAX, room);
            return Err(room);
        }
        self.admit(l, n)
    }
    pub(super) fn guest_admission(
        &mut self,
        limit: &Limit,
        bytes: u64,
        overflow: bool,
    ) -> X<Result<(), u64>> {
        self.host.admit_operation(PureOperation::Bytes(bytes))?;
        let result = self.admit_charge(limit, bytes, overflow);
        if result.is_err() {
            H::refused(self, limit)?;
        }
        Ok(result)
    }

    /// MEM-20: a refund to a limit the running task owns applies at once; one to
    /// another task's limit waits for that task's next event, so its admissions see
    /// exactly the refunds the event order puts before their task's latest event.
    pub(super) fn refund(&mut self, l: Limit, n: u64) {
        let l = l.find();
        if !H::defer_refund(self, &l, n) {
            l.subtract(n);
        }
    }
    /// Apply the running task's pending refunds (native `drain_refunds`).
    pub(super) fn drain_refunds(&mut self) {
        H::drain_refunds(self);
    }
    pub(super) fn event(&mut self, kind: u8, object: u64, value: u64) {
        H::event(self, kind, object, value);
    }
    /// MEM-20: the old owner folds before handing the limit to its parent.
    /// The recipient sees the unused reservation only upon its next event.
    pub(super) fn end_limit(&mut self, l: Limit, creator: Option<usize>) {
        H::withdraw_cells(self, &l);
        let current = self.host.current();
        let parent =
            l.0.state
                .lock()
                .unwrap()
                .parent
                .as_ref()
                .expect("not the root")
                .find();
        if parent.0.owner != current || creator.is_some_and(|creator| creator != current) {
            H::hand_over(self, &l, &parent);
        } else {
            parent.subtract(l.room());
        }
        let mut state = l.0.state.lock().unwrap();
        state.parent = Some(parent);
        state.ended = true;
    }

    // ---- types
    pub(super) fn shape(&self, t: TypeRef) -> &Shape {
        &self.m.types[t.index()]
    }
    /// The case of the variant of type `ty` at `base`.
    pub(super) fn case_at(&self, base: u64, ty: TypeRef) -> u32 {
        let tag = self.fixed(ty).tag.expect("a variant");
        hirsel_core_layout::case_of(&tag, self.load(base + tag.offset, tag.width as usize))
    }
    pub(super) fn fixed(&self, t: TypeRef) -> &hirsel_core_layout::Fixed {
        match &self.recipes[t.index()].layout {
            Layout::Fixed(f) => f,
            Layout::Compact(_) => panic!("compact values are not modelled"),
        }
    }
    pub(super) fn is_resource(&self, t: TypeRef) -> bool {
        self.shape(t).repr == Repr::Resource
    }
    /// A value of `t` is held as a pointer to its block: a resource, or a stable
    /// value, which never moves once published (MEM-5).
    fn by_block(&self, t: TypeRef) -> bool {
        matches!(self.shape(t).repr, Repr::Resource | Repr::Region)
    }
    /// Bytes a holder spends on a value of `t`: a resource or region value is a
    /// pointer to its block.
    pub(super) fn held(&self, t: TypeRef) -> u64 {
        if self.by_block(t) {
            8
        } else {
            self.fixed(t).size
        }
    }
    pub(super) fn logical(&self, t: TypeRef) -> u64 {
        if self.is_resource(t) {
            8
        } else if self.by_block(t) {
            16
        } else {
            self.recipes[t.index()].logical_size.expect("fixed")
        }
    }
    pub(super) fn at_of(&self, t: TypeRef) -> At {
        if self.by_block(t) {
            At::Ptr(t)
        } else {
            At::Decl(t)
        }
    }
    pub(super) fn at_place(&self, p: PlaceTy) -> At {
        match p {
            PlaceTy::Declared(t) => self.at_of(TypeRef(t.0)),
            PlaceTy::Value(Ty::Ptr(pt)) => At::PtrVal(pt),
            PlaceTy::Value(_) => At::Other,
        }
    }
    pub(super) fn at_pointee(&self, pt: PtId) -> At {
        match &self.m.pointees[pt.index()] {
            Pointee::Place(p) => self.at_place(*p),
            Pointee::Node(FieldTy::Inline(t)) => At::Decl(*t),
            Pointee::Node(FieldTy::Box(t)) => self.at_of(*t),
            Pointee::Node(FieldTy::Rc(t) | FieldTy::Arc(t) | FieldTy::Shared(t)) => At::Node(*t),
            Pointee::Env(t) => At::Env(TypeRef(t.0)),
            Pointee::Static(d) => match &self.m.statics[d.index()] {
                Static::Aggregate { ty, .. } => self.at_of(TypeRef(ty.0)),
                Static::Computed {
                    ty: FieldTy::Inline(t),
                    ..
                } => self.at_of(*t),
                _ => At::Other,
            },
            _ => At::Other,
        }
    }
    /// What a place of field type `f` holds, for the steps that follow it.
    pub(super) fn at_field(&self, f: &FieldTy) -> At {
        match f.projection_type(&self.m.types) {
            FieldTy::Inline(x) => self.at_of(*x),
            FieldTy::Box(x) => At::Box(*x),
            FieldTy::Rc(x) | FieldTy::Arc(x) | FieldTy::Shared(x) => At::Counted(*x),
            FieldTy::Ptr(pt) => At::PtrVal(*pt),
            FieldTy::Array(e, n) => At::Array(
                self.arrays
                    .iter()
                    .position(|(x, k)| x == &**e && k == n)
                    .expect("collected"),
            ),
            FieldTy::Seq(e) => At::Seq(field_size(&self.m.types, &self.recipes, e).2),
            _ => At::Other,
        }
    }
    pub(super) fn unwrap_seq(&self, mut at: At) -> Option<Option<u64>> {
        for _ in 0..=self.m.types.len() {
            match at {
                At::Seq(size) => return Some(Some(size)),
                At::Other => return Some(None),
                At::Decl(t) => {
                    let shape = self.shape(t);
                    if matches!(shape.repr, Repr::Own | Repr::Scoped)
                        && let Shaped::Record(fields) = &shape.body
                        && fields.len() == 1
                    {
                        at = self.at_field(&fields[0].ty);
                        continue;
                    }
                    return None;
                }
                _ => return None,
            }
        }
        None
    }
    /// FORM #113: an own `List` or `String` carrier reached through a typed word
    /// holds `len <= capacity <= charge::seq_len_bound(size)` for its element's
    /// logical size (SEM-4, MEM-24), which LLVM is told.
    /// Checked after every typed read and every typed len store; a capacity store
    /// checks its bound alone, since a carrier being built stores capacity first
    /// and its len word is not yet written.
    pub(super) fn check_carrier(&self, carrier: u64, size: u64, stored: Option<SeqWord>) {
        let Some(bound) = hirsel_core_layout::charge::seq_len_bound(size) else {
            return;
        };
        let (len, cap) = (self.load(carrier + 8, 8), self.load(carrier + 16, 8));
        if cap == 0 || hirsel_core_layout::is_string_literal_capacity(cap) {
            if !matches!(stored, Some(SeqWord::Data | SeqWord::Cap)) {
                assert!(
                    len <= bound,
                    "FORM #113: a size-{size} static carrier holds len {len}, bound {bound}"
                );
            }
            return;
        }
        match stored {
            Some(SeqWord::Data) => {}
            Some(SeqWord::Cap) => assert!(
                cap <= bound,
                "FORM #113: a size-{size} carrier's capacity {cap} is above its bound {bound}"
            ),
            Some(SeqWord::Len) | None => assert!(
                len <= cap && cap <= bound,
                "FORM #113: a size-{size} carrier holds len {len}, capacity {cap}, bound {bound}"
            ),
        }
    }
    pub(super) fn stride(&self, e: &FieldTy) -> u64 {
        field_size(&self.m.types, &self.recipes, e).0
    }
    /// The bytes of carrier form `form`'s storage for `capacity` elements, by
    /// the rule every engine sizes it with.
    pub(super) fn storage_bytes(&self, form: &FieldTy, capacity: u64) -> u64 {
        hirsel_core_layout::storage::StorageBytes::of(
            hirsel_core_layout::PhysicalLayout::Native64,
            &self.m.types,
            &self.recipes,
            form,
        )
        .expect("wf: a capacity sizes only a carrier's storage")
        .bytes(capacity)
    }
    pub(super) fn place_size(&self, p: PlaceTy) -> u64 {
        match p {
            PlaceTy::Value(t) => bytes_of(t) as u64,
            PlaceTy::Declared(t) => self.held(TypeRef(t.0)),
        }
    }

    // ---- cleanup (FAIL-8, FAIL-12): the walk is in `cleanup`
    /// A cause's `Site` word (SITES.md), as a linked native unit's: the anchor
    /// item's first site word plus the anchor's start, 0 for none.
    pub(super) fn site_word(&self, site: Option<Anchor>) -> u64 {
        site.and_then(|a| {
            let first = *self.sites.get(a.item.index())?;
            (first != 0).then(|| first + u64::from(a.start))
        })
        .unwrap_or(0)
    }
    /// FAIL-10: record a cause in the innermost obligation's unused cell, which
    /// then leaves with the chain.
    pub(super) fn record(&mut self, t: &mut Task, cause: Cause) {
        H::failing(self, t);
        let cell = t
            .obligations
            .last_mut()
            .expect("a failure outside every obligation")
            .take()
            .expect("a failure whose obligation's cell is already used");
        t.cells.push((cell.limit, cell.amount));
        t.chain.push(cause);
    }

    pub(super) fn share_counted(&mut self, node: u64, kind: Counted) {
        self.kind(node, kind);
        let count = self.load(node, 8) + 1;
        self.store(node, 8, count);
        if kind == Counted::Arc {
            self.event(ARC_SHARE, 0, count);
        }
    }
}
