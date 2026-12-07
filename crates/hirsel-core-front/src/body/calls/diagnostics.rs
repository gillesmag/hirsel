use super::*;

impl Cx<'_, '_, '_> {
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
            self.push_refusal(
                refusal("LANG-11", self.p.site_span(self.at, at), message)
                    .with_comparison(count(written), count(k))
                    .with_detail(RefusalDetail::MissingArguments { parameters }),
            );
        } else {
            self.refuse_arity_at(at, written, k, message);
        }
    }
}
