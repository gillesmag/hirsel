use super::*;

impl Emitter {
    pub(super) fn held_bytes(&mut self, p: &Program, id: TypeId) -> Option<u64> {
        let mark = self.module.types.len();
        self.recipe(p, id, mark)?;
        let recipe = &self.recipes[id.index()];
        held_size(self.module.types[id.index()].repr, recipe, false).ok()
    }
}

impl<'c, 'a, 'e> Cx<'c, 'a, 'e> {
    pub(super) fn frame_ceiling(&mut self) {
        if !self.steps_in_source {
            return;
        }
        let ceiling = hirsel_core_layout::stack::FRAME_CEILING as u64;
        let mut bytes = 0u64;
        for i in 0..self.b.slots.len() {
            bytes = bytes.saturating_add(match self.b.slots[i] {
                PlaceTy::Value(Ty::Ptr(_)) => 8,
                PlaceTy::Value(Ty::Scalar(s)) => s.size(),
                PlaceTy::Value(Ty::Vector(v)) => v.size(),
                PlaceTy::Declared(id) => self.e.held_bytes(self.p, id).unwrap_or(0),
            });
        }
        if bytes > ceiling {
            let message = format!(
                "this function's frame holds {bytes} bytes of locals, past the {ceiling}-byte \
                 single-frame ceiling (half the stack allowance)"
            );
            self.refuse("FAIL-17", self.header, message);
        }
    }
}
