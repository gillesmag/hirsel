use super::*;

impl Work<'_, '_> {
    /// The binding-owner inventory (std-reuse S1): a JSON line per live body
    /// with the packages its definition, its type arguments' rows and hooks,
    /// and each callable it binds come from, appended to `path`.
    pub(super) fn inventory(&self, path: &std::path::Path) -> Result<(), NativeStop> {
        use std::io::Write as _;
        fn package(definition: &DefPath) -> String {
            definition.0.package.name.clone()
        }
        // The packages a unit's instance reads through its type arguments: each
        // row's shape name (a builtin row names none) and each hook.
        let closures = |unit: usize, f: FuncId| -> BTreeSet<String> {
            let m = &self.modules[unit];
            let key = &m.instances[m.functions[f.index()].instance.index()];
            let mut packages = BTreeSet::new();
            for (arg_idx, &t) in key.arguments.iter().enumerate() {
                let kind = m.instance_arg_closure_kind(key, arg_idx);
                for row in m.closure_with_kind(t, kind).rows {
                    if let Some((p, _)) = row.shape.name.split_once('@') {
                        packages.insert(p.to_owned());
                    }
                    for hook in row.hooks.iter().flatten() {
                        packages.insert(package(&hook.definition));
                    }
                }
            }
            packages
        };
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        for (unit, m) in self.modules.iter().enumerate() {
            for (i, function) in m.functions.iter().enumerate() {
                let f = FuncId(i as u32);
                let code = m.code_identity(f);
                if function.body.is_none() || !self.live.contains(&code) {
                    continue;
                }
                let identity = m.identity(function.instance);
                let bound = self.bound.get(&code).map(|known| {
                    known
                        .iter()
                        .map(|k| {
                            let t = self.bodies[&k.code];
                            let mut packages = closures(t.unit, t.function);
                            packages.insert(package(&k.instance.definition));
                            serde_json::json!({
                                "definition": k.instance.definition.to_string(),
                                "packages": packages,
                            })
                        })
                        .collect::<Vec<_>>()
                });
                let row = serde_json::json!({
                    "symbol": hirsel_core_ir::symbol(code),
                    "definition": identity.definition.to_string(),
                    "package": package(&identity.definition),
                    "dictionaries": identity.dictionaries.len(),
                    "closures": identity.closures.len(),
                    "closure_packages": closures(unit, f),
                    "variant": m.code_variants.contains_key(&f),
                    "bound": bound,
                });
                writeln!(out, "{row}")?;
            }
        }
        Ok(())
    }
}
