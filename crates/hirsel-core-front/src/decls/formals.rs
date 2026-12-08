use super::*;
use hirsel_core_syntax::Span;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Generic {
    pub name: hirsel_core_syntax::Symbol,
    pub written_bounds: u16,
    pub bounds: u16,
    pub region: bool,
}

impl Program<'_> {
    pub(super) fn root_ty(&mut self, at: ItemRef, n: NodeId) -> TyId {
        let Some(site) = self.binder_site(at, n) else {
            return ERROR;
        };
        if let Some(root) = formal_root(self.item(at), n, site.span) {
            return self.types.intern(TyKind::Region(root));
        }
        self.refusals.push(refusal(
            "MEM-6",
            self.site(at, n),
            "a root names a region or view parameter",
        ));
        ERROR
    }

    pub(super) fn callable_formals(
        &self,
        pending: &[Pending],
    ) -> rustc_hash::FxHashMap<(ItemRef, Span), (Mode, TyId)> {
        pending
            .iter()
            .filter_map(|p| match *p {
                Pending::CallableFormal { at, node, mode, ty } => {
                    Some(((at, self.site(at, node).span), (mode, ty)))
                }
                _ => None,
            })
            .collect()
    }

    pub(super) fn binder_site(&self, at: ItemRef, node: NodeId) -> Option<Site> {
        let Target::Binder(b) = *self.target(at, node)? else {
            return None;
        };
        Some(
            self.items[at.module as usize][at.item as usize]
                .resolution
                .binders[b as usize]
                .site,
        )
    }
}

/// The formal selected by resolution, relative to the signature containing the use.
/// Parameter ordinals restart at each callable; depth counts only intervening callables.
pub(crate) fn formal_root(
    item: hirsel_core_syntax::Item<'_>,
    use_node: NodeId,
    declared: Span,
) -> Option<Root> {
    let mut result = None;
    let mut node = item.root;
    let used = item.tree.node(use_node).origin.span;
    loop {
        let kind = item.tree.node(node).kind;
        let callable = matches!(
            kind,
            NodeKind::CallableType | NodeKind::ScopedCallableType | NodeKind::OwnCallableType
        );
        if callable && let Some(Root::CallableParameter { depth, .. }) = &mut result {
            *depth += 1;
        }
        if node == item.root || callable {
            for &list in item.tree.children(node) {
                let group = item.tree.node(list).kind;
                if !matches!(group, NodeKind::Parameters | NodeKind::Generics) {
                    continue;
                }
                if let Some(i) = item
                    .tree
                    .children(list)
                    .iter()
                    .position(|&p| item.tree.node(p).origin.span == declared)
                {
                    result = Some(if group == NodeKind::Generics {
                        Root::Generic(i as u32)
                    } else if callable {
                        Root::CallableParameter {
                            depth: 0,
                            index: i as u32,
                        }
                    } else {
                        Root::Parameter(i as u32)
                    });
                }
            }
        }
        if node == use_node {
            return result;
        }
        node = *item.tree.children(node).iter().find(|&&child| {
            let span = item.tree.node(child).origin.span;
            span.start <= used.start && used.end <= span.end
        })?;
    }
}
