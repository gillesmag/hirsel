use super::*;

/// Resolve variant names whose constructor the expected type selects.
impl<const RECORD_LOCAL: bool> Resolver<'_, '_, RECORD_LOCAL> {
    pub(super) fn has_variant(&self, name: Symbol) -> bool {
        self.index.variants(name).any(|id| {
            let d = self.index.get(id);
            self.index.representation_visible_from(d, self.module)
                && self.index.scoped_reachable(
                    self.package,
                    self.index.module_package(d.site.module),
                    self.index.is_test_source(self.source),
                )
        })
    }
    pub(super) fn constructor(&mut self, n: NodeId, name: Symbol) -> Target {
        let target = Target::ContextualConstructor { name, module: None };
        self.record(
            n,
            Namespace::Value,
            LookupScope::Variants(self.module),
            name,
            true,
            LookupResult::Found(target),
        );
        target
    }
    pub(super) fn qualified_variant(
        &mut self,
        n: NodeId,
        module: ModuleId,
        token: TokenId,
    ) -> Option<Target> {
        let name = self.name(token);
        let target = self
            .index
            .constructor_candidates(
                self.module,
                name,
                Some(module),
                self.index.is_test_source(self.source),
            )
            .next()
            .map(|_| Target::ContextualConstructor {
                name,
                module: Some(module),
            });
        self.record(
            n,
            Namespace::Value,
            LookupScope::QualifiedVariants(module),
            name,
            true,
            target.map_or(LookupResult::Missing, LookupResult::Found),
        );
        target
    }

    pub(super) fn variant_or_missing(&mut self, n: NodeId, name: Symbol) -> Target {
        if self.has_variant(name) {
            self.constructor(n, name)
        } else {
            self.record(
                n,
                Namespace::Value,
                LookupScope::Variants(self.module),
                name,
                true,
                LookupResult::Missing,
            );
            // After a lost statement the name may be one it bound (PROG-8).
            if self.lost {
                return Target::Missing;
            }
            self.missing(n)
        }
    }
}
