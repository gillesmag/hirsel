use super::*;

fn mlkem_kernel_entry(caller: &DefPath, callee: &DefPath) -> bool {
    (caller.is_core("mlkem.seed_key")
        && (callee.is_core("mlkem_hash.expand_seed")
            || callee.is_core("mlkem_engine.generate_rows")))
        || (caller.is_core("mlkem.encap_into") && callee.is_core("mlkem_engine.encapsulate"))
        || (caller.is_core("mlkem.decap_into") && callee.is_core("mlkem_engine.decapsulate"))
}

impl Cx<'_, '_, '_> {
    pub(super) fn refuse_private_call(
        &mut self,
        callee: &crate::decls::FnDecl,
        at: NodeId,
    ) -> bool {
        if !callee.private_kernel
            || self.fd.private_kernel
            || mlkem_kernel_entry(&self.fd.path, &callee.path)
        {
            return false;
        }
        self.refuse(
            "CT-1",
            at,
            "private kernel calls require a checked private kernel",
        );
        true
    }

    pub(in crate::body) fn opaque_method_detail(
        &mut self,
        before: usize,
        callee: NodeId,
        n: NodeId,
        arity: usize,
    ) {
        let callee = self.cause(callee);
        let call = self.span(n);
        if let Some(r) = self.out.refusals[before..].last_mut()
            && r.primary == callee
            && let Some(RefusalDetail::OpaqueField {
                receiver_type,
                receiver,
                member,
            }) = r.detail.as_deref()
            && member.end == callee.span.end
        {
            r.detail = Some(Box::new(RefusalDetail::OpaqueMethod {
                receiver_type: receiver_type.clone(),
                receiver: *receiver,
                member: *member,
                call,
                arity,
            }));
        }
    }

    pub(in crate::body) fn shown_callee(&self, callee: DiagnosticCallee) -> String {
        use std::fmt::Write;
        let index = match callee {
            DiagnosticCallee::Named(index, ..) => index,
            DiagnosticCallee::Value(ty, _) => return self.shown(ty),
        };
        let function = &self.p.fns[index];
        let symbols = &self.p.index.symbols;
        let mut text = format!("{}(", function.path);
        for (i, parameter) in function.params.iter().enumerate() {
            if i != 0 {
                text.push_str(", ");
            }
            if parameter.bytes {
                text.push_str("bytes ");
            } else if parameter.mode != Mode::View {
                write!(text, "{} ", parameter.mode.keyword()).unwrap();
            }
            write!(
                text,
                "{}: {}",
                symbols.text(parameter.name),
                self.shown_in(parameter.ty, function)
            )
            .unwrap();
        }
        write!(text, ") -> {}", self.shown_in(function.result, function)).unwrap();
        if function.waits {
            text.push_str(" waits");
        }
        text
    }

    /// LANG-18: a mapper takes its one argument, the error payload, by `take`.
    pub(in crate::body) fn mapper_mode(&mut self, n: NodeId, mode: Option<Mode>) -> bool {
        if !self.mapped_error.is_some_and(|(node, ..)| node == n) {
            return true;
        }
        if let Some(mode) = mode
            && mode != Mode::Take
        {
            let message = "a `?=>` mapper takes the error payload by `take`";
            self.refuse_compared("LANG-18", n, mode.keyword(), "take", message);
            return false;
        }
        true
    }

    pub(super) fn refuse_explicit_callee(&mut self, head: NodeId) {
        self.refuse_at(
            "LANG-12",
            self.op_span(head),
            "explicit type arguments require a named generic function",
        );
    }

    pub(in crate::body) fn seed_call(
        &mut self,
        f: usize,
        head: NodeId,
        types: &[NodeId],
        scratch: &mut CallScratch,
    ) -> bool {
        let g = &self.p.fns[f];
        scratch.found.clear();
        scratch.found.resize(g.generics.len(), None);
        scratch.checked.clear();
        scratch.checked.resize(g.generics.len(), false);
        if types.is_empty() {
            return true;
        }
        let count = g.generics.iter().filter(|g| !g.region).count();
        if count == 0 {
            self.refuse_explicit_callee(head);
            return false;
        }
        if types.len() != count {
            let at = types
                .get(count)
                .map_or_else(|| self.close_brace(head), |&n| self.span(n));
            self.refuse_compared_at(
                "LANG-12",
                at,
                types.len().to_string(),
                count.to_string(),
                format!("expected {count} type arguments"),
            );
            return false;
        }
        for ((slot, _), &site) in g
            .generics
            .iter()
            .enumerate()
            .filter(|(_, g)| !g.region)
            .zip(types)
        {
            let ty = self.ty(site);
            if ty == ERROR {
                return false;
            }
            scratch.found[slot] = Some(ty);
            let before = self.out.refusals.len();
            self.determined(f, &scratch.found, &mut scratch.checked, site, site);
            if let Some(r) = self.out.refusals.get_mut(before) {
                if let Some(callee) = r.callee.as_deref_mut() {
                    callee.formal = Some(slot as u32);
                }
                return false;
            }
        }
        true
    }

    pub(super) fn refuse_missing_call_arguments(
        &mut self,
        n: NodeId,
        g: &crate::decls::FnDecl,
        written: usize,
    ) {
        let missing = g.params[written..]
            .iter()
            .find_map(|q| match self.t.kind(q.ty) {
                TyKind::Adt(d, _) if crate::layout::handle(&self.p.decls[d.index()]) => {
                    Some(self.p.decls[d.index()].path.0.name.clone())
                }
                _ => None,
            });
        if let Some(name) = missing {
            self.refuse_missing_capability(self.close_brace(n), name);
            return;
        }
        let k = g.params.len();
        let message = format!("expected {k} arguments");
        let omitted = &g.params[written..];
        let at = self.close_brace(n);
        if omitted
            .iter()
            .all(|parameter| parameter.mode == Mode::View && !parameter.bytes)
        {
            let parameters = omitted
                .iter()
                .map(|parameter| self.p.index.symbols.text(parameter.name).to_owned())
                .collect();
            let count = |count| crate::decls::counted(count, "argument");
            let mut row = refusal("LANG-11", self.p.site_span(self.at, at), message)
                .with_comparison(count(written), count(k))
                .with_detail(RefusalDetail::MissingArguments { parameters });
            self.basic_evidence(
                &mut row,
                hirsel_core_resolve::comparison::Difference::Arity,
                Some(written as u32),
            );
            self.push_refusal(row);
        } else {
            self.refuse_arity_at(at, written, k, message);
        }
    }
}
