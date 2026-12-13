//! Constant-slot binding (PROG-10): every constant slot of an admitted
//! closure binds to a value object whose claim, type and hash agree.

use super::VerifyCore;
use super::types::{BodySummary, bind_module_constants};
use super::{AdmissionError, ObjectKey, ObjectKind, dev_frames, require_object};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::Group;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::normal::{Annex, DecodedBody};
use hirsel_core_ir::release_recipe::Recipe;
use hirsel_pkg::publication_closure::ExactClosure;

/// Bind every constant slot of the closure to its value (PROG-10), so no
/// verified body holds an unbound computed constant: a member's group binds
/// each slot `Value(h)`, and the value object whose claim is `h` must have the
/// slot's type and hash to `h` under it.
#[allow(clippy::too_many_arguments)]
pub(super) fn bind_constant_slots(
    root: ContentHash,
    recipe: &Recipe,
    groups: &[Group],
    bodies: &mut [BodySummary],
    values: Vec<(ContentHash, ContentHash, hirsel_core_ir::StaticValue)>,
    budget: &Debit<'_>,
    closure: &mut ExactClosure<ObjectKey>,
    verify_core: &VerifyCore<'_>,
    first_wf_err: &mut Option<AdmissionError>,
    entry_candidate: &mut Option<(usize, DecodedBody, std::sync::Arc<Annex>)>,
    frames: &mut dev_frames::Frames<'_>,
    load_body: &mut impl FnMut(usize, &Debit<'_>) -> Result<DecodedBody, AdmissionError>,
) -> Result<(), AdmissionError> {
    use hirsel_core_ir::static_data::{fits, value_closure, value_hash};
    use hirsel_core_ir::{Static, StaticValue};
    use std::collections::BTreeMap;
    let mut by_hash: BTreeMap<ContentHash, (ContentHash, std::sync::Arc<StaticValue>)> =
        BTreeMap::new();
    for (hash, object, value) in values {
        if by_hash
            .insert(hash, (object, std::sync::Arc::new(value)))
            .is_some()
        {
            return Err(AdmissionError::Malformed(
                "two value objects claim one value",
            ));
        }
    }
    let mut const_bodies: crate::fast_map::FxHashMap<ContentHash, usize> = Default::default();
    for (at, body) in bodies.iter().enumerate() {
        if !body.constant_slots.is_empty() {
            const_bodies.insert(recipe.bodies[at].body.hash, at);
        }
    }
    let mut with_constants = Vec::new();
    if !const_bodies.is_empty() {
        for member in groups.iter().flat_map(|group| &group.members) {
            budget
                .check()
                .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
            if let Some(&at) = const_bodies.get(&member.body) {
                with_constants.push((recipe.bodies[at].pack, at, member));
            }
        }
    }
    with_constants.sort_by_key(|&(pack, _, _)| pack);
    for (_, at, member) in with_constants {
        budget
            .check()
            .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
        let body = &mut bodies[at];
        let pair = &recipe.bodies[at];
        let function_slots = body.slots.len();
        // A pair that bound these exact value objects and passed WF before
        // binds again without its decode: the checks below read only those
        // bytes. A changed or missing row takes the full path and its refusal.
        let fact = body
            .constant_slots
            .iter()
            .zip(member.slots.get(function_slots..).unwrap_or_default())
            .map(|(_, binding)| match *binding {
                hirsel_core_ir::address::Binding::Value(hash) => {
                    by_hash.get(&hash).map(|(object, _)| (hash, *object))
                }
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .filter(|rows| rows.len() == body.constant_slots.len())
            .map(|rows| dev_frames::Frames::bound_fact(pair, rows));
        if let Some(fact) = &fact
            && frames.bound_before(fact)
        {
            hirsel_meter::trace::count("admission constant pairs replayed", 1);
            for (_, object) in &fact.1 {
                require_object(closure, ObjectKind::Value, *object)?;
            }
            for (hash, object) in &fact.1 {
                budget.reserve(&mut body.values, 1).map_err(|e| {
                    AdmissionError::from(e).with_limit_context(
                        Some(root),
                        Some(ObjectKind::Value),
                        Some(*object),
                    )
                })?;
                body.values.push(by_hash[hash].1.clone());
            }
            bind_entry_constants(entry_candidate, at, body);
            continue;
        }
        let body_scratch = budget.scratch();
        let mut loaded;
        let decoded = match entry_candidate.as_mut() {
            Some((entry, decoded, _)) if *entry == at => decoded,
            _ => {
                loaded = load_body(at, &body_scratch)?;
                &mut loaded
            }
        };
        let module = &mut decoded.module;
        let recipes = hirsel_core_layout::compute(&module.types)
            .map_err(|_| AdmissionError::Malformed("a constant slot's type has no layout"))?;
        for (path, binding) in body
            .constant_slots
            .iter()
            .zip(member.slots.get(function_slots..).unwrap_or_default())
        {
            let hirsel_core_ir::address::Binding::Value(hash) = *binding else {
                return Err(AdmissionError::Binding(
                    "a value binds exactly the constant slots",
                ));
            };
            let (object, value) = by_hash.get(&hash).ok_or(AdmissionError::Missing(hash))?;
            require_object(closure, ObjectKind::Value, *object)?;
            budget.reserve(&mut body.values, 1).map_err(|e| {
                AdmissionError::from(e).with_limit_context(
                    Some(root),
                    Some(ObjectKind::Value),
                    Some(*object),
                )
            })?;
            body.values.push(value.clone());
            for row in 0..module.statics.len() {
                let Static::Computed { ty, constant } = &module.statics[row] else {
                    continue;
                };
                if constant != path {
                    continue;
                }
                let closure = value_closure(module, ty).ok_or(AdmissionError::Malformed(
                    "a constant slot's type holds no value",
                ))?;
                if !fits(ty, value, &module.types, &recipes)
                    || value_hash(closure, ty, value, &module.types, &recipes) != hash
                {
                    return Err(AdmissionError::Binding(
                        "a value object differs from the value its slot binds",
                    ));
                }
                module.statics[row] =
                    hirsel_core_ir::static_data::bound_static(ty, value.as_ref().clone());
            }
        }
        match verify_core.check(
            pair,
            decoded,
            fact.as_ref().map(|f| f.1.as_slice()),
            &budget.scratch(),
            None,
        ) {
            Ok(()) => {
                if let Some(fact) = fact {
                    frames.record_bound(fact);
                }
            }
            Err(err @ AdmissionError::Limit(..)) => {
                return Err(err.with_limit_context(
                    Some(root),
                    Some(ObjectKind::Body),
                    Some(pair.body.hash),
                ));
            }
            Err(err) => {
                first_wf_err.get_or_insert(err);
            }
        }
    }
    Ok(())
}

/// Bind the checked Serve entry's constants when `at` is the entry's body.
fn bind_entry_constants(
    entry_candidate: &mut Option<(usize, DecodedBody, std::sync::Arc<Annex>)>,
    at: usize,
    body: &BodySummary,
) {
    if let Some((entry_idx, entry_decoded, _)) = entry_candidate.as_mut()
        && *entry_idx == at
    {
        let pairs: Vec<_> = body
            .constant_slots
            .iter()
            .cloned()
            .zip(body.values.iter().cloned())
            .collect();
        bind_module_constants(&mut entry_decoded.module, &pairs);
    }
}
