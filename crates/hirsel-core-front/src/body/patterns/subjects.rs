use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SubjectUse {
    Inspect,
    Consume,
    LetElse,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// A value used as a scrutinee is read in place. Only `take`, a destructuring
    /// let, or the selected arm's take bindings consume a source slot (OWN-15).
    pub(super) fn subject(&mut self, n: NodeId, how: SubjectUse, want: Option<Want>) -> Subject {
        let at = match self.place(n) {
            Ok(at) => at,
            Err(()) => {
                return Subject {
                    anchors: 0,
                    ty: ERROR,
                    value: None,
                    place: None,
                    address: None,
                    owned: false,
                    viewed: false,
                    writable: false,
                };
            }
        };
        if let Some(at) = at {
            self.out.counts.nodes += 1;
            self.out.counts.uses += 1;
            let borrowed_index = self.borrowed_index(at);
            let borrowed_place = how == SubjectUse::LetElse
                && !self.copies(at.ty)
                && (at.shared
                    || matches!(
                        self.var(at.place.slot).origin,
                        Origin::ViewParam | Origin::MutParam
                    ));
            let borrowed = borrowed_index || borrowed_place;
            if borrowed_index {
                self.use_place(at, Use::View(Hold::View(Extent::Temp)), n);
            } else if how != SubjectUse::Inspect && !borrowed_place {
                self.use_place(at, Use::Value, n);
            } else {
                self.need_live(at.place.slot, n);
                self.check_holds(at.place, Act::Read, n);
            }
            let value = if matches!(self.rep(at.ty), Ok(Rep::Place(_))) {
                self.place_ptr(at, n)
            } else {
                self.emit_place(at, n)
            };
            if let Some(w) = want {
                let actual = if borrowed && !matches!(self.t.kind(at.ty), TyKind::View(_)) {
                    self.t.mk(TyKind::View(at.ty))
                } else {
                    at.ty
                };
                self.coerce(actual, w, n);
            }
            let viewed = borrowed || matches!(self.t.kind(at.ty), TyKind::View(_));
            let mut ty = match self.t.kind(at.ty) {
                TyKind::View(t) => *t,
                _ => at.ty,
            };
            if !matches!(self.t.kind(ty), TyKind::Anchored(..))
                && self.type_kind(ty) == Kind::Region
            {
                // A bare stable parameter is a view for this call. Payloads retain
                // that view's anchor even when its region is not named in the type.
                let name = self.slot_name(at.place.slot);
                let root = self
                    .fd
                    .params
                    .iter()
                    .position(|p| self.p.index.symbols.text(p.name) == name)
                    .map_or(Root::Local(at.place.slot), |i| Root::Parameter(i as u32));
                let root = self.t.mk(TyKind::Region(root));
                ty = self.t.mk(TyKind::Anchored(ty, root));
            }
            let anchors = if self.anchor_tracked(at.ty) {
                self.anchor_read(at)
            } else {
                0
            };
            let writable = !at.shared
                && !matches!(self.t.kind(at.ty), TyKind::View(_))
                && self.type_kind(at.ty) != Kind::Region
                && self.var(at.place.slot).origin.writable();
            return Subject {
                anchors,
                ty,
                value,
                place: Some(at),
                address: None,
                owned: how != SubjectUse::Inspect && !viewed,
                viewed,
                writable,
            };
        }
        let scrutinee = (how == SubjectUse::Inspect).then(|| self.arm_value(n));
        let outer = std::mem::replace(&mut self.patterns.scrutinee_value, scrutinee);
        let (ty, value) = self.expr(n, want);
        self.patterns.scrutinee_value = outer;
        let viewed = matches!(self.t.kind(ty), TyKind::View(_));
        let ty = match self.t.kind(ty) {
            TyKind::View(t) => *t,
            _ => ty,
        };
        Subject {
            anchors: self.anchor_expression(n),
            ty,
            value,
            place: None,
            address: None,
            owned: !viewed,
            viewed,
            writable: false,
        }
    }
    /// Whether a written pattern has a `mut` binding, before it is typed.
    pub(super) fn writes_mut_binding(&self, n: NodeId) -> bool {
        self.kind(n) == NodeKind::MutPattern
            || self.kids(n).iter().any(|&k| self.writes_mut_binding(k))
    }
}
