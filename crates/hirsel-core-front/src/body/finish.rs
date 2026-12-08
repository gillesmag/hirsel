use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn finish(mut self) -> CoreCheck {
        crate::cost_scope!("phase", "body finish");
        self.editor_bindings();
        self.out.flow.waits = self.fd.waits;
        // The resolver's and the declarations' refusals of this item are reported.
        let item = self.p.site(self.at, self.header);
        let refused = self.inherited_refusal
            || !self.out.refusals.is_empty()
            || self.out.resource_refusal.is_some()
            || self
                .p
                .refusals
                .iter()
                .any(|r| (r.primary.module, r.primary.item) == (item.module, item.item));
        // PROG-8: a refused definition is never built, so none of its constructs is a
        // gap in the build; a gap there only restates the refusal.
        if refused {
            self.out.gaps.clear();
        }
        if let Some(n) = self.halted
            && !refused
            && self.out.gaps.is_empty()
            && let site = self.p.site(self.at, n)
        {
            self.out.gaps.push(Gap::new(site, SILENT_HALT));
            self.broken = true;
        }
        let b = &self.b;
        let size = |n: usize, s: usize| (n * s) as u64;
        self.out.counts.bytes = size(b.values.len(), size_of::<Ty>())
            + size(b.slots.len(), size_of::<PlaceTy>())
            + size(b.addresses.len(), size_of::<AddressInfo>())
            + size(b.blocks.len(), size_of::<Block>())
            + size(b.terminators.len(), size_of::<Terminator>())
            + size(b.insts.len(), size_of::<Inst>())
            + size(b.inst_anchors.len(), size_of::<Option<Anchor>>())
            + size(b.calls.len(), size_of::<CallSite>())
            + size(b.edges.len(), size_of::<Edge>())
            + size(b.pools.values.len(), size_of::<ValueId>())
            + size(b.pools.args.len(), size_of::<Arg>());
        if !self.broken
            && let Some(f) = self.func
        {
            self.block_order();
            self.debug_rows();
            if self.fd.generics.is_empty() {
                patterns::erase_arms(&self.e.module.types, &mut self.b, &self.patterns.erasures);
                scalar_abi::finish_closed(&self.e.module, &mut self.b, self.has_work_code);
            }
            if self.fd.checks_private_operands() {
                let checked = |path: &DefPath| {
                    self.p
                        .fns
                        .iter()
                        .any(|callee| callee.checks_private_operands() && &callee.path == path)
                };
                if let Err(message) = hirsel_core_ir::wf::private_kernel::check(
                    &self.e.module,
                    &self.b,
                    &self.e.module.signatures[self.e.module.functions[f.index()].signature.index()],
                    checked,
                ) {
                    self.refuse("CT-1", self.header, message);
                    return self.out;
                }
            }
            let sig_has_vectors = self.e.module.signatures
                [self.e.module.functions[f.index()].signature.index()]
            .has_vectors();
            let body_has_vectors = self.b.values.iter().any(|t| matches!(t, Ty::Vector(_)));
            let function = &mut self.e.module.functions[f.index()];
            function.versioned |= self.versioned || sig_has_vectors || body_has_vectors;
            function.cold = self.fd.cold;
            function.body = Some(std::mem::take(&mut self.b));
            if let Some(sig) = self.emitted {
                self.e.install_source_signature(f, sig);
            }
            self.out.function = Some(f);
            if !self.fd.generics.is_empty() {
                self.e.generic_rows.insert(f);
                let template = self.take_template(f);
                self.out.template = Some(template);
            }
        }
        self.recycle_scratch()
    }
}
