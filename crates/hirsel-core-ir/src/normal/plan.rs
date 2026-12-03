use super::*;

/// The producer rows reached by the normal-form planner, before renumbering.
pub struct RetainedReach<'m>(ModuleOrder<'m>);

impl<'m> RetainedReach<'m> {
    /// Visit each live definition with its reachable blocks in canonical order.
    pub fn visit(
        module: &'m Module,
        root: FuncId,
        mut body: impl FnMut(FuncId, &Body, &[usize]),
    ) -> Self {
        Self(plan_metered(module, root, None, |id, order| {
            if let Some(order) = order {
                body(id, order.body, &order.blocks.order);
            }
        }))
    }

    pub fn external_functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.0.external_functions()
    }

    pub fn layouts(&self) -> impl Iterator<Item = TypeId> + '_ {
        self.0.layouts.order.iter().map(|&ty| TypeId(ty as u32))
    }

    pub fn finalizers(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.0
            .types
            .numbers
            .order
            .iter()
            .filter_map(|&ty| self.0.module.types[ty].finalizer.map(|f| FuncId(f.0)))
    }
}

impl ModuleOrder<'_> {
    pub(super) fn external_functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.functions.order.iter().filter_map(|&row| {
            (self.live_functions[row] && self.module.functions[row].body.is_none())
                .then_some(FuncId(row as u32))
        })
    }
}

pub(super) fn plan_metered<'m>(
    module: &'m Module,
    root: FuncId,
    meter: Option<&'m PlanMeter<'m>>,
    mut visit: impl FnMut(FuncId, Option<BodyOrder<'m>>),
) -> ModuleOrder<'m> {
    let mut order = ModuleOrder::metered(module, meter);
    order.planning = true;
    order.function(root.index());
    let mut next = 0;
    let mut layouts_walked = 0;
    loop {
        while let Some(&row) = order.functions.order.get(next) {
            let body = module.functions[row]
                .body
                .as_ref()
                .map(|body| BodyOrder::metered(body, meter));
            let (_, body) = write_function(&mut order, row, body);
            visit(FuncId(row as u32), body);
            next += 1;
        }
        let mut finalizers = Vec::new();
        for &ty in &order.layouts.order[layouts_walked..] {
            if let Some(f) = module.types[ty].finalizer
                && !order.live_functions[f.0 as usize]
                && reserve(meter, &mut finalizers, 1)
                && let Some(hash) = planned_closure(module, TypeId(ty as u32), meter)
            {
                finalizers.push((hash, finalizers.len(), f));
            }
        }
        layouts_walked = order.layouts.order.len();
        if finalizers.is_empty() {
            break;
        }
        finalizers.sort_unstable_by_key(|&(hash, order, _)| (hash, order));
        for (_, _, f) in finalizers {
            order.function(f.0 as usize);
        }
    }
    let mut compact_types = Vec::new();
    for ty in order
        .functions
        .order
        .iter()
        .filter_map(|&row| module.functions[row].body.as_ref())
        .flat_map(|body| body.compact_roots.iter().map(|root| root.ty))
    {
        if reserve(meter, &mut compact_types, 1) {
            compact_types.push(ty);
        }
    }
    compact_types.sort_unstable();
    compact_types.dedup();
    let mut root_types = Vec::new();
    for ty in compact_types {
        if order
            .types
            .numbers
            .by_row
            .get(ty.index())
            .copied()
            .flatten()
            .is_none()
            && reserve(meter, &mut root_types, 1)
            && let Some(hash) = planned_closure(module, ty, meter)
        {
            root_types.push((hash, ty));
        }
    }
    root_types.sort_unstable();
    for &(_, ty) in &root_types {
        order.types.discover(ty.index(), meter);
    }
    for (_, ty) in root_types {
        if let Some(meter) = meter {
            meter.descend(|| order.write_row(GlobalRow::Type, ty.index()));
        } else {
            order.write_row(GlobalRow::Type, ty.index());
        }
    }
    for &declaration in &order.declarations.order {
        order.functions.number_metered(declaration, meter);
    }
    order.planning = false;
    order
}

/// Fast unordered reachability matching [`RetainedReach`]'s exact retained sets
/// (`external_functions`, `layouts`, `finalizers`, and reachable `(FuncId, blocks)`),
/// without value numbering, wire traversal, shape cloning, or closure SHA-256 hashing.
pub struct FastReach<'m> {
    module: &'m Module,
    live_functions: Vec<bool>,
    functions_order: Vec<usize>,
    types_seen: Vec<bool>,
    types_order: Vec<usize>,
    layouts_seen: Vec<bool>,
    layouts_order: Vec<usize>,
}

impl<'m> FastReach<'m> {
    pub fn visit(
        module: &'m Module,
        root: FuncId,
        mut body_cb: impl FnMut(FuncId, &Body, &[usize]),
    ) -> Self {
        let mut r = FastReachState {
            module,
            live_functions: vec![false; module.functions.len()],
            functions_order: Vec::new(),
            types_seen: vec![false; module.types.len()],
            types_order: Vec::new(),
            layouts_seen: vec![false; module.types.len()],
            layouts_order: Vec::new(),
            sigs_meta: vec![false; module.signatures.len()],
            sigs_layout: vec![false; module.signatures.len()],
            instances_seen: vec![false; module.instances.len()],
            statics_seen: vec![false; module.statics.len()],
            layout_stack: Vec::new(),
        };
        r.queue_func(root.index());
        let mut next = 0;
        let mut layouts_walked = 0;
        let mut blocks_seen = Vec::new();
        let mut blocks_order = Vec::new();
        let mut block_stack = Vec::new();
        let mut slots_seen = Vec::new();
        let mut addrs_seen = Vec::new();
        let mut calls_seen = Vec::new();
        loop {
            while let Some(&row) = r.functions_order.get(next) {
                next += 1;
                let func = &module.functions[row];
                r.visit_instance(func.instance.index());
                r.visit_sig(func.signature.index(), false);
                if let Some(body) = &func.body {
                    blocks_seen.clear();
                    blocks_seen.resize(body.blocks.len(), false);
                    blocks_order.clear();
                    block_stack.clear();
                    block_stack.push(BlockId(0));
                    while let Some(id) = block_stack.pop() {
                        let idx = id.index();
                        if blocks_seen[idx] {
                            continue;
                        }
                        blocks_seen[idx] = true;
                        blocks_order.push(idx);
                        let before = block_stack.len();
                        crate::ir::for_each_successor(body, idx, |next_b| {
                            block_stack.push(next_b);
                        });
                        block_stack[before..].reverse();
                    }
                    slots_seen.clear();
                    slots_seen.resize(body.slots.len(), false);
                    addrs_seen.clear();
                    addrs_seen.resize(body.addresses.len(), false);
                    calls_seen.clear();
                    calls_seen.resize(body.calls.len(), false);
                    for &block in &blocks_order {
                        let block_row = &body.blocks[block];
                        for inst in block_row.insts.get(&body.insts).unwrap() {
                            r.visit_inst(
                                body,
                                inst,
                                &mut slots_seen,
                                &mut addrs_seen,
                                &mut calls_seen,
                            );
                        }
                        if let Terminator::Raise { cause, .. } = &body.terminators[block] {
                            for addr in cause.addresses() {
                                r.visit_address(body, addr, &mut slots_seen, &mut addrs_seen);
                            }
                        }
                    }
                    body_cb(FuncId(row as u32), body, &blocks_order);
                }
            }
            let prev_funcs = r.functions_order.len();
            let mut i = layouts_walked;
            while i < r.layouts_order.len() {
                let ty = r.layouts_order[i];
                i += 1;
                if let Some(f) = module.types[ty].finalizer {
                    r.queue_func(f.0 as usize);
                }
            }
            layouts_walked = r.layouts_order.len();
            if r.functions_order.len() == prev_funcs {
                break;
            }
        }
        // Compact roots of reached bodies (matching plan_metered lines 88-127).
        for i in 0..r.functions_order.len() {
            let row = r.functions_order[i];
            let Some(body) = &module.functions[row].body else {
                continue;
            };
            for root in &body.compact_roots {
                let ty = root.ty.index();
                if !r.types_seen[ty] {
                    r.types_seen[ty] = true;
                    r.types_order.push(ty);
                    let shape = &module.types[ty];
                    shape.for_each_ref(&mut |child| r.visit_type(child.index(), false));
                    r.visit_shape_hooks(shape);
                }
            }
        }
        Self {
            module,
            live_functions: r.live_functions,
            functions_order: r.functions_order,
            types_seen: r.types_seen,
            types_order: r.types_order,
            layouts_seen: r.layouts_seen,
            layouts_order: r.layouts_order,
        }
    }

    pub fn external_functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        let _ = (&self.types_seen, &self.layouts_seen);
        self.functions_order.iter().filter_map(|&row| {
            (self.live_functions[row] && self.module.functions[row].body.is_none())
                .then_some(FuncId(row as u32))
        })
    }

    pub fn layouts(&self) -> impl Iterator<Item = TypeId> + '_ {
        self.layouts_order.iter().map(|&ty| TypeId(ty as u32))
    }

    pub fn finalizers(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.types_order
            .iter()
            .filter_map(|&ty| self.module.types[ty].finalizer.map(|f| FuncId(f.0)))
    }
}

struct FastReachState<'m> {
    module: &'m Module,
    live_functions: Vec<bool>,
    functions_order: Vec<usize>,
    types_seen: Vec<bool>,
    types_order: Vec<usize>,
    layouts_seen: Vec<bool>,
    layouts_order: Vec<usize>,
    sigs_meta: Vec<bool>,
    sigs_layout: Vec<bool>,
    instances_seen: Vec<bool>,
    statics_seen: Vec<bool>,
    layout_stack: Vec<usize>,
}

impl FastReachState<'_> {
    #[inline]
    fn queue_func(&mut self, row: usize) {
        if !self.live_functions[row] {
            self.live_functions[row] = true;
            self.functions_order.push(row);
        }
    }

    #[inline]
    fn visit_instance(&mut self, row: usize) {
        if self.instances_seen[row] {
            return;
        }
        self.instances_seen[row] = true;
        for &arg in &self.module.instances[row].arguments {
            self.visit_type(arg.index(), true);
        }
    }

    #[inline]
    fn visit_sig(&mut self, row: usize, metadata: bool) {
        if metadata {
            if self.sigs_meta[row] {
                return;
            }
            self.sigs_meta[row] = true;
        } else {
            if self.sigs_layout[row] {
                return;
            }
            self.sigs_layout[row] = true;
            self.sigs_meta[row] = true;
        }
        let sig = &self.module.signatures[row];
        for param in &sig.params {
            if let Param::Address {
                place: PlaceTy::Declared(ty),
                ..
            } = *param
            {
                self.visit_type(ty.index(), metadata);
            }
        }
        if let Some(dest) = sig.dest {
            self.visit_type(dest.index(), metadata);
        }
    }

    #[inline]
    fn visit_static(&mut self, row: usize) {
        if self.statics_seen[row] {
            return;
        }
        self.statics_seen[row] = true;
        match &self.module.statics[row] {
            Static::Bytes { .. } => {}
            Static::Aggregate { ty, .. } => {
                self.visit_type(ty.index(), false);
            }
            Static::Computed { ty, .. } => {
                ty.for_each_ref(&mut |r| self.visit_type(r.index(), false));
            }
        }
    }

    fn retain_layout(&mut self, root: usize) {
        if self.layouts_seen[root] {
            return;
        }
        self.layout_stack.push(root);
        while let Some(row) = self.layout_stack.pop() {
            if self.layouts_seen[row] {
                continue;
            }
            self.layouts_seen[row] = true;
            self.layouts_order.push(row);
            self.module.types[row].for_each_ref(&mut |ty| {
                let idx = ty.index();
                if !self.layouts_seen[idx] {
                    self.layout_stack.push(idx);
                }
            });
        }
    }

    fn visit_shape_hooks(&mut self, shape: &Shape) {
        for hook in [shape.finalizer, shape.clone, shape.codec, shape.key_codec]
            .into_iter()
            .flatten()
        {
            let f = &self.module.functions[hook.0 as usize];
            self.visit_instance(f.instance.index());
            self.visit_sig(f.signature.index(), true);
        }
    }

    fn visit_type(&mut self, row: usize, metadata: bool) {
        if !metadata {
            self.retain_layout(row);
        }
        if self.types_seen[row] {
            return;
        }
        self.types_seen[row] = true;
        self.types_order.push(row);
        let shape = &self.module.types[row];
        shape.for_each_ref(&mut |child| self.visit_type(child.index(), metadata));
        self.visit_shape_hooks(shape);
    }

    #[inline]
    fn visit_slot(&mut self, body: &Body, slot: SlotId, slots_seen: &mut [bool]) {
        let idx = slot.index();
        if slots_seen[idx] {
            return;
        }
        slots_seen[idx] = true;
        if let PlaceTy::Declared(ty) = body.slots[idx] {
            self.visit_type(ty.index(), false);
        }
    }

    fn visit_address(
        &mut self,
        body: &Body,
        address: AddressId,
        slots_seen: &mut [bool],
        addrs_seen: &mut [bool],
    ) {
        let idx = address.index();
        if addrs_seen[idx] {
            return;
        }
        addrs_seen[idx] = true;
        let info = &body.addresses[idx];
        match info.base {
            AddressBase::Slot(s) => self.visit_slot(body, s, slots_seen),
            AddressBase::Address(a) => self.visit_address(body, a, slots_seen, addrs_seen),
            AddressBase::Value(_) => {}
        }
        if let PlaceTy::Declared(ty) = info.ty {
            self.visit_type(ty.index(), false);
        }
    }

    fn visit_rtop(&mut self, op: RtOp) {
        match op {
            RtOp::Spawn { x, r } | RtOp::SpawnUnit { x, r } | RtOp::Transfer { x, r } => {
                self.visit_type(x.index(), false);
                self.visit_type(r.index(), false);
            }
            RtOp::Join { r } | RtOp::TryJoin { r } => self.visit_type(r.index(), false),
            RtOp::ChannelNew { item }
            | RtOp::Send { item }
            | RtOp::TrySend { item }
            | RtOp::Receive { item }
            | RtOp::ReceiveUntil { item }
            | RtOp::TryReceive { item }
            | RtOp::LatestNew { item }
            | RtOp::ConnNew { item }
            | RtOp::ConnSend { item }
            | RtOp::ConnTrySend { item }
            | RtOp::ConnReceive { item }
            | RtOp::ConnTryReceive { item }
            | RtOp::ConnReceiveUntil { item }
            | RtOp::SharedNew { item }
            | RtOp::SharedRelease { item }
            | RtOp::ReceiveRec { item }
            | RtOp::HeldNew { item }
            | RtOp::HeldTake { item }
            | RtOp::ResourceOrigin { item } => self.visit_type(item.index(), false),
            RtOp::LaunchTarget { view } | RtOp::ServingFields { view } => {
                self.visit_type(view.index(), false);
            }
            RtOp::InstalledBindings { output } | RtOp::AdoptBindings { output } => {
                self.visit_type(output.index(), false);
            }
            RtOp::RunnerCompute { output, input } | RtOp::RunnerGranted { output, input } => {
                self.visit_type(output.index(), false);
                self.visit_type(input.index(), false);
            }
            RtOp::RunnerTransactLocal {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactServe {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactResume {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactTrigger {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerTransactAttempt {
                output,
                draft,
                indexes,
                input,
            }
            | RtOp::RunnerFencedAttempt {
                output,
                draft,
                indexes,
                input,
            } => {
                self.visit_type(output.index(), false);
                self.visit_type(draft.index(), false);
                self.visit_type(indexes.index(), false);
                self.visit_type(input.index(), false);
            }
            RtOp::RunnerQuery {
                output,
                declarations,
                input,
            } => {
                self.visit_type(output.index(), false);
                self.visit_type(declarations.index(), false);
                self.visit_type(input.index(), false);
            }
            RtOp::ByteCapacity { carrier } => self.visit_type(carrier.index(), false),
            RtOp::DataDecode {
                witness,
                bytes,
                output,
            } => {
                self.visit_type(witness.index(), false);
                self.visit_type(bytes.index(), false);
                self.visit_type(output.index(), false);
            }
            RtOp::Returnable(wait) => match wait {
                Wait::Host(_) => {}
                Wait::Join { r } => self.visit_type(r.index(), false),
                Wait::ConnSend { item } | Wait::ConnReceive { item } => {
                    self.visit_type(item.index(), false);
                }
            },
            RtOp::Cancel
            | RtOp::CheckCancel
            | RtOp::ChannelSender
            | RtOp::LatestHandle
            | RtOp::ConnClient
            | RtOp::SecretShare
            | RtOp::LatestPublish
            | RtOp::LatestRead
            | RtOp::SharedShare
            | RtOp::DestId
            | RtOp::CompareBytes
            | RtOp::MapHashBytes
            | RtOp::MapHashWord
            | RtOp::MapHashStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapStrongWord
            | RtOp::MapStrongBytes
            | RtOp::MapStrongStart
            | RtOp::Sha256Blocks
            | RtOp::Sha512Blocks
            | RtOp::CauseNext
            | RtOp::CauseValue
            | RtOp::ArgsLen
            | RtOp::ArgsGet
            | RtOp::Host(_)
            | RtOp::IsolateEnter
            | RtOp::IsolateLeave
            | RtOp::IsolateCatch
            | RtOp::StepEnter
            | RtOp::StepLeave
            | RtOp::StepCatch
            | RtOp::WorkSteps
            | RtOp::ByteGrant { .. }
            | RtOp::LaunchWord
            | RtOp::DescribeEmit
            | RtOp::Flow(_)
            | RtOp::Sha1Blocks
            | RtOp::ZeroBytes
            | RtOp::Xxh3Short
            | RtOp::Xxh3Stripes
            | RtOp::LifecycleSession
            | RtOp::StartupScratch
            | RtOp::FrontSession
            | RtOp::IngressRight
            | RtOp::SeatRight
            | RtOp::ReleaseBindings
            | RtOp::Crc32c
            | RtOp::Crc64Nvme
            | RtOp::Crc32cCombine
            | RtOp::Crc64NvmeCombine
            | RtOp::TelemetryEmit
            | RtOp::TelemetryOpen
            | RtOp::TelemetryClose
            | RtOp::TelemetryAdd
            | RtOp::TelemetryDrain
            | RtOp::TelemetryCell
            | RtOp::Ed25519Verify
            | RtOp::P256Verify
            | RtOp::P256VerifyDer
            | RtOp::P384Verify
            | RtOp::P384VerifyDer
            | RtOp::Mldsa65Verify
            | RtOp::RsaVerifyPkcs1Sha256
            | RtOp::RsaVerifyPssSha256
            | RtOp::Argon2id
            | RtOp::FrameRecord
            | RtOp::Sha1Compress
            | RtOp::GlueMark
            | RtOp::GluePush
            | RtOp::GluePop
            | RtOp::GlueCut
            | RtOp::Closed(_)
            | RtOp::CodeBind
            | RtOp::CodeLoad
            | RtOp::CodeShare
            | RtOp::CodeSlotNew
            | RtOp::CodeActivate
            | RtOp::CodeDispatchBegin
            | RtOp::CodeDispatchEnd
            | RtOp::StaticString
            | RtOp::StaticFrozen
            | RtOp::DropStaticStrings
            | RtOp::ShareStaticFrozen
            | RtOp::ReleaseStaticBytes
            | RtOp::CodeIdentity
            | RtOp::CodeRevision
            | RtOp::StepRoom
            | RtOp::StepPaid => {}
        }
    }

    fn visit_call(
        &mut self,
        body: &Body,
        call: CallId,
        slots_seen: &mut [bool],
        addrs_seen: &mut [bool],
        calls_seen: &mut [bool],
    ) {
        let idx = call.index();
        if calls_seen[idx] {
            return;
        }
        calls_seen[idx] = true;
        let c = &body.calls[idx];
        match c.callee {
            Callee::Direct(f) => self.queue_func(f.index()),
            Callee::Indirect(_) | Callee::PackExport(_) => {}
            Callee::Runtime(op) => self.visit_rtop(op),
        }
        self.visit_sig(c.signature.index(), false);
        for arg in c.args.get(&body.pools.args).unwrap() {
            if let Arg::Address(a) = *arg {
                self.visit_address(body, a, slots_seen, addrs_seen);
            }
        }
    }

    fn visit_inst(
        &mut self,
        body: &Body,
        inst: &Inst,
        slots_seen: &mut [bool],
        addrs_seen: &mut [bool],
        calls_seen: &mut [bool],
    ) {
        match inst {
            Inst::ReadStatic { data, .. } => self.visit_static(data.index()),
            Inst::FunctionRef { function, .. } => self.queue_func(function.index()),
            Inst::DescriptorRef {
                function, spawn, ..
            } => {
                self.queue_func(function.index());
                if let Some(spawn) = *spawn {
                    self.visit_type(spawn.x.index(), false);
                    self.visit_type(spawn.r.index(), false);
                }
            }
            Inst::Address { address, .. }
            | Inst::Read { address, .. }
            | Inst::Store { address, .. }
            | Inst::Pointer { address, .. }
            | Inst::Case { address, .. }
            | Inst::SetCase { address, .. } => {
                self.visit_address(body, *address, slots_seen, addrs_seen);
            }
            Inst::FrameAdmit { storage, .. }
            | Inst::FrameActive { storage, .. }
            | Inst::FrameRefund { storage } => {
                self.visit_address(body, *storage, slots_seen, addrs_seen);
            }
            Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                self.visit_slot(body, *slot, slots_seen);
            }
            Inst::Call { call } => self.visit_call(body, *call, slots_seen, addrs_seen, calls_seen),
            Inst::Alloc {
                kind: AllocKind::Environment { ty },
                ..
            } => self.visit_type(ty.index(), false),
            Inst::Drop { address, ty, .. } => {
                self.visit_address(body, *address, slots_seen, addrs_seen);
                self.visit_type(ty.index(), false);
            }
            Inst::Mark { address, ty, .. } | Inst::Unmark { address, ty, .. } => {
                self.visit_address(body, *address, slots_seen, addrs_seen);
                if let PlaceTy::Declared(ty) = *ty {
                    self.visit_type(ty.index(), false);
                }
            }
            Inst::Release { ty, .. } | Inst::CompactWidth { ty, .. } => {
                self.visit_type(ty.index(), false);
            }
            Inst::LayoutConst { query, .. } => match query {
                LayoutQuery::FieldSize(field) | LayoutQuery::FrameCapacity(field) => {
                    field.for_each_ref(&mut |r| self.visit_type(r.index(), false));
                }
                LayoutQuery::HeldSize(ty) | LayoutQuery::BlockSize { ty, .. } => {
                    self.visit_type(ty.index(), false);
                }
                LayoutQuery::Target => {}
            },
            Inst::Const { .. }
            | Inst::Unary { .. }
            | Inst::Binary { .. }
            | Inst::Compare { .. }
            | Inst::Convert { .. }
            | Inst::IntArith { .. }
            | Inst::MulAdd { .. }
            | Inst::ScalarUnary { .. }
            | Inst::UpdateMask { .. }
            | Inst::Alloc { .. }
            | Inst::Free { .. }
            | Inst::Copy { .. }
            | Inst::Grow { .. }
            | Inst::RegionOpen { .. }
            | Inst::RegionClose { .. }
            | Inst::Trim { .. }
            | Inst::LimitEnter { .. }
            | Inst::LimitExit
            | Inst::Share { .. }
            | Inst::TryUnwrap { .. }
            | Inst::Step { .. }
            | Inst::PromoteFrame { .. }
            | Inst::Simd { .. }
            | Inst::PutLanes { .. }
            | Inst::BuiltinUse { .. }
            | Inst::Move { .. }
            | Inst::Prefetch { .. }
            | Inst::StackCheck { .. }
            | Inst::LoopIteration
            | Inst::SimdTernary { .. }
            | Inst::SimdShuffle { .. }
            | Inst::SimdExtract { .. } => {}
        }
    }
}
