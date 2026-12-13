use super::*;

impl FunctionEmitter<'_> {
    /// The public symbol of a body with a private convention (`private_suffix`):
    /// the status ABI, with its destination, that exports and indirect calls use.
    pub(in crate::core) fn public_wrapper(
        &mut self,
        name: &str,
        sig: &Signature,
        roles: Option<&hirsel_core_ir::roles::Facts>,
        facts: bool,
        debug: Option<(usize, usize)>,
        has_status: bool,
    ) {
        self.debug_location = debug.map(|(_, location)| location);
        // The private body owns the law observation. Forwarding its raised
        // status through the public ABI must not leave that call a second time.
        self.law = None;
        self.view_invariants.clear();
        self.scoped = hirsel_core_ir::extent::ScopedSlots::none(0);
        self.live = None;
        self.next = 0;
        self.has_status = true;
        let private = self.abi.clone();
        let layouts = &self.analyses.unwrap().call_layouts;
        self.abi = Return::for_signature(self.abi.target, sig, layouts, true);
        let (params, locals) = self
            .abi
            .parameters(sig, layouts, facts, |p| self.place_layout(p).0);
        let attrs = FnAttrs {
            // Calls from other definition units use this entry. Its explicit
            // context and result parameters give it its own carrier indices.
            carriers: carriers(
                self.module,
                self.recipes,
                roles,
                (self.function.unwrap(), self.body),
                sig,
                &locals,
            ),
            ..FnAttrs::public_wrapper(self.level, debug.map(|(scope, _)| scope))
        };
        let signature = self.abi.signature(params);
        self.sink.begin_function(name, &signature, &locals, &attrs);
        context_reg::enter(self.sink, self.abi.target);
        let cold = private.cold_result().map(|ok| self.cold_slot(ok));
        let args = signature
            .params
            .into_iter()
            .zip(locals)
            .skip(usize::from(self.abi.indirect))
            .filter(|(_, local)| *local != Local::CONTEXT)
            .filter_map(|(param, local)| {
                let value = if local == Local::DEST && private.ok.is_some() {
                    cold.clone()?
                } else {
                    local.into()
                };
                Some((Parameter::extended(param.ty, param.extension), value))
            })
            .collect();
        let callee = Value::global(format!("{name}{}", private.suffix(has_status)));
        let mut values = self.invoke(&private, &callee, args, &CallAttrs::default());
        context_reg::leave(self.sink, self.abi.target);
        let Some(ok) = private.ok else {
            if has_status {
                self.return_abi_values(&values);
            } else {
                self.return_values(&values);
            }
            self.sink.end_function();
            return;
        };
        let dest = Local::DEST.into();
        if let Some(cold) = cold {
            self.receive_ok(ok, values, &cold, &dest, has_status, None);
        } else {
            self.receive_status(&mut values, has_status, None);
            self.store_result(ok.ok, Some(ok), &dest, &values);
        }
        self.return_values(&[]);
        self.sink.end_function();
    }

    /// Emit the public wrapper for an owned body, or record a hidden foreign
    /// declaration when the body was only imported (`available_externally`).
    pub(in crate::core) fn emit_public_wrapper(
        &mut self,
        foreign: &mut Foreign,
        name: &str,
        sig: &Signature,
        roles: Option<&hirsel_core_ir::roles::Facts>,
        debug: Option<&sites::DebugFunction>,
    ) {
        let imported = self
            .function
            .and_then(|f| self.analyses.unwrap().imported.get(f.index()))
            .copied()
            .unwrap_or(false);
        if imported {
            let layouts = &self.analyses.unwrap().call_layouts;
            let public = Return::for_signature(self.abi.target, sig, layouts, true);
            let (params, _) =
                public.parameters(sig, layouts, self.facts, |p| self.place_layout(p).0);
            let mut attrs = FnAttrs::public_wrapper(self.level, None);
            attrs.linkage = Linkage::Hidden;
            foreign.insert(name.to_owned(), (public.signature(params), attrs));
        } else {
            self.public_wrapper(
                name,
                sig,
                roles,
                self.facts,
                debug.and_then(|d| d.wrapper),
                self.has_status,
            );
        }
    }
}
