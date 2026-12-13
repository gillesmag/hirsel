//! An install into a place whose old value runs code when cleaned moves the old
//! value aside and finalizes it afterwards, so a failing finalizer leaves the new
//! value in place.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::body) struct Saved {
    address: AddressId,
    id: TypeId,
    flag: Option<AddressId>,
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    /// `None`: clean the old value before the install as usual; `Some(None)`: there is none.
    pub(in crate::body) fn save_old(
        &mut self,
        q: u32,
        whole: bool,
        address: AddressId,
        ty: TyId,
        n: NodeId,
    ) -> Option<Option<Saved>> {
        let id = self.drop_id(ty)?;
        if !self.live() || !self.e.runs_code(id) {
            return None;
        }
        let v = self.var(q);
        let guard = match (whole, v.own) {
            (true, Some(own)) => match v.avail {
                Avail::Live => None,
                Avail::Maybe => Some(own.flag),
                _ => return Some(None),
            },
            _ if v.avail == Avail::Live => None,
            _ => return Some(None),
        };
        let to = self.new_slot(PlaceTy::Declared(id), n);
        let move_aside = |cx: &mut Self| {
            cx.inst(
                Inst::Copy {
                    to,
                    from: address,
                    len: hirsel_core_ir::CopyLen::Whole,
                    transfer: Transfer::Move,
                },
                n,
            );
        };
        let Some(guard) = guard else {
            move_aside(self);
            return Some(Some(Saved {
                address: to,
                id,
                flag: None,
            }));
        };
        // A maybe-live old value is moved aside only under its own flag, so a
        // moved-out slot's bytes are never read; the aside place takes a flag of
        // its own for its finalizer (OWN-18).
        let flag = self.new_flag(false, n)?;
        let on = self.read_bits(guard, Ty::Scalar(Scalar::Bool), n);
        let yes = self.new_block(&[]);
        let next = self.new_block(&[]);
        let (ye, ne) = (self.edge(yes, &[]), self.edge(next, &[]));
        self.end(
            Terminator::Branch {
                condition: on,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(yes);
        move_aside(self);
        self.store_flag(flag, true, n);
        self.jump(next, &[], n);
        self.start(next);
        Some(Some(Saved {
            address: to,
            id,
            flag: Some(flag),
        }))
    }
    pub(in crate::body) fn finalize_old(&mut self, saved: Saved, n: NodeId) {
        if !self.live() {
            return;
        }
        let base = AddressBase::Address(saved.address);
        let Some(flag) = saved.flag else {
            self.emit_drop(base, saved.id, n);
            return;
        };
        let on = self.read_bits(flag, Ty::Scalar(Scalar::Bool), n);
        let yes = self.new_block(&[]);
        let next = self.new_block(&[]);
        let (ye, ne) = (self.edge(yes, &[]), self.edge(next, &[]));
        self.end(
            Terminator::Branch {
                condition: on,
                yes: ye,
                no: ne,
            },
            Some(n),
        );
        self.start(yes);
        self.emit_drop(base, saved.id, n);
        self.jump(next, &[], n);
        self.start(next);
    }
}
