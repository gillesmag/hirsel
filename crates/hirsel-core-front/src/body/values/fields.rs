use super::*;
use crate::constructor_fields::{Operand, PlanError, Supplied, plan};

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(in crate::body) fn field_plan(
        &mut self,
        n: NodeId,
        fields: &[crate::decls::FieldDecl],
        labelled: bool,
        args: &[NodeId],
    ) -> Option<Vec<Supplied>> {
        let k = fields.len();
        if !labelled && args.len() != k {
            let at = match args.get(k) {
                Some(&extra) => self.span(extra),
                None => self.close_brace(n),
            };
            self.refuse_arity_at(at, args.len(), k, format!("expected {k} arguments"));
            return None;
        }
        let operands: Vec<Operand<'a>> = args.iter().map(|&a| self.field_operand(a)).collect();
        self.plan_fields::<true>(n, fields, labelled, args, &operands)
    }

    pub(in crate::body) fn override_plan(
        &mut self,
        n: NodeId,
        fields: &[crate::decls::FieldDecl],
        args: &[NodeId],
    ) -> Option<Vec<Supplied>> {
        let operands: Vec<_> = args.iter().map(|&a| self.field_operand(a)).collect();
        self.plan_fields::<false>(n, fields, true, args, &operands)
    }

    fn plan_fields<const COMPLETE: bool>(
        &mut self,
        n: NodeId,
        fields: &[crate::decls::FieldDecl],
        labelled: bool,
        args: &[NodeId],
        operands: &[Operand<'_>],
    ) -> Option<Vec<Supplied>> {
        match plan::<COMPLETE>(fields, labelled, args, operands) {
            Ok(plan) => Some(plan),
            Err(e) => {
                self.refuse_plan(n, &e);
                None
            }
        }
    }

    fn field_operand(&self, a: NodeId) -> Operand<'a> {
        match self.kind(a) {
            NodeKind::LabelledArgument => Operand::Labelled(self.token_text(a), self.kids(a)[0]),
            NodeKind::Path
                if self.item.tree.node(a).origin.tokens.len() == 1
                    && matches!(self.p.target(self.at, a), Some(Target::Binder(_))) =>
            {
                Operand::Pun(self.token_text(a))
            }
            _ => Operand::Other,
        }
    }

    fn refuse_plan(&mut self, n: NodeId, e: &PlanError) {
        let message = e.message();
        let span = e.at().map_or_else(|| self.close_brace(n), |a| self.span(a));
        if let PlanError::Duplicate { first, .. } = *e {
            let cause = Cause {
                site: self.cause(first),
                role: CausalRole::ConflictsHere,
            };
            self.refuse_from("LANG-9", span, vec![cause], message);
        } else if let Some((written, required)) = e.comparison() {
            self.refuse_compared_at("LANG-9", span, written, required, message);
        } else {
            self.refuse_at("LANG-9", span, message);
        }
    }
}
