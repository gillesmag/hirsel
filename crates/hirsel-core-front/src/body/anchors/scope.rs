use super::*;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn close_scope(
        &mut self,
        start: usize,
        freezes: usize,
        n: NodeId,
        value: TyId,
    ) {
        let d = self.depth;
        let tail = self.type_kind(value) != Kind::Scoped;
        let scalar_view = !tail && !self.anchor_storage(value);
        self.unfreeze(freezes, |h| {
            let ends = h == Hold::View(Extent::Block(d))
                || h == Hold::Lent(d)
                || tail && h == Hold::View(Extent::Temp);
            (!ends).then_some(h)
        });
        if !self.dead {
            for i in start..self.scope_slots.len() {
                let s = self.scope_slots[i];
                let v = self.var(s);
                if !matches!(v.avail, Avail::Live | Avail::Maybe) || v.lent.len != 0 {
                    continue;
                }
                let copies = self.copies(v.ty);
                if !copies || v.holds != 0 && !self.is_view(v.ty) {
                    self.check_holds_skipping(
                        Place::whole(s),
                        Act::Write,
                        self.close_brace(n),
                        |i, f| {
                            copies
                                && (!f.storage
                                    || scalar_view
                                        && i >= freezes
                                        && f.hold == Hold::View(Extent::Temp))
                        },
                    );
                }
            }
        }
        self.scope_slots.truncate(start);
    }

    pub(in crate::body) fn local_place_anchor(
        &mut self,
        fact: Fact,
        scope: usize,
        value: TyId,
    ) -> Option<u32> {
        let mut roots = std::mem::take(&mut self.anchors.left);
        roots.clear();
        self.anchors.collect(fact, &mut roots);
        // A copyable aggregate can also back a view that would outlive the slot.
        let local = roots.iter().find_map(|root| match root {
            Root::Place(place, storage) if self.scope_slots[scope..].contains(&place.slot) => {
                let v = self.var(place.slot);
                (matches!(v.avail, Avail::Live | Avail::Maybe)
                    && (!self.copies(v.ty)
                        || *storage && self.anchor_storage(value) && !self.is_view(v.ty))
                    && v.lent.len == 0)
                    .then_some(place.slot)
            }
            _ => None,
        });
        self.anchors.left = roots;
        local
    }
}
