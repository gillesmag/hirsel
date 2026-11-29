use super::*;

impl Resolver<'_, '_> {
    /// A generated package qualifier names the package by identity. Only the
    /// qualified lookup uses that package's scope. Source names copied into
    /// the same generated item still resolve in the declaring module.
    pub(super) fn qualified_head(
        &mut self,
        n: NodeId,
        name: Symbol,
    ) -> (PackageKey, Option<Target>) {
        if let Some((package, version)) = self
            .index
            .symbols
            .text(name)
            .strip_prefix("pkg$")
            .and_then(|s| s.split_once('$'))
            && let Some(key) = self
                .index
                .symbols
                .find(package)
                .zip(self.index.symbols.find(version))
                .and_then(|(p, v)| self.index.package(p, v))
        {
            let root = self.index.packages[key.0 as usize].root;
            return (key, Some(Target::Module(root)));
        }
        let target = self
            .head_lookup(n, name)
            .or_else(|| self.module_lookup(n, self.module, name, Namespace::Value, false));
        (self.package, target)
    }

    pub(super) fn head_lookup(&mut self, n: NodeId, name: Symbol) -> Option<Target> {
        // The first lookup records the dependency. Its stamp also marks the
        // result for the rest of the item, whose package and index are fixed.
        let symbol = name.0 as usize;
        if self.scratch.recorded[symbol][MODULE_HEAD_COLUMN] == self.scratch.seen.generation {
            return self.scratch.module_heads[symbol].map(Target::Module);
        }
        let m = self.index.module_head_from(self.package, name);
        self.scratch.module_heads[symbol] = m;
        self.record(
            n,
            Namespace::Value,
            LookupScope::Modules(self.package),
            name,
            false,
            m.map_or(LookupResult::Missing, |m| {
                LookupResult::Found(Target::Module(m))
            }),
        );
        m.map(Target::Module)
    }
}
