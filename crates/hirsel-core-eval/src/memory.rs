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
        let mut writer_tables = HashMap::new();
        for call in m
            .functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .flat_map(|b| &b.calls)
        {
            let Callee::Runtime(op) = call.callee else {
                continue;
            };
            let row = match op {
                RtOp::CloneLocator { row }
                | RtOp::WriterCloseSequence { row }
                | RtOp::WriterFieldValue { row, .. } => row,
                RtOp::WriterCompleted { output } => output,
                RtOp::WriterEmitPlain { input } => input,
                RtOp::LocatorElement { input, .. }
                | RtOp::LocatorStep { input, .. }
                | RtOp::SeqIndexElement { input, .. }
                | RtOp::LocatorField { input, .. }
                | RtOp::SequenceOffsets { input, .. } => input,
                _ => continue,
            };
            writer_tables.entry(op).or_insert_with(|| {
                use hirsel_core_layout::writer::{clone, element, encode, extent};
                let row = hirsel_core_layout::TypeRef(row.0);
                match op {
                    RtOp::LocatorElement { output, .. } | RtOp::LocatorStep { output, .. } => {
                        element::table(
                            &m.types,
                            &recipes,
                            row,
                            hirsel_core_layout::TypeRef(output.0),
                        )
                    }
                    RtOp::SeqIndexElement { output, .. } => element::seq_index_table(
                        &m.types,
                        &recipes,
                        row,
                        hirsel_core_layout::TypeRef(output.0),
                    ),
                    RtOp::LocatorField {
                        output,
                        case,
                        field,
                        ..
                    } => hirsel_core_layout::writer::projection::table(
                        &m.types,
                        &recipes,
                        row,
                        hirsel_core_layout::TypeRef(output.0),
                        case,
                        field,
                    ),
                    RtOp::WriterFieldValue {
                        case, field, input, ..
                    } => encode::field_table(
                        &m.types,
                        &recipes,
                        row,
                        case,
                        field,
                        hirsel_core_layout::TypeRef(input.0),
                    ),
                    RtOp::WriterEmitPlain { input } => {
                        let sig = &m.signatures[call.signature.index()];
                        let Param::Own(pt) = sig.params[0] else {
                            unreachable!("checked writer emit plain")
                        };
                        let Pointee::Writer(ref target) = m.pointees[pt.index()] else {
                            unreachable!("checked writer emit plain pointee")
                        };
                        encode::value_table(
                            &m.types,
                            &recipes,
                            target,
                            hirsel_core_layout::TypeRef(input.0),
                        )
                    }
                    RtOp::SequenceOffsets { .. } => extent::offsets_table(&m.types, &recipes, row),
                    RtOp::CloneLocator { .. } => clone::clone_table(&m.types, &recipes, row),
                    RtOp::WriterCloseSequence { .. } => {
                        extent::close_table(&m.types, &recipes, row)
                    }
                    _ => extent::lookup_table(&m.types, &recipes, row),
                }
                .expect("checked compact layout")
                .into()
            });
        }
        Self {
            step_book: step_accounts::StepBook::default(),
            m,
            writer_tables,
            show_programs: show_programs(m, &recipes),
            recipes,
            mem: Blocks::default(),
            peak_reserved: 0,
            root: Some(Limit::new(limit, None, 0)),
            regions: Vec::new(),
            causes: HashMap::new(),
            arrays: Vec::new(),
            array_steps: Vec::new(),
            carriers: Vec::new(),
            carrier_regions: Vec::new(),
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

    pub(super) fn install_statics(&mut self) -> X<()> {
        for s in &self.m.statics {
            let p = match s {
                Static::Bytes { bytes, .. } => {
                    let p = self.try_block(bytes.len() as u64, None, 0, None)?;
                    self.mem[split(p).0].bytes.copy_from_slice(bytes);
                    p
                }
                Static::Aggregate { ty, value } => {
                    let t = TypeRef(ty.0);
                    let p = self.try_block(self.fixed(t).size, None, 0, None)?;
                    static_data::write(
                        hirsel_core_layout::PhysicalLayout::Native64,
                        value,
                        &FieldTy::Inline(t),
                        &mut self.mem[split(p).0].bytes,
                        &self.m.types,
                        &self.recipes,
                    );
                    p
                }
                Static::Computed { .. } => return Err(Stop::Run(PureStop::Code)),
            };
            self.mem[split(p).0].fixed = true;
        }
        Ok(())
    }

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

    pub(super) fn destination(&mut self, f: FuncId, given: Option<&[u8]>) -> X<Option<u64>> {
        let signature = &self.m.signatures[self.m.functions[f.index()].signature.index()];
        let Some(ty) = signature.dest else {
            return Ok(None);
        };
        let size = given.map_or_else(|| self.held(TypeRef(ty.0)), |bytes| bytes.len() as u64);
        let p = self.try_block(size, None, 0, None)?;
        if let Some(bytes) = given {
            self.mem[split(p).0].bytes.copy_from_slice(bytes);
        }
        Ok(Some(p))
    }
}

impl<'m, H: Host<'m>> Machine<'m, H> {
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
        // Host allocation failure after logical admission is a run stop, not `Capacity`.
        self.try_block(size, limit, charge, res)
            .expect("host cannot allocate admitted block")
    }

    pub(super) fn try_block(
        &mut self,
        size: u64,
        limit: Option<Limit>,
        charge: u64,
        res: Option<Res>,
    ) -> X<u64> {
        let failed = || Stop::Run(PureStop::HostMemory);
        if size > HOST_BYTES || self.mem.next >= u32::MAX as usize {
            return Err(failed());
        }
        let size = usize::try_from(size).map_err(|_| failed())?;
        let mut bytes = self.spare.pop().unwrap_or_default();
        bytes.clear();
        bytes.try_reserve_exact(size).map_err(|_| failed())?;
        bytes.resize(size, 0);
        Ok(self.block_with_bytes(bytes, limit, charge, res))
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
    pub(super) fn copy_bytes(&mut self, from: u64, to: u64, len: usize) {
        let dst = self.check_write(to, len);
        self.mem.copy_bytes(split(from), dst, len);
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
    pub(super) fn read_scalar(&self, p: u64, n: usize) -> u64 {
        let (b, o) = split(p);
        let blk = &self.mem[b];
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
    /// Checks recipe-computed charge and size against the block's actual admission to catch glue mismatches.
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
    pub(super) fn free(&mut self, p: u64) {
        let (b, o) = split(p);
        assert!(o == 0 && self.mem[b].live, "free of a non-block");
        assert!(
            !self.frozen.iter().any(|f| f.0 == b),
            "free of a block holding a lent view or take place while its call runs"
        );
        assert!(!self.mem[b].fixed, "a free of static data");
        if self.mem[b].lent_size.take().is_some() {
            let slot = &mut self.mem[b];
            let charge = std::mem::take(&mut slot.charge);
            let payer = slot.limit.take().expect("a lent frame allocation's payer");
            slot.class = None;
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

    pub(super) fn root(&self) -> &Limit {
        self.root.as_ref().unwrap()
    }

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

    pub(super) fn refund(&mut self, l: Limit, n: u64) {
        let l = l.find();
        if !H::defer_refund(self, &l, n) {
            l.subtract(n);
        }
    }
    pub(super) fn drain_refunds(&mut self) {
        H::drain_refunds(self);
    }
    pub(super) fn event(&mut self, kind: u8, object: u64, value: u64) {
        H::event(self, kind, object, value);
    }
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

    pub(super) fn shape(&self, t: TypeRef) -> &Shape {
        &self.m.types[t.index()]
    }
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
    fn by_block(&self, t: TypeRef) -> bool {
        matches!(self.shape(t).repr, Repr::Resource | Repr::Region)
    }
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
    pub(super) fn at_field(&self, f: &FieldTy) -> At {
        match f.projection_type(&self.m.types) {
            FieldTy::Inline(x) => self.at_of(*x),
            FieldTy::Box(x) => At::Box(*x),
            FieldTy::Rc(x) | FieldTy::Arc(x) | FieldTy::Shared(x) => At::Counted(*x),
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => At::PtrVal(*pt),
            FieldTy::Array(e, n) => At::Array(
                self.arrays
                    .iter()
                    .position(|(x, k)| x == &**e && k == n)
                    .expect("collected"),
            ),
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(..) => {
                let ft = f.projection_type(&self.m.types);
                At::Carrier(
                    self.carriers
                        .iter()
                        .position(|c| c == ft)
                        .expect("collected carrier"),
                )
            }
            FieldTy::Locator(_)
            | FieldTy::Text
            | FieldTy::FixedSpan(_)
            | FieldTy::SeqSpan(_)
            | FieldTy::IndexedSpan(_) => At::Other,
            FieldTy::FrozenBytes => At::Words,
            _ => At::Other,
        }
    }
    pub(super) fn unwrap_at(&self, mut at: At) -> At {
        for _ in 0..=self.m.types.len() {
            let At::Decl(t) = at else { break };
            let shape = self.shape(t);
            if matches!(shape.repr, Repr::Own | Repr::Scoped)
                && let Shaped::Record(fields) = &shape.body
                && fields.len() == 1
            {
                at = self.at_field(&fields[0].ty);
                continue;
            }
            break;
        }
        at
    }
    pub(super) fn unwrap_seq(&self, at: At) -> Option<Option<u64>> {
        match self.unwrap_at(at) {
            At::Carrier(idx) => match &self.carriers[idx] {
                FieldTy::Seq(e) => Some(Some(field_size(&self.m.types, &self.recipes, e).2)),
                FieldTy::Columns(_) | FieldTy::Map(..) => Some(None),
                _ => None,
            },
            At::Other => Some(None),
            _ => None,
        }
    }
    /// Capacity stores check only the bound because newly built carriers store capacity before writing len.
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

    pub(super) fn site_word(&self, site: Option<Anchor>) -> u64 {
        site.and_then(|a| {
            let first = *self.sites.get(a.item.index())?;
            (first != 0).then(|| first + u64::from(a.start))
        })
        .unwrap_or(0)
    }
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
