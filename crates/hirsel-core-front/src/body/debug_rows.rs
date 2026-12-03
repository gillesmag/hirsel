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
        let mut bindings = Vec::new();
        for (id, binder) in binders.iter().enumerate() {
            let Some(var) = self.vars[id] else { continue };
            let declared = binder.site.span;
            bindings.push(hirsel_core_ir::debug_bundle::DebugBinding {
                name: self.slot_name(id as u32).to_owned(),
                ty: self.shown(var.ty),
                location: match var.binding {
                    Binding::Value(value) => {
                        value.map(hirsel_core_ir::debug_bundle::DebugLocation::Value)
                    }
                    Binding::Slot(address) => {
                        address.map(hirsel_core_ir::debug_bundle::DebugLocation::Address)
                    }
                },
                declared: anchor(declared.start, declared.end),
                scope: {
                    let (start, end) = self.scope(declared);
                    anchor(start, end)
                },
            });
        }
        self.b.debug.bindings = bindings;
    }

    /// The source range in which a name declared at `declared` is bound. It
    /// ends with the innermost block, match arm, closure, loop or conditional
    /// that holds the declaration, or with the item for a parameter. It starts
    /// after the `let` statement that declares the name, or after the name
    /// itself where a pattern or parameter binds it.
    fn scope(&self, declared: Span) -> (u32, u32) {
        let mut node = self.header;
        let mut start = declared.end;
        let mut end = self.span(node).end.max(declared.end);
        'descend: loop {
            for &kid in self.kids(node) {
                let span = self.span(kid);
                if span.start <= declared.start && declared.end <= span.end {
                    match self.kind(kid) {
                        NodeKind::Block
                        | NodeKind::Arm
                        | NodeKind::Closure
                        | NodeKind::ScopedClosure
                        | NodeKind::For
                        | NodeKind::ForTake
                        | NodeKind::If
                        | NodeKind::While
                        | NodeKind::Loop => (start, end) = (declared.end, span.end),
                        NodeKind::Let | NodeKind::LetMut => start = span.end,
                        _ => {}
                    }
                    node = kid;
                    continue 'descend;
                }
            }
            return (start, end.max(start));
        }
    }
}
