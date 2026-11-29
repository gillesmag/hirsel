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
    fn refused_binders(&self, n: NodeId, binders: &mut Vec<u32>) {
        if matches!(
            self.kind(n),
            NodeKind::BindPattern | NodeKind::TakePattern | NodeKind::MutPattern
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
    /// After a refused lend, the pattern's `mut` bindings (and, when it also takes, its
    /// `take` bindings) bind errors.
    pub(super) fn refuse_marks(&mut self, id: u32, takes: bool) {
        if id == 0 {
            return;
        }
        let i = id as usize - 1;
        if let Head::Bind(b, mode) = self.patterns.pats[i].head
            && (mode == Mode::Mut || takes && mode == Mode::Take)
        {
            self.patterns.pats[i].head = Head::Bind(b, Mode::Refused);
        }
        let fields = self.pat_fields(id);
        for k in 0..fields.len {
            self.refuse_marks(self.patterns.fields[(fields.start + k) as usize], takes);
        }
    }
}
