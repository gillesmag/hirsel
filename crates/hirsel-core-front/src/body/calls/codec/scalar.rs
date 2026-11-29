//! Explicit numeric projections used by authored codec walks.
use super::*;

impl Cx<'_, '_, '_> {
    pub(super) fn codec_constant(&self, n: NodeId) -> bool {
        let Some(Target::Definition(id)) = self.p.target(self.at, n) else {
            return false;
        };
        self.p.constant_ids[id.0 as usize].is_some_and(|id| {
            let c = &self.p.constants[id as usize];
            !c.computed && c.targets.is_none() && matches!(self.t.kind(c.ty), TyKind::Scalar(_))
        })
    }

    pub(super) fn check_codec_scalar(&mut self, body: NodeId) -> bool {
        if self.fd.waits
            || !self
                .fd
                .params
                .iter()
                .all(|p| p.mode == Mode::View && matches!(self.t.kind(p.ty), TyKind::Scalar(_)))
            || !matches!(self.t.kind(self.fd.result), TyKind::Scalar(_))
        {
            self.refuse(
                "SEM-10",
                self.header,
                "a codec_value function maps borrowed scalars to a scalar",
            );
            return false;
        }
        if let Err(n) = self.codec_arithmetic(body) {
            self.refuse(
                "SEM-10",
                n,
                "a codec_value function may only compute with scalars",
            );
            return false;
        }
        true
    }

    fn codec_arithmetic(&self, n: NodeId) -> Result<(), NodeId> {
        let c = self.kids(n);
        let children = match self.kind(n) {
            NodeKind::Path
                if matches!(self.p.target(self.at, n), Some(Target::Binder(_)))
                    || self.codec_constant(n) =>
            {
                return Ok(());
            }
            NodeKind::Literal
                if self.token_text(n).starts_with(|c: char| c.is_ascii_digit())
                    || matches!(self.token_text(n), "true" | "false") =>
            {
                return Ok(());
            }
            NodeKind::Call => {
                let f = &self.p.fns[self.named_callee(c[0]).ok_or(n)?];
                if !f.codec_value && !f.path.is_core("int.widen") && !f.path.is_core("int.truncate")
                {
                    return Err(n);
                }
                &c[1..]
            }
            NodeKind::Let | NodeKind::LetMut if self.kind(c[0]) == NodeKind::BindPattern => {
                &c[c.len() - 1..]
            }
            NodeKind::For
                if self.kind(c[0]) == NodeKind::BindPattern
                    && self.kind(c[1]) == NodeKind::Binary
                    && matches!(self.token_text(c[1]), ".." | "..=") =>
            {
                &c[1..]
            }
            NodeKind::Block
            | NodeKind::Assign
            | NodeKind::If
            | NodeKind::ExpressionStatement
            | NodeKind::Binary
            | NodeKind::Unary
            | NodeKind::Group
            | NodeKind::Return => c,
            _ => return Err(n),
        };
        for &child in children {
            self.codec_arithmetic(child)?;
        }
        Ok(())
    }
}
