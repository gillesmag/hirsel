use super::*;

impl VerifiedRelease {
    pub fn evaluator_place(mut self) -> Result<EvaluatorPlace, NativeStop> {
        let root = self.root();
        let Role::Serve(wire::Serve::Place(place)) =
            &self.recipe().serve().expect("admitted Serve").role
        else {
            return Err(NativeStop::Entry(
                "evaluator requires a Place(binding) Serve".into(),
            ));
        };
        let place = place.clone();
        let mut export = self
            .place_image(|body| body.into_module())
            .expect("admitted Place");
        drop(self);
        let mut table = module_link::Binding::default();
        let factory_id = export.units[&place.factory.identity]
            .module
            .code_identity(FuncId(0));
        let mut units = Vec::with_capacity(export.units.len());
        for (identity, unit) in &mut export.units {
            bind_module(&mut unit.module, &unit.annex, None);
            activation::collect_bindings(&unit.module, &mut table)?;
            units.push((
                identity,
                std::borrow::Cow::Owned(std::mem::take(&mut unit.module)),
                FuncId(0),
            ));
        }
        let (module, activation) =
            hirsel_core_materialize::join_units(units, &place.activation.identity)
                .map_err(NativeStop::Link)?;
        let functions: BTreeMap<_, _> = module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, function)| function.body.is_some())
            .map(|(i, _)| {
                let f = FuncId(i as u32);
                (module.code_identity(f), f)
            })
            .collect();
        let resolve = |identity: ContentHash| {
            functions
                .get(&identity)
                .copied()
                .ok_or_else(|| NativeStop::Entry(format!("missing checked Place body {identity}")))
        };
        let factory = resolve(factory_id)?;
        let [fact, key, release] = table.accessors;
        let accessor = |id: Option<ContentHash>| {
            resolve(id.ok_or_else(|| NativeStop::Entry("missing Place accessor".into()))?)
        };
        let accessors = [accessor(fact)?, accessor(key)?, accessor(release)?];
        let handoff = table
            .handoff
            .map(|(id, input, _)| {
                if Some(input) != table.table_type {
                    return Err(NativeStop::Entry(
                        "serving factory requires another registration type".into(),
                    ));
                }
                resolve(id)
            })
            .transpose()?;
        let revisions = export
            .addresses
            .iter()
            .map(|(id, address)| (id.digest(), hirsel_core_ir::code_revision(*address)))
            .collect();
        // SAFETY: place_image projected the verified release and the join
        // used exactly its assembly units. Every index above resolves a closed
        // identity in that same join, including the transfer's table type.
        Ok(unsafe {
            EvaluatorPlace::from_verified(
                root, module, activation, factory, accessors, revisions, handoff,
            )
        })
    }
}
