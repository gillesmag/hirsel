//! Admission for the generated offline Replay entry.
use super::{
    AdmissionError, BodySummary, Callee, Debit, DecodedBody, Export, Param, Recipe, Scalar, Ty,
};
use hirsel_core_ir::{Arg, Pointee};

pub(super) fn check_adapter(
    recipe: &Recipe,
    adapter_idx: usize,
    adapter: &BodySummary,
    export: &Export,
    load_body: &mut impl FnMut(usize, &Debit<'_>) -> Result<std::sync::Arc<DecodedBody>, AdmissionError>,
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    let refused = || AdmissionError::Binding("invalid offline Replay adapter");
    let scratch = budget.scratch();
    let decoded = load_body(adapter_idx, &scratch)?;
    let module = &decoded.module;
    let function = &module.functions[0];
    let body = function.body.as_ref().ok_or_else(refused)?;
    let signature = &module.signatures[function.signature.index()];
    let word = Param::Value(Ty::Scalar(Scalar::U64));
    if signature.params.as_slice() != [word; 4]
        || !signature.results.is_empty()
        || signature.dest.is_none()
        || adapter.has_entry_params
        || adapter.export_decl.is_some()
        || !adapter.constant_slots.is_empty()
    {
        return Err(refused());
    }
    let [call] = body.calls.as_slice() else {
        return Err(refused());
    };
    let Callee::Direct(helper) = call.callee else {
        return Err(refused());
    };
    let Some(helper_slot) = adapter.slots.iter().find(|slot| slot.func == Some(helper)) else {
        return Err(refused());
    };
    let path = &helper_slot.identity.definition;
    let trusted = recipe.toolchain.binary_search(&path.0.package).is_ok();
    let helper_signature = &module.signatures[call.signature.index()];
    let [Param::Value(Ty::Ptr(factory_type)), providers @ ..] = helper_signature.params.as_slice()
    else {
        return Err(refused());
    };
    if !crate::placement::runner_member(path, "replay_offline", trusted)
        || !matches!(
            module.pointees.get(factory_type.index()),
            Some(Pointee::Descriptor(_))
        )
        || providers != [word; 4]
        || helper_signature.dest != signature.dest
        || !helper_signature.results.is_empty()
    {
        return Err(refused());
    }
    let args = call.args.get(&body.pools.args).ok_or_else(refused)?;
    let entry = body
        .blocks
        .first()
        .and_then(|block| block.params.get(&body.pools.values))
        .ok_or_else(refused)?;
    let [_, provided @ ..] = entry else {
        return Err(refused());
    };
    let [Arg::Address(_), Arg::Value(factory), tail @ ..] = args else {
        return Err(refused());
    };
    if provided.len() != 4
        || !tail
            .iter()
            .copied()
            .eq(provided.iter().copied().map(Arg::Value))
    {
        return Err(refused());
    }
    let descriptor = crate::placement::descriptor(module, body, *factory, &scratch)?;
    if !adapter
        .slots
        .iter()
        .any(|slot| slot.func == Some(descriptor.source) && slot.identity == export.identity)
    {
        return Err(refused());
    }
    Ok(())
}
