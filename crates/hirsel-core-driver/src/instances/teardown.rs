use super::*;

impl CheckProduct {
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub(crate) fn walk_instances_with_teardown(
        &self,
        entry: &DefPath,
        limit: InstanceLimit,
        records: Option<(
            &crate::instances::Records,
            Option<(Option<&crate::reach::Reach>, &[bool], &[DefPath])>,
            &std::collections::BTreeSet<hirsel_core_ir::Identity>,
        )>,
        recipe_prior: Option<&Arc<crate::instances::RecipeWalk>>,
        capture_recipe_walk: bool,
        target: Option<hirsel_core_layout::Target>,
        store_teardown: bool,
    ) -> (
        crate::instances::InstanceSet,
        Result<Vec<Identity>, crate::instances::InstanceStop>,
        Option<Arc<crate::instances::RecipeWalk>>,
    ) {
        let mut materialized = crate::instances::InstanceSet::for_reach().for_target(target);
        let records = records.map(|(records, prior, damaged)| {
            (
                records,
                crate::instances::Expand {
                    prior: prior.and_then(|(p, _, _)| p),
                    changed: prior.map_or(&[], |(_, c, _)| c),
                    damaged,
                },
            )
        });
        let _phase = crate::meter::trace::span("instance walk");
        let (instances, next_walk) = self.instances_observed_recipe(
            [Identity::plain(entry.clone())],
            limit,
            &mut materialized,
            records,
            recipe_prior,
            capture_recipe_walk,
            store_teardown,
            hirsel_guard::jobs(),
            &|_, _| {},
        );
        if capture_recipe_walk {
            crate::meter::trace::count("recipe walk hits", materialized.recipe_table.len() as u64);
            crate::meter::trace::count("recipe walk misses", materialized.rows_len() as u64);
        }
        (materialized, instances, next_walk)
    }

    pub fn store_teardown_def(&self) -> Option<DefPath> {
        let path = DefPath::from_full(hirsel_core_ir::law::STORE_VERIFY_TEARDOWN)?;
        let defined = self.definitions.contains_key(&path)
            || self
                .image
                .as_ref()
                .and_then(|image| image.directory().ok())
                .is_some_and(|dir| dir.definitions.contains_key(&path));
        defined.then_some(path)
    }
}

// The test constructor pins the runtime-entered verifier through an ordinary
// typed function slot. Publication and admission then walk the same closure.
pub(super) fn pin_verifier(
    module: &mut Module,
    constructor: FuncId,
    verifier: DefPath,
) -> Result<(), String> {
    use hirsel_core_ir::{
        Function, Inst, InstanceId, InstanceKey, Loan, Param, PlaceTy, SigId, Signature, ValueId,
    };
    let ctor = &module.functions[constructor.index()];
    let db = module.signatures[ctor.signature.index()]
        .dest
        .filter(|ty| module.types[ty.index()].name == hirsel_core_ir::law::STORE_DB_TYPE)
        .ok_or("Store teardown constructor must return Db")?;
    let instance = InstanceId(module.instances.len() as u32);
    module.instances.push(InstanceKey {
        definition: verifier,
        arguments: vec![],
        dictionaries: vec![],
    });
    let sig = Signature::new(
        vec![Param::Address {
            place: PlaceTy::Declared(db),
            loan: Loan::View,
        }],
        vec![],
        None,
    );
    let signature = match module.signatures.iter().position(|s| s == &sig) {
        Some(i) => SigId(i as u32),
        None => {
            let id = SigId(module.signatures.len() as u32);
            module.signatures.push(sig);
            id
        }
    };
    let function = FuncId(module.functions.len() as u32);
    module.functions.push(Function {
        instance,
        signature,
        body: None,
        cold: false,
        versioned: false,
        pack_export: false,
    });
    let want_pt = hirsel_core_ir::Pointee::Function(signature);
    let fn_pt = match module.pointees.iter().position(|p| p == &want_pt) {
        Some(i) => hirsel_core_layout::PtRef(i as u32),
        None => {
            let pt = hirsel_core_layout::PtRef(module.pointees.len() as u32);
            module.pointees.push(want_pt);
            pt
        }
    };
    let body = module.functions[constructor.index()]
        .body
        .as_mut()
        .expect("checked constructor");
    let result = ValueId(body.values.len() as u32);
    body.values.push(hirsel_core_layout::Ty::Ptr(fn_pt));
    let at = body.blocks[0].insts.start;
    body.insts
        .insert(at as usize, Inst::FunctionRef { result, function });
    body.inst_anchors.insert(at as usize, None);
    body.blocks[0].insts.len += 1;
    for block in &mut body.blocks[1..] {
        if block.insts.start >= at {
            block.insts.start += 1;
        }
    }
    Ok(())
}
