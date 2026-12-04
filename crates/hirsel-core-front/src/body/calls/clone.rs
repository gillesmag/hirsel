use super::*;

impl Cx<'_, '_, '_> {
    /// MEM-17 selects the expected type from the source. Only an ordinary clone
    /// can select a payload of a Box, Rc or Arc.
    pub(super) fn clone_refusal(
        &self,
        x: TyId,
        u: TyId,
        into_region: bool,
    ) -> Option<&'static str> {
        let mut part = self.bare(x);
        let u = match self.t.kind(u) {
            TyKind::Anchored(u, _) => *u,
            _ => u,
        };
        if matches!(self.t.kind(part), TyKind::Error | TyKind::Hole)
            || matches!(self.t.kind(u), TyKind::Error | TyKind::Hole)
        {
            return None;
        }
        if into_region {
            return (part != u || kind(&self.p.decls, &self.t, u, &self.params) != Kind::Region)
                .then_some("clone_in copies a region value of the expected type");
        }
        if self.capture_holds(x) & (crate::H_RESOURCE | crate::H_SCOPED | crate::H_OPAQUE) != 0 {
            return Some(
                "a value holding a resource, a scoped value or an opaque owner is never cloned",
            );
        }
        loop {
            if part == u {
                return None;
            }
            match self.role_of(part) {
                Some((Role::Box | Role::Rc | Role::Arc | Role::Shared, args)) => {
                    part = self.bare(args[0])
                }
                _ => return Some("no part of this value is the expected type"),
            }
        }
    }
}
