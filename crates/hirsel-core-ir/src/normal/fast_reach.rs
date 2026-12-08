use super::*;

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

/// Borrowed view into thread-local [`FastReach`] scratch buffers for zero-allocation queries.
pub struct FastReachView<'m, 's> {
    module: &'m Module,
    scratch: &'s FastReachScratch,
    epoch: u32,
}

impl<'m, 's> FastReachView<'m, 's> {
    pub fn external_functions(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.scratch.functions_order.iter().filter_map(|&row| {
            (self.scratch.live_functions[row] == self.epoch
                && self.module.functions[row].body.is_none())
            .then_some(FuncId(row as u32))
        })
    }

    pub fn layouts(&self) -> impl Iterator<Item = TypeId> + '_ {
        self.scratch
            .layouts_order
            .iter()
            .map(|&ty| TypeId(ty as u32))
    }

    pub fn finalizers(&self) -> impl Iterator<Item = FuncId> + '_ {
        self.scratch
            .types_order
            .iter()
            .filter_map(|&ty| self.module.types[ty].finalizer.map(|f| FuncId(f.0)))
    }
}

#[derive(Default)]
struct FastReachScratch {
    module_epoch: u32,
    body_epoch: u32,
    live_functions: Vec<u32>,
    functions_order: Vec<usize>,
    types_seen: Vec<u32>,
    types_order: Vec<usize>,
    layouts_seen: Vec<u32>,
    layouts_order: Vec<usize>,
    sigs_meta: Vec<u32>,
    sigs_layout: Vec<u32>,
    pts_meta: Vec<u32>,
    pts_layout: Vec<u32>,
    instances_seen: Vec<u32>,
    statics_seen: Vec<u32>,
    layout_stack: Vec<usize>,
    blocks_seen: Vec<u32>,
    blocks_order: Vec<usize>,
    block_stack: Vec<BlockId>,
    slots_seen: Vec<u32>,
    addrs_seen: Vec<u32>,
    calls_seen: Vec<u32>,
}

#[inline]
fn bump_epoch(epoch: &mut u32, tables: &mut [&mut Vec<u32>]) -> u32 {
    if *epoch == u32::MAX {
        for table in tables {
            table.fill(0);
        }
        *epoch = 1;
    } else {
        *epoch += 1;
    }
    *epoch
}

#[inline]
fn ensure_len(table: &mut Vec<u32>, len: usize) {
    if table.len() < len {
        table.resize(len, 0);
    }
}

impl FastReachScratch {
    fn begin_module(&mut self, module: &Module) -> u32 {
        ensure_len(&mut self.live_functions, module.functions.len());
        ensure_len(&mut self.types_seen, module.types.len());
        ensure_len(&mut self.layouts_seen, module.types.len());
        ensure_len(&mut self.sigs_meta, module.signatures.len());
        ensure_len(&mut self.sigs_layout, module.signatures.len());
        ensure_len(&mut self.pts_meta, module.pointees.len());
        ensure_len(&mut self.pts_layout, module.pointees.len());
        ensure_len(&mut self.instances_seen, module.instances.len());
        ensure_len(&mut self.statics_seen, module.statics.len());
        self.functions_order.clear();
        self.types_order.clear();
        self.layouts_order.clear();
        self.layout_stack.clear();
        bump_epoch(
            &mut self.module_epoch,
            &mut [
                &mut self.live_functions,
                &mut self.types_seen,
                &mut self.layouts_seen,
                &mut self.sigs_meta,
                &mut self.sigs_layout,
                &mut self.pts_meta,
                &mut self.pts_layout,
                &mut self.instances_seen,
                &mut self.statics_seen,
            ],
        )
    }
}

impl<'m> FastReach<'m> {
    /// Run [`FastReach`] using thread-local epoch-stamped scratch buffers, invoking
    /// `on_runtime` for each reached runtime callee, `on_body` for each reached body,
    /// and `finish` with a borrowed view of the reached sets.
    pub fn with_visit<R>(
        module: &'m Module,
        root: FuncId,
        on_body: impl FnMut(FuncId, &Body, &[usize]),
        on_runtime: impl FnMut(RtOp),
        finish: impl FnOnce(FastReachView<'m, '_>) -> R,
    ) -> R {
        Self::with_visit_inner(module, root, true, on_body, on_runtime, finish)
    }

    /// Like [`Self::with_visit`], but when `track_types` is `false` (no finalizers in
    /// `module.types` and no rigid type parameters needing layout tracking), skips all
    /// type, layout, slot, address, signature, instance, and static traversals while
    /// producing identical `external_functions`, `on_runtime`, and `on_body` results.
    pub fn with_authority_visit<R>(
        module: &'m Module,
        root: FuncId,
        track_types: bool,
        on_body: impl FnMut(FuncId, &Body, &[usize]),
        on_runtime: impl FnMut(RtOp),
        finish: impl FnOnce(FastReachView<'m, '_>) -> R,
    ) -> R {
        Self::with_visit_inner(module, root, track_types, on_body, on_runtime, finish)
    }

    fn with_visit_inner<R>(
        module: &'m Module,
        root: FuncId,
        track_types: bool,
        mut on_body: impl FnMut(FuncId, &Body, &[usize]),
        mut on_runtime: impl FnMut(RtOp),
        finish: impl FnOnce(FastReachView<'m, '_>) -> R,
    ) -> R {
        thread_local! {
            static SCRATCH: std::cell::RefCell<FastReachScratch> =
                std::cell::RefCell::new(FastReachScratch::default());
        }
        SCRATCH.with_borrow_mut(|scratch| {
            if !track_types {
                ensure_len(&mut scratch.live_functions, module.functions.len());
                scratch.functions_order.clear();
                scratch.types_order.clear();
                scratch.layouts_order.clear();
                let epoch = bump_epoch(
                    &mut scratch.module_epoch,
                    &mut [
                        &mut scratch.live_functions,
                        &mut scratch.types_seen,
                        &mut scratch.layouts_seen,
                        &mut scratch.sigs_meta,
                        &mut scratch.sigs_layout,
                        &mut scratch.pts_meta,
                        &mut scratch.pts_layout,
                        &mut scratch.instances_seen,
                        &mut scratch.statics_seen,
                    ],
                );
                scratch.live_functions[root.index()] = epoch;
                scratch.functions_order.push(root.index());
                let mut next = 0;
                while let Some(&row) = scratch.functions_order.get(next) {
                    next += 1;
                    let Some(body) = &module.functions[row].body else {
                        continue;
                    };
                    ensure_len(&mut scratch.blocks_seen, body.blocks.len());
                    scratch.blocks_order.clear();
                    scratch.block_stack.clear();
                    let bepoch = bump_epoch(
                        &mut scratch.body_epoch,
                        &mut [
                            &mut scratch.blocks_seen,
                            &mut scratch.slots_seen,
                            &mut scratch.addrs_seen,
                            &mut scratch.calls_seen,
                        ],
                    );
                    scratch.block_stack.push(BlockId(0));
                    while let Some(id) = scratch.block_stack.pop() {
                        let idx = id.index();
                        if scratch.blocks_seen[idx] == bepoch {
                            continue;
                        }
                        scratch.blocks_seen[idx] = bepoch;
                        scratch.blocks_order.push(idx);
                        let before = scratch.block_stack.len();
                        crate::ir::for_each_successor(body, idx, |next_b| {
                            scratch.block_stack.push(next_b);
                        });
                        scratch.block_stack[before..].reverse();
                    }
                    if scratch.blocks_order.len() == body.blocks.len() {
                        for call in &body.calls {
                            match call.callee {
                                Callee::Direct(f) => {
                                    let idx = f.index();
                                    if scratch.live_functions[idx] != epoch {
                                        scratch.live_functions[idx] = epoch;
                                        scratch.functions_order.push(idx);
                                    }
                                }
                                Callee::Runtime(op) => on_runtime(op),
                                Callee::Indirect(_)
                                | Callee::PackExport(_)
                                | Callee::Closure(_) => {}
                            }
                        }
                        for inst in &body.insts {
                            if let Inst::FunctionRef { function, .. }
                            | Inst::DescriptorRef { function, .. } = inst
                            {
                                let idx = function.index();
                                if scratch.live_functions[idx] != epoch {
                                    scratch.live_functions[idx] = epoch;
                                    scratch.functions_order.push(idx);
                                }
                            }
                        }
                    } else {
                        ensure_len(&mut scratch.calls_seen, body.calls.len());
                        for &block in &scratch.blocks_order {
                            let block_row = &body.blocks[block];
                            for inst in block_row.insts.get(&body.insts).unwrap() {
                                match inst {
                                    Inst::Call { call } => {
                                        let cidx = call.index();
                                        if scratch.calls_seen[cidx] != bepoch {
                                            scratch.calls_seen[cidx] = bepoch;
                                            match body.calls[cidx].callee {
                                                Callee::Direct(f) => {
                                                    let idx = f.index();
                                                    if scratch.live_functions[idx] != epoch {
                                                        scratch.live_functions[idx] = epoch;
                                                        scratch.functions_order.push(idx);
                                                    }
                                                }
                                                Callee::Runtime(op) => on_runtime(op),
                                                Callee::Indirect(_)
                                                | Callee::PackExport(_)
                                                | Callee::Closure(_) => {}
                                            }
                                        }
                                    }
                                    Inst::FunctionRef { function, .. }
                                    | Inst::DescriptorRef { function, .. } => {
                                        let idx = function.index();
                                        if scratch.live_functions[idx] != epoch {
                                            scratch.live_functions[idx] = epoch;
                                            scratch.functions_order.push(idx);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    on_body(FuncId(row as u32), body, &scratch.blocks_order);
                }
                return finish(FastReachView {
                    module,
                    scratch,
                    epoch,
                });
            }
            let epoch = scratch.begin_module(module);
            let mut r = FastReachState {
                module,
                epoch,
                live_functions: &mut scratch.live_functions,
                functions_order: &mut scratch.functions_order,
                types_seen: &mut scratch.types_seen,
                types_order: &mut scratch.types_order,
                layouts_seen: &mut scratch.layouts_seen,
                layouts_order: &mut scratch.layouts_order,
                sigs_meta: &mut scratch.sigs_meta,
                sigs_layout: &mut scratch.sigs_layout,
                pts_meta: &mut scratch.pts_meta,
                pts_layout: &mut scratch.pts_layout,
                instances_seen: &mut scratch.instances_seen,
                statics_seen: &mut scratch.statics_seen,
                layout_stack: &mut scratch.layout_stack,
            };
            r.queue_func(root.index());
            let mut next = 0;
            let mut layouts_walked = 0;
            loop {
                while let Some(&row) = r.functions_order.get(next) {
                    next += 1;
                    let func = &module.functions[row];
                    r.visit_instance(func.instance.index());
                    r.visit_sig(func.signature.index(), false);
                    if let Some(body) = &func.body {
                        ensure_len(&mut scratch.blocks_seen, body.blocks.len());
                        ensure_len(&mut scratch.slots_seen, body.slots.len());
                        ensure_len(&mut scratch.addrs_seen, body.addresses.len());
                        ensure_len(&mut scratch.calls_seen, body.calls.len());
                        scratch.blocks_order.clear();
                        scratch.block_stack.clear();
                        let bepoch = bump_epoch(
                            &mut scratch.body_epoch,
                            &mut [
                                &mut scratch.blocks_seen,
                                &mut scratch.slots_seen,
                                &mut scratch.addrs_seen,
                                &mut scratch.calls_seen,
                            ],
                        );
                        scratch.block_stack.push(BlockId(0));
                        while let Some(id) = scratch.block_stack.pop() {
                            let idx = id.index();
                            if scratch.blocks_seen[idx] == bepoch {
                                continue;
                            }
                            scratch.blocks_seen[idx] = bepoch;
                            scratch.blocks_order.push(idx);
                            let before = scratch.block_stack.len();
                            crate::ir::for_each_successor(body, idx, |next_b| {
                                scratch.block_stack.push(next_b);
                            });
                            scratch.block_stack[before..].reverse();
                        }
                        for &block in &scratch.blocks_order {
                            let block_row = &body.blocks[block];
                            for inst in block_row.insts.get(&body.insts).unwrap() {
                                r.visit_inst(
                                    body,
                                    inst,
                                    bepoch,
                                    &mut scratch.slots_seen,
                                    &mut scratch.addrs_seen,
                                    &mut scratch.calls_seen,
                                    &mut on_runtime,
                                );
                            }
                            if let Terminator::Raise { cause, .. } = &body.terminators[block] {
                                for addr in cause.addresses() {
                                    r.visit_address(
                                        body,
                                        addr,
                                        bepoch,
                                        &mut scratch.slots_seen,
                                        &mut scratch.addrs_seen,
                                    );
                                }
                            }
                        }
                        on_body(FuncId(row as u32), body, &scratch.blocks_order);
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
                    if r.types_seen[ty] != epoch {
                        r.types_seen[ty] = epoch;
                        r.types_order.push(ty);
                        let shape = &module.types[ty];
                        r.visit_shape_refs(shape, false);
                        r.visit_shape_hooks(shape);
                    }
                }
            }
            finish(FastReachView {
                module,
                scratch,
                epoch,
            })
        })
    }

    pub fn visit(
        module: &'m Module,
        root: FuncId,
        body_cb: impl FnMut(FuncId, &Body, &[usize]),
    ) -> Self {
        Self::with_visit(
            module,
            root,
            body_cb,
            |_| {},
            |view| Self {
                module,
                live_functions: view
                    .scratch
                    .live_functions
                    .iter()
                    .take(module.functions.len())
                    .map(|&e| e == view.epoch)
                    .collect(),
                functions_order: view.scratch.functions_order.clone(),
                types_seen: view
                    .scratch
                    .types_seen
                    .iter()
                    .take(module.types.len())
                    .map(|&e| e == view.epoch)
                    .collect(),
                types_order: view.scratch.types_order.clone(),
                layouts_seen: view
                    .scratch
                    .layouts_seen
                    .iter()
                    .take(module.types.len())
                    .map(|&e| e == view.epoch)
                    .collect(),
                layouts_order: view.scratch.layouts_order.clone(),
            },
        )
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

struct FastReachState<'m, 's> {
    module: &'m Module,
    epoch: u32,
    live_functions: &'s mut Vec<u32>,
    functions_order: &'s mut Vec<usize>,
    types_seen: &'s mut Vec<u32>,
    types_order: &'s mut Vec<usize>,
    layouts_seen: &'s mut Vec<u32>,
    layouts_order: &'s mut Vec<usize>,
    sigs_meta: &'s mut Vec<u32>,
    sigs_layout: &'s mut Vec<u32>,
    pts_meta: &'s mut Vec<u32>,
    pts_layout: &'s mut Vec<u32>,
    instances_seen: &'s mut Vec<u32>,
    statics_seen: &'s mut Vec<u32>,
    layout_stack: &'s mut Vec<usize>,
}

impl FastReachState<'_, '_> {
    #[inline]
    fn queue_func(&mut self, row: usize) {
        if self.live_functions[row] != self.epoch {
            self.live_functions[row] = self.epoch;
            self.functions_order.push(row);
        }
    }

    #[inline]
    fn visit_instance(&mut self, row: usize) {
        if self.instances_seen[row] == self.epoch {
            return;
        }
        self.instances_seen[row] = self.epoch;
        for &arg in &self.module.instances[row].arguments {
            self.visit_type(arg.index(), true);
        }
    }

    #[inline]
    fn visit_sig(&mut self, row: usize, metadata: bool) {
        if metadata {
            if self.sigs_meta[row] == self.epoch {
                return;
            }
            self.sigs_meta[row] = self.epoch;
        } else {
            if self.sigs_layout[row] == self.epoch {
                return;
            }
            self.sigs_layout[row] = self.epoch;
            self.sigs_meta[row] = self.epoch;
        }
        let sig = &self.module.signatures[row];
        for param in &sig.params {
            match *param {
                Param::Value(Ty::Ptr(pt)) => self.visit_pointee(pt.index(), metadata),
                Param::Address {
                    place: PlaceTy::Declared(ty),
                    ..
                } => self.visit_type(ty.index(), metadata),
                Param::Address {
                    place: PlaceTy::Value(Ty::Ptr(pt)),
                    ..
                } => self.visit_pointee(pt.index(), metadata),
                _ => {}
            }
        }
        for &res in &sig.results {
            if let Ty::Ptr(pt) = res {
                self.visit_pointee(pt.index(), metadata);
            }
        }
        if let Some(dest) = sig.dest {
            self.visit_type(dest.index(), metadata);
        }
    }

    pub(super) fn visit_pointee(&mut self, row: usize, metadata: bool) {
        if metadata {
            if self.pts_meta[row] == self.epoch {
                return;
            }
            self.pts_meta[row] = self.epoch;
        } else {
            if self.pts_layout[row] == self.epoch {
                return;
            }
            self.pts_layout[row] = self.epoch;
            self.pts_meta[row] = self.epoch;
        }
        struct Visit<'a, 'm, 's> {
            state: &'a mut FastReachState<'m, 's>,
            metadata: bool,
        }
        impl RefVisit for Visit<'_, '_, '_> {
            fn ty(&mut self, ty: TypeRef) {
                self.state.visit_type(ty.index(), self.metadata);
            }
            fn sig(&mut self, sig: SigRef) {
                self.state.visit_sig(sig.index(), self.metadata);
            }
            fn pointee(&mut self, pt: PtRef) {
                self.state.visit_pointee(pt.index(), self.metadata);
            }
        }
        let pt = &self.module.pointees[row];
        if let Pointee::Static(d) = *pt {
            self.visit_static(d.index());
        }
        pt.for_each_ref(&mut Visit {
            state: self,
            metadata,
        });
    }

    fn visit_field_refs(&mut self, field: &FieldTy, metadata: bool) {
        struct Visit<'a, 'm, 's> {
            state: &'a mut FastReachState<'m, 's>,
            metadata: bool,
        }
        impl RefVisit for Visit<'_, '_, '_> {
            fn ty(&mut self, ty: TypeRef) {
                self.state.visit_type(ty.index(), self.metadata);
            }
            fn sig(&mut self, sig: SigRef) {
                self.state.visit_sig(sig.index(), self.metadata);
            }
            fn pointee(&mut self, pt: PtRef) {
                self.state.visit_pointee(pt.index(), self.metadata);
            }
        }
        field.for_each_ref(&mut Visit {
            state: self,
            metadata,
        });
    }

    fn visit_shape_refs(&mut self, shape: &Shape, metadata: bool) {
        struct Visit<'a, 'm, 's> {
            state: &'a mut FastReachState<'m, 's>,
            metadata: bool,
        }
        impl RefVisit for Visit<'_, '_, '_> {
            fn ty(&mut self, ty: TypeRef) {
                self.state.visit_type(ty.index(), self.metadata);
            }
            fn sig(&mut self, sig: SigRef) {
                self.state.visit_sig(sig.index(), self.metadata);
            }
            fn pointee(&mut self, pt: PtRef) {
                self.state.visit_pointee(pt.index(), self.metadata);
            }
        }
        shape.for_each_ref(&mut Visit {
            state: self,
            metadata,
        });
    }

    #[inline]
    fn visit_static(&mut self, row: usize) {
        if self.statics_seen[row] == self.epoch {
            return;
        }
        self.statics_seen[row] = self.epoch;
        match &self.module.statics[row] {
            Static::Bytes { .. } => {}
            Static::Aggregate { ty, .. } => {
                self.visit_type(ty.index(), false);
            }
            Static::Computed { ty, .. } => {
                self.visit_field_refs(ty, false);
            }
        }
    }

    fn retain_layout(&mut self, root: usize) {
        if self.layouts_seen[root] == self.epoch {
            return;
        }
        self.layout_stack.push(root);
        while let Some(row) = self.layout_stack.pop() {
            if self.layouts_seen[row] == self.epoch {
                continue;
            }
            self.layouts_seen[row] = self.epoch;
            self.layouts_order.push(row);
            struct Visit<'a> {
                module: &'a Module,
                epoch: u32,
                layouts_seen: &'a [u32],
                layout_stack: &'a mut Vec<usize>,
            }
            impl RefVisit for Visit<'_> {
                fn ty(&mut self, ty: TypeRef) {
                    let idx = ty.index();
                    if self.layouts_seen[idx] != self.epoch {
                        self.layout_stack.push(idx);
                    }
                }
                fn sig(&mut self, sig: SigRef) {
                    let s = &self.module.signatures[sig.index()];
                    for param in &s.params {
                        match *param {
                            Param::Value(Ty::Ptr(pt)) => self.pointee(pt),
                            Param::Address {
                                place: PlaceTy::Declared(ty),
                                ..
                            } => self.ty(TypeRef(ty.0)),
                            Param::Address {
                                place: PlaceTy::Value(Ty::Ptr(pt)),
                                ..
                            } => self.pointee(pt),
                            _ => {}
                        }
                    }
                    for &res in &s.results {
                        if let Ty::Ptr(pt) = res {
                            self.pointee(pt);
                        }
                    }
                    if let Some(dest) = s.dest {
                        self.ty(TypeRef(dest.0));
                    }
                }
                fn pointee(&mut self, pt: PtRef) {
                    self.module.pointees[pt.index()].for_each_ref(self);
                }
            }
            self.module.types[row].for_each_ref(&mut Visit {
                module: self.module,
                epoch: self.epoch,
                layouts_seen: self.layouts_seen,
                layout_stack: self.layout_stack,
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
        if self.types_seen[row] == self.epoch {
            return;
        }
        self.types_seen[row] = self.epoch;
        self.types_order.push(row);
        let shape = &self.module.types[row];
        self.visit_shape_refs(shape, metadata);
        self.visit_shape_hooks(shape);
    }

    #[inline]
    fn visit_slot(&mut self, body: &Body, slot: SlotId, bepoch: u32, slots_seen: &mut [u32]) {
        let idx = slot.index();
        if slots_seen[idx] == bepoch {
            return;
        }
        slots_seen[idx] = bepoch;
        match body.slots[idx] {
            PlaceTy::Declared(ty) => self.visit_type(ty.index(), false),
            PlaceTy::Value(Ty::Ptr(pt)) => self.visit_pointee(pt.index(), false),
            PlaceTy::Value(_) => {}
        }
    }

    fn visit_address(
        &mut self,
        body: &Body,
        address: AddressId,
        bepoch: u32,
        slots_seen: &mut [u32],
        addrs_seen: &mut [u32],
    ) {
        let idx = address.index();
        if addrs_seen[idx] == bepoch {
            return;
        }
        addrs_seen[idx] = bepoch;
        let info = &body.addresses[idx];
        match info.base {
            AddressBase::Slot(s) => self.visit_slot(body, s, bepoch, slots_seen),
            AddressBase::Address(a) => self.visit_address(body, a, bepoch, slots_seen, addrs_seen),
            AddressBase::Value(_) => {}
        }
        match info.ty {
            PlaceTy::Declared(ty) => self.visit_type(ty.index(), false),
            PlaceTy::Value(Ty::Ptr(pt)) => self.visit_pointee(pt.index(), false),
            PlaceTy::Value(_) => {}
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
            | RtOp::LatestPublish { item }
            | RtOp::LatestRead { item }
            | RtOp::ConnNew { item }
            | RtOp::ConnSend { item }
            | RtOp::ConnTrySend { item }
            | RtOp::ConnReceive { item }
            | RtOp::ConnTryReceive { item }
            | RtOp::ConnReceiveUntil { item }
            | RtOp::SharedNew { item }
            | RtOp::SharedShare { item }
            | RtOp::SharedRelease { item }
            | RtOp::ReceiveRec { item }
            | RtOp::HeldNew { item }
            | RtOp::HeldTake { item }
            | RtOp::ResourceOrigin { item } => self.visit_type(item.index(), false),
            RtOp::GluePush { frame } | RtOp::GluePop { frame } => {
                self.visit_type(frame.index(), false)
            }
            RtOp::LaunchTarget { view }
            | RtOp::ServingFields { view }
            | RtOp::PrepareFields { view }
            | RtOp::ClassInstallFields { view } => {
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
            | RtOp::Widen
            | RtOp::GiveBack
            | RtOp::CheckCancel
            | RtOp::ChannelSender
            | RtOp::LatestHandle
            | RtOp::ConnClient
            | RtOp::SecretShare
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
            | RtOp::StepEnterClamped
            | RtOp::StepLeave
            | RtOp::StepCatch
            | RtOp::WorkSteps
            | RtOp::ByteGrant { .. }
            | RtOp::LaunchWord
            | RtOp::ClassInstallReply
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
        bepoch: u32,
        slots_seen: &mut [u32],
        addrs_seen: &mut [u32],
        calls_seen: &mut [u32],
        on_runtime: &mut impl FnMut(RtOp),
    ) {
        let idx = call.index();
        if calls_seen[idx] == bepoch {
            return;
        }
        calls_seen[idx] = bepoch;
        let c = &body.calls[idx];
        match c.callee {
            Callee::Direct(f) => self.queue_func(f.index()),
            Callee::Indirect(_) | Callee::PackExport(_) => {}
            Callee::Closure(a) => self.visit_address(body, a, bepoch, slots_seen, addrs_seen),
            Callee::Runtime(op) => {
                on_runtime(op);
                self.visit_rtop(op);
            }
        }
        self.visit_sig(c.signature.index(), false);
        for arg in c.args.get(&body.pools.args).unwrap() {
            if let Arg::Address(a) = *arg {
                self.visit_address(body, a, bepoch, slots_seen, addrs_seen);
            }
        }
    }
}

#[path = "fast_reach/visit.rs"]
mod visit;
