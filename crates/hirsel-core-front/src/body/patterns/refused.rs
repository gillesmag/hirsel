//! Recovery from refused patterns: every binder a refused pattern writes is still
//! declared, as an error binder, so its later uses refuse and build nothing more.
use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// A refused pattern still binds every name it writes, each to an error binder
    /// (PROG-8): a later use refuses nothing more and assumes no declaration gap.
    pub(super) fn refused_pattern(&mut self, n: NodeId) -> u32 {
        let mut binders = Vec::new();
        self.refused_binders(n, &mut binders);
        let fields = self.pattern_fields(binders.len());
        for (i, b) in binders.into_iter().enumerate() {
            let p = self.pat_push(n, ERROR, Head::Bind(b, Mode::Refused), PoolRange::EMPTY);
            self.patterns.fields[fields.start as usize + i] = p;
        }
        self.pat_push(n, ERROR, Head::Any, fields)
    }
    /// Refuse a constructor pattern whose target does not name a visible constructor of
    /// the scrutinee's type `d`, and return whether it did. A contextual variant is
    /// selected from that type alone (LANG-7), so a visible type that declares no variant
    /// of that name leaves the name unresolved, whatever other type elsewhere declares it.
    pub(super) fn refused_constructor_target(
        &mut self,
        n: NodeId,
        path: NodeId,
        target: Option<Target>,
        d: DeclId,
    ) -> bool {
        let p: &'c Program<'a> = self.p;
        let decl = &p.decls[d.index()];
        let from = p.modules[self.at.module as usize].id;
        let tests = p
            .index
            .is_test_source(p.modules[self.at.module as usize].source);
        let shown = decl.representation_visible_from(p.index, from);
        let (visible, contextual) = match target {
            Some(Target::Definition(def)) => {
                (p.by_definition[def.0 as usize] == Some(Def::Type(d)), None)
            }
            Some(Target::ContextualConstructor { name, module }) => {
                let text = p.index.symbols.text(name);
                let declares = match &decl.body {
                    DeclBody::Variant(cs) => cs.iter().any(|c| c.name == text),
                    DeclBody::Record(_) => decl.path.0.name == text,
                    DeclBody::Alias(_) => false,
                };
                if shown && !declares && self.patterns.in_alternative {
                    self.refuse(
                        "LANG-17",
                        n,
                        "the alternative needs a constructor of the scrutinee type",
                    );
                    return true;
                }
                if shown && !declares {
                    let message = format!("name `{text}` was not found");
                    self.push_refusal(
                        refusal("LANG-7", self.cause(path), message).with_unresolved(
                            text,
                            self.op_span(path),
                            NameScope::Variant(decl.path.clone()),
                        ),
                    );
                    return true;
                }
                self.out.constructor_types.insert(decl.path.clone());
                let visible = p
                    .index
                    .constructor_candidates(from, name, module, tests)
                    .any(|def| p.by_definition[def.0 as usize] == Some(Def::Type(d)));
                (visible, Some(text))
            }
            _ => (false, None),
        };
        if visible && shown {
            return false;
        }
        let mut refusal = refusal(
            "LANG-17",
            self.cause(n),
            "this constructor is not visible for the scrutinee's type",
        );
        if let Some(text) = contextual {
            refusal = refusal.with_unresolved(
                text,
                self.op_span(path),
                NameScope::Variant(decl.path.clone()),
            );
        }
        self.push_refusal(refusal);
        true
    }
    fn refused_binders(&self, n: NodeId, binders: &mut Vec<u32>) {
        if matches!(
            self.kind(n),
            NodeKind::BindPattern
                | NodeKind::TakePattern
                | NodeKind::TakeMutPattern
                | NodeKind::MutPattern
        ) && let Some(b) = self.binder(n)
            && !binders.contains(&b)
        {
            binders.push(b);
        }
        for &k in self.kids(n) {
            self.refused_binders(k, binders);
        }
    }
    /// The error binders of a refused pattern (`refused_pattern`).
    pub(super) fn bind_refused(&mut self, id: u32) {
        let fields = self.pat_fields(id);
        for i in 0..fields.len {
            let child = self.patterns.fields[(fields.start + i) as usize];
            if let Head::Bind(b, _) = self.pat_head(child) {
                self.error_binding(b, self.pat(child).site);
            }
        }
    }
    /// A refused binding declares an error binder, so using it refuses nothing more.
    pub(super) fn error_binding(&mut self, b: u32, site: NodeId) {
        if self.patterns.rebind {
            let var = self.vars[b as usize].as_mut().expect("guard binding");
            var.ty = ERROR;
            var.binding = Binding::Value(None);
        } else {
            self.declare(b, ERROR, Binding::Value(None), Origin::LetMut, site);
            self.scope_slots.push(b);
        }
    }
    pub(super) fn refuse_writable_takes(&mut self, id: u32) {
        if let Head::Bind(b, Mode::Take { writable: true }) = self.pat_head(id) {
            let site = self.pat(id).site;
            self.refuse(
                "LANG-17",
                site,
                "`take mut` is only allowed in an arm or condition pattern",
            );
            self.patterns.pats[id as usize - 1].head = Head::Bind(b, Mode::Refused);
        }
        let fields = self.pat_fields(id);
        for i in 0..fields.len {
            self.refuse_writable_takes(self.patterns.fields[(fields.start + i) as usize]);
        }
    }

    /// After a refused lend, the pattern's `mut` bindings (and, when it also takes, its
    /// `take` bindings) bind errors.
    pub(super) fn refuse_marks(&mut self, id: u32, takes: bool) {
        if id == 0 {
            return;
        }
        let i = id as usize - 1;
        if let Head::Bind(b, mode) = self.patterns.pats[i].head
            && (mode == Mode::Mut || takes && matches!(mode, Mode::Take { .. }))
        {
            self.patterns.pats[i].head = Head::Bind(b, Mode::Refused);
        }
        let fields = self.pat_fields(id);
        for k in 0..fields.len {
            self.refuse_marks(self.patterns.fields[(fields.start + k) as usize], takes);
        }
    }
}
