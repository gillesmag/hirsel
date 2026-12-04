use super::*;

#[derive(Default)]
pub(super) struct CxScratch {
    pub(super) local: crate::types::LocalScratch,
    pub(super) type_limits: type_limits::TypeLimitsScratch,
    pub(super) vars: Vec<Option<Var>>,
    pub(super) acc: Vec<Acc>,
    pub(super) synth: Vec<u8>,
    pub(super) binder_at: HashMap<(u32, u32), u32>,
    pub(super) reps: HashMap<TyId, Result<Rep, &'static str>>,
    pub(super) kind_cache: HashMap<TyId, (Kind, std::cell::Cell<Option<bool>>)>,
    pub(super) anchors: anchors::Anchors,
    pub(super) open: Vec<Inst>,
    pub(super) open_anchors: Vec<Option<Anchor>>,
    pub(super) side_buffers: (Vec<Inst>, Vec<Option<Anchor>>),
    pub(super) log: Vec<(u32, Avail, NodeId, Option<u32>, u32)>,
    pub(super) diffs: Vec<(u32, Avail, NodeId, Option<u32>, u32)>,
    pub(super) exits: Vec<(usize, u32, u32)>,
    pub(super) edge_buf: Vec<(u32, u32)>,
    pub(super) touched: Vec<u32>,
    pub(super) freezes: Vec<Freeze>,
    pub(super) steps: Vec<PStep>,
    pub(super) scope_slots: Vec<u32>,
    pub(super) step_scopes: Vec<(u32, u32)>,
    pub(super) owners: Vec<cleanup::Owner>,
    pub(super) owner_buf: Vec<cleanup::Owner>,
    pub(super) retained_owners: Vec<usize>,
    pub(super) reached_temps: Vec<temporaries::Reached>,
    pub(super) entry_setup: Vec<Inst>,
    pub(super) direct_args: Vec<(usize, TypeId, NodeId)>,
    pub(super) scalar_calls: Vec<u32>,
    pub(super) call_scratch: Vec<calls::CallScratch>,
    pub(super) instance_rows: hashbrown::HashTable<BodyInstance>,
    pub(super) instance_args: Vec<TyId>,
    pub(super) frames: Vec<Frame>,
    pub(super) joins: Vec<Join>,
    pub(super) drop_types: HashMap<TypeId, TyId>,
    pub(super) static_fns: HashMap<ValueId, (FuncId, hirsel_core_ir::StaticId, Option<u64>)>,
    pub(super) flow_literals: HashSet<ValueId>,
    pub(super) local_flow_holds: Vec<Option<(u8, crate::ParamSet)>>,
    pub(super) anchor_path: Vec<anchors::Component>,
    pub(super) callable_signatures: HashMap<TyId, callable_abi::CallableAbi>,
    pub(super) callable_reps: Vec<Rep>,
    pub(super) callable_regions: Vec<u32>,
    pub(super) map_entries: HashMap<(TyId, TyId), maps::MapEntry>,
    pub(super) key_functions: HashMap<(TyId, key_glue::KeyOp), (TypeId, FuncId, Rep)>,
    pub(super) key_args: Vec<Arg>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    #[inline(always)]
    pub(super) fn binder(&self, n: NodeId) -> Option<u32> {
        let s = self.item.tree.node(n).origin.span;
        self.binder_at.get(&(s.start, s.end)).copied().or_else(|| {
            if matches!(
                self.kind(n),
                NodeKind::BindPattern
                    | NodeKind::MutPattern
                    | NodeKind::TakePattern
                    | NodeKind::TakeMutPattern
            ) && let Target::Binder(b) = self.resolved(n)?.target
            {
                Some(b)
            } else {
                None
            }
        })
    }
    #[inline(always)]
    pub(super) fn resolved(&self, n: NodeId) -> Option<&'c hirsel_core_resolve::ResolvedUse> {
        let k = *self.uses.get((n.0 - self.node_start) as usize)?;
        (k != u32::MAX).then(|| &self.resolution.names[k as usize])
    }
    #[inline(always)]
    pub(super) fn slot_name(&self, s: u32) -> &'c str {
        self.p
            .index
            .symbols
            .text(self.resolution.binders[s as usize].name)
    }
    pub(super) fn recycle_scratch(mut self) -> CoreCheck {
        let out = self.out;
        self.vars.clear();
        self.acc.clear();
        self.synth.clear();
        self.binder_at.clear();
        self.reps.clear();
        self.kind_cache.clear();
        self.anchors.clear_keep_capacity();
        self.open.clear();
        self.open_anchors.clear();
        self.log.clear();
        self.diffs.clear();
        self.exits.clear();
        self.edge_buf.clear();
        self.touched.clear();
        self.freezes.clear();
        self.steps.clear();
        self.scope_slots.clear();
        self.step_scopes.clear();
        self.owners.clear();
        self.owner_buf.clear();
        self.retained_owners.clear();
        self.reached_temps.clear();
        self.entry_setup.clear();
        self.direct_args.clear();
        self.scalar_calls.clear();
        self.call_scratch.truncate(4);
        self.instance_rows.clear();
        self.instance_args.clear();
        self.frames.clear();
        self.joins.clear();
        self.drop_types.clear();
        self.static_fns.clear();
        self.flow_literals.clear();
        self.local_flow_holds.clear();
        self.anchor_path.clear();
        self.callable_signatures.clear();
        self.callable_reps.clear();
        self.callable_regions.clear();
        self.map_entries.clear();
        self.key_functions.clear();
        self.key_args.clear();
        if self.e.recycled_cx.is_none() {
            self.e.recycled_cx = Some(CxScratch {
                local: self.t.into_scratch(),
                type_limits: self.type_limits.into_scratch(),
                vars: self.vars,
                acc: self.acc,
                synth: self.synth,
                binder_at: self.binder_at,
                reps: self.reps,
                kind_cache: self.kind_cache,
                anchors: self.anchors,
                open: self.open,
                open_anchors: self.open_anchors,
                side_buffers: self.side_buffers,
                log: self.log,
                diffs: self.diffs,
                exits: self.exits,
                edge_buf: self.edge_buf,
                touched: self.touched,
                freezes: self.freezes,
                steps: self.steps,
                scope_slots: self.scope_slots,
                step_scopes: self.step_scopes,
                owners: self.owners,
                owner_buf: self.owner_buf,
                retained_owners: self.retained_owners,
                reached_temps: self.reached_temps,
                entry_setup: self.entry_setup,
                direct_args: self.direct_args,
                scalar_calls: self.scalar_calls,
                call_scratch: self.call_scratch,
                instance_rows: self.instance_rows,
                instance_args: self.instance_args,
                frames: self.frames,
                joins: self.joins,
                drop_types: self.drop_types,
                static_fns: self.static_fns,
                flow_literals: self.flow_literals,
                local_flow_holds: self.local_flow_holds,
                anchor_path: self.anchor_path,
                callable_signatures: self.callable_signatures,
                callable_reps: self.callable_reps,
                callable_regions: self.callable_regions,
                map_entries: self.map_entries,
                key_functions: self.key_functions,
                key_args: self.key_args,
            });
        }
        out
    }

    /// MEM-4: whether `callee` takes a writer and returns a `Result`, read from its
    /// declared signature or, for a local callable, its type.
    pub(super) fn writer_call(&self, callee: NodeId) -> bool {
        self.writer_call_target(self.call_target(callee))
    }

    pub(super) fn writer_call_target(&self, target: Option<&'c Target>) -> bool {
        match target {
            Some(Target::Definition(id)) => match self.p.by_definition[id.0 as usize].as_ref() {
                Some(Def::Fn(f)) => self.p.fn_flags(*f as usize) & crate::FN_WRITER_CALL != 0,
                _ => false,
            },
            Some(&Target::Binder(b)) => {
                let writer = |ty: TyId| {
                    matches!(self.t.kind(ty), TyKind::Adt(d, _)
                        if self.p.decls[d.index()].role == Some(Role::Writer))
                };
                let result = |ty: TyId| {
                    matches!(self.t.kind(ty), TyKind::Adt(d, _)
                        if is_core_prelude(&self.p.decls[d.index()].path, &["Result"]))
                };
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
}

impl<'c, 'a, 'e> Cx<'c, 'a, 'e> {
    pub(super) fn new(p: &'c Program<'a>, f: usize, e: &'e mut Emitter) -> Self {
        crate::cost_scope!("phase", "body setup");
        let fd = &p.fns[f];
        p.prepare_item_uses(fd.at);
        let item = p.item(fd.at);
        let info = &p.items[fd.at.module as usize][fd.at.item as usize];
        let refused = !info.resolution.diagnostics.is_empty() || item.range.has_errors;
        let ir_item = e.item(&fd.path);
        let b = e.recycled_body.take().unwrap_or_default();
        let mut s = e.recycled_cx.take().unwrap_or_default();
        let binders = info.resolution.binders.len();
        s.binder_at.reserve(binders);
        for b in &info.resolution.binders {
            s.binder_at
                .insert((b.site.span.start, b.site.span.end), b.id);
        }
        s.vars.resize(binders, None);
        s.acc.resize(
            binders,
            Acc {
                avail: Avail::Live,
                at: None,
                count: 0,
                merge: 0,
                edge: 0,
                descriptor: None,
                anchors: 0,
            },
        );
        s.synth
            .resize((item.range.nodes.end - item.range.nodes.start) as usize, 0);
        let uses = info.uses.get().expect("prepared item uses").as_slice();
        Cx {
            p,
            at: fd.at,
            item,
            resolution: &info.resolution,
            uses,
            node_start: item.range.nodes.start,
            fd: std::borrow::Cow::Borrowed(fd),
            definition: f,
            header: item.root,
            params: fd.generics.iter().map(|g| g.bounds).collect(),
            t: Local::with_program_scratch(p, s.local),
            type_limits: type_limits::TypeLimits::with_scratch(p, s.type_limits),
            e,
            b,
            versioned: false,
            steps_in_source: !fd.path.package_is("core", "1"),
            func: None,
            static_fns: s.static_fns,
            descriptor_recipes: Default::default(),
            flow_literals: s.flow_literals,
            shared_flow_holds: p.flow_holds.get_or_init(|| {
                (0..p.types.len())
                    .map(|_| std::sync::OnceLock::new())
                    .collect()
            }),
            local_flow_holds: s.local_flow_holds,
            drop_types: s.drop_types,
            growth: growth::Growth::default(),
            emitted: None,
            ir_item,
            generated: false,
            cur: None,
            open: s.open,
            open_anchors: s.open_anchors,
            side_buffers: s.side_buffers,
            // Keep checking independent constructs without emitting through
            // unresolved types, patterns or captures.
            broken: refused,
            node: item.root,
            halted: None,
            vars: s.vars,
            log: s.log,
            diffs: s.diffs,
            exits: s.exits,
            edge_buf: s.edge_buf,
            acc: s.acc,
            touched: s.touched,
            merges: 0,
            edges_seen: 0,
            born: 0,
            dead: false,
            freezes: s.freezes,
            steps: s.steps,
            resolved_operand: None,
            stepped_temporary: None,
            mapped_error: None,
            depth: 0,
            synth_ty: UNIT,
            tail_ty: UNIT,
            scope_slots: s.scope_slots,
            writer_sites: None,
            step_scopes: s.step_scopes,
            copies: vec![],
            allocations: vec![],
            has_work_code: false,
            numeric_sites: vec![],
            nested: Default::default(),
            generated_ordinals: Default::default(),
            call_seq: 0,
            column_mut: false,
            column_drains: Vec::new(),
            direct_call: None,
            direct_args: s.direct_args,
            scalar_calls: s.scalar_calls,
            callable_signatures: s.callable_signatures,
            callable_reps: s.callable_reps,
            callable_regions: s.callable_regions,
            closure_header_params: vec![],
            callable_type_depth: 0,
            map_entries: s.map_entries,
            key_functions: s.key_functions,
            key_args: s.key_args,
            #[cfg(test)]
            key_metadata_builds: 0,
            patterns: patterns::Patterns::default(),
            call_scratch: s.call_scratch,
            diagnostic_callee: None,
            discovery: calls::inference::DiscoveryState::default(),
            joining: None,
            array_parts: vec![],
            instance_rows: s.instance_rows,
            instance_args: s.instance_args,
            binder_at: s.binder_at,
            frames: s.frames,
            joins: s.joins,
            synth: s.synth,
            waited: false,
            entry: fd.is_test || p.entry.as_ref() == Some(&fd.path),
            dest: None,
            return_place: None,
            returned_local: None,
            destination: None,
            wrapping: None,
            clone_to: None,
            reps: s.reps,
            kind_cache: s.kind_cache,
            closed_type_facts: p.closed_type_facts.get_or_init(|| {
                (0..p.types.len())
                    .map(|_| ClosedTypeFacts::default())
                    .collect()
            }),
            owners: s.owners,
            owner_buf: s.owner_buf,
            retained_owners: s.retained_owners,
            reached_temps: s.reached_temps,
            entry_setup: s.entry_setup,
            epoch: 0,
            fail_cache: None,
            failing: false,
            edge: None,
            pending: None,
            out: CoreCheck::default(),
            capture_frame: None,
            enclosing_frame: None,
            inherited_refusal: refused,
            has_callback_parameters: false,
            frame_level: 0,
            descriptors: closures::Descriptors::default(),
            anchors: s.anchors,
            anchor_path: s.anchor_path,
            frame_binders: None,
            frame_slots: HashMap::default(),
            frame_string_copies: Vec::new(),
            asserts: Default::default(),
        }
    }
}
