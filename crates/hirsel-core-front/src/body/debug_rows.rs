//! The rows a body's debug map is derived from (docs/debug-bundle.md).
use super::*;

impl Cx<'_, '_, '_> {
    /// Complete the body's debug rows: its statements in source order, each
    /// once. A generated body has none.
    pub(super) fn debug_rows(&mut self) {
        if self.generated {
            self.b.debug = hirsel_core_ir::debug_bundle::DebugRows::default();
            return;
        }
        let statements = &mut self.b.debug.statements;
        statements.sort_unstable_by_key(|a| (a.start, std::cmp::Reverse(a.end)));
        statements.dedup();
    }

    /// A row for each binding this body declared. A nested body's types are
    /// in its parent's arena, which it holds only while it is lowered, so its
    /// rows are made when its source is lowered and not when it is finished.
    pub(super) fn debug_bindings(&mut self) {
        if self.generated {
            return;
        }
        let item = self.ir_item;
        let anchor = |start, end| Anchor { item, start, end };
        let binders = &self.p.items[self.at.module as usize][self.at.item as usize]
            .resolution
            .binders;
        if binders.is_empty() {
            return;
        }
        let scopes = self.compute_binder_scopes(binders);
        let mut shown_cache: HashMap<TyId, String> = HashMap::default();
        let mut bindings = Vec::with_capacity(binders.len());
        for (id, binder) in binders.iter().enumerate() {
            let Some(var) = self.vars[id] else { continue };
            let declared = binder.site.span;
            let ty = if let Some(s) = scalar_kind(var.ty) {
                s.name().to_owned()
            } else if let Some(cached) = shown_cache.get(&var.ty) {
                cached.clone()
            } else {
                let s = self.shown(var.ty);
                shown_cache.insert(var.ty, s.clone());
                s
            };
            let (start, end) = scopes[id];
            bindings.push(hirsel_core_ir::debug_bundle::DebugBinding {
                name: self.slot_name(id as u32).to_owned(),
                ty,
                location: match var.binding {
                    Binding::Value(value) => {
                        value.map(hirsel_core_ir::debug_bundle::DebugLocation::Value)
                    }
                    Binding::Slot(address) => {
                        address.map(hirsel_core_ir::debug_bundle::DebugLocation::Address)
                    }
                },
                declared: anchor(declared.start, declared.end),
                scope: anchor(start, end),
            });
        }
        self.b.debug.bindings = bindings;
    }

    /// Compute the binding scope `(start, end)` for every active binder in a single
    /// linear pass over the item's AST nodes (using a small scope stack) instead of
    /// descending from `self.header` once per binder.
    fn compute_binder_scopes(&self, binders: &[hirsel_core_resolve::Binder]) -> Vec<(u32, u32)> {
        let mut out = vec![(0u32, 0u32); binders.len()];
        let mut active: Vec<(u32, u32, usize)> = Vec::new();
        for (id, binder) in binders.iter().enumerate() {
            if self.vars[id].is_some() {
                let s = binder.site.span;
                active.push((s.start, s.end, id));
            }
        }
        if active.is_empty() {
            return out;
        }
        active.sort_unstable_by_key(|&(start, end, _)| (start, end));
        let header_end = self.span(self.header).end;
        // Stack of `(node, scope_start_override, scope_end, range_start, range_end)`
        // mirrors `scope()`: descending into children whose span encloses `declared`.
        let mut idx = 0usize;
        self.walk_scopes(self.header, None, header_end, &active, &mut idx, &mut out);
        // Any remaining active binder not matched by preorder falls back to `scope()`.
        while idx < active.len() {
            let (s, e, id) = active[idx];
            out[id] = self.scope(Span { start: s, end: e });
            idx += 1;
        }
        out
    }

    fn walk_scopes(
        &self,
        node: NodeId,
        let_start: Option<u32>,
        scope_end: u32,
        active: &[(u32, u32, usize)],
        idx: &mut usize,
        out: &mut [(u32, u32)],
    ) {
        let node_span = self.span(node);
        // Advance past binders before this node? They were handled by ancestors.
        for &kid in self.kids(node) {
            if *idx >= active.len() {
                return;
            }
            let kid_span = self.span(kid);
            // Any binder starting before `kid_span.start` belongs to `node` itself.
            while *idx < active.len() && active[*idx].0 < kid_span.start {
                let (_, end, id) = active[*idx];
                let start = let_start.unwrap_or(end);
                out[id] = (start, scope_end.max(end).max(start));
                *idx += 1;
            }
            if *idx >= active.len() {
                return;
            }
            let (b_start, b_end, _) = active[*idx];
            if kid_span.start <= b_start && b_end <= kid_span.end {
                let (next_let, next_end) = self.binding_scope(kid, let_start, scope_end);
                self.walk_scopes(kid, next_let, next_end, active, idx, out);
            }
        }
        while *idx < active.len() && active[*idx].1 <= node_span.end {
            let (_, end, id) = active[*idx];
            let start = let_start.unwrap_or(end);
            out[id] = (start, scope_end.max(end).max(start));
            *idx += 1;
        }
    }

    /// Enter a child as in resolution: match/loop inputs, let initializers, and
    /// the `else` of a failed pattern see only the enclosing bindings.
    fn binding_scope(&self, node: NodeId, start: Option<u32>, end: u32) -> (Option<u32>, u32) {
        let kids = self.kids(node);
        let stop = self.span(node).end;
        match self.kind(node) {
            NodeKind::For | NodeKind::ForTake => (Some(self.span(kids[1]).end), stop),
            NodeKind::If if self.kind(kids[0]) == NodeKind::ConditionLet => {
                (None, self.span(kids[1]).end)
            }
            NodeKind::Region => (Some(self.span(kids[0]).start), stop),
            NodeKind::ConditionLet => (Some(self.span(kids[1]).end), end),
            NodeKind::Arm => (Some(self.span(kids[0]).end), stop),
            NodeKind::Block
            | NodeKind::Closure
            | NodeKind::ScopedClosure
            | NodeKind::If
            | NodeKind::While
            | NodeKind::Loop => (None, stop),
            NodeKind::Let | NodeKind::LetMut => (Some(stop), end),
            _ => (start, end),
        }
    }

    /// The source range in which a name declared at `declared` is bound. It
    /// ends with the innermost block, match arm, closure, loop or conditional
    /// that holds the declaration, or with the item for a parameter. It starts
    /// after the `let` statement that declares the name, or after the name
    /// itself where a pattern or parameter binds it.
    fn scope(&self, declared: Span) -> (u32, u32) {
        let mut node = self.header;
        let mut start = None;
        let mut end = self.span(node).end.max(declared.end);
        'descend: loop {
            for &kid in self.kids(node) {
                let span = self.span(kid);
                if span.start <= declared.start && declared.end <= span.end {
                    (start, end) = self.binding_scope(kid, start, end);
                    node = kid;
                    continue 'descend;
                }
            }
            let start = start.unwrap_or(declared.end);
            return (start, end.max(start));
        }
    }
}
