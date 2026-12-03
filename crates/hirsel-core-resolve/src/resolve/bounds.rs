use super::*;
impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn numeric_bound(&mut self, n: NodeId, token: TokenId) {
        if matches!(self.name(token), sym::INTEGER | sym::FLOAT)
            && !(self.numeric_declaration && self.numeric_parameter)
        {
            self.out.diagnostics.push(
                Refusal::new(
                    "OWN-4",
                    self.site(n),
                    "numeric bounds are only permitted on declaration type parameters",
                )
                .with_comparison(
                    format!(
                        "{} bound on {} in package {}",
                        self.index.symbols.text(self.name(token)),
                        if self.numeric_parameter {
                            "a type parameter"
                        } else {
                            "a declaration"
                        },
                        self.index.module_path(self.module).package.name
                    ),
                    "numeric bound on a declaration's type parameter",
                ),
            );
        }
    }
}
