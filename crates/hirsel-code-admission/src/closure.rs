use super::{
    AdmissionError, BackendSemantics, BodySummary, Limit, LimitContext, ObjectKey, ObjectKind,
    SlotContract, charge_map, charge_rows, require_object,
};
use crate::PreparedEvidence;
use crate::fast_map::FxHashMap;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::address::{Binding, Group};
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::normal::{Annex, DecodedBody};
use hirsel_core_ir::release_recipe::{Export, ObjectRef, Recipe, Role};
use hirsel_core_ir::{Callee, Identity, Param, PlaceTy};
use hirsel_core_layout::{Scalar, Ty};
use hirsel_pkg::publication_closure::ExactClosure;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[path = "closure_foreign.rs"]
mod closure_foreign;
#[path = "activation.rs"]
mod placement;
#[path = "projection.rs"]
mod projection;
#[path = "replay.rs"]
mod replay;
use closure_foreign::ForeignIndex;
pub(super) use projection::CheckedGroups;
use projection::{InternalEdges, acyclic, check_adapter, export_groups};

#[derive(Clone, Copy)]
struct MemberIndex {
    group: usize,
    member: usize,
}

struct Member {
    address: ContentHash,
    body: Option<usize>,
}

struct GroupIndex {
    members: Vec<Vec<Member>>,
    addresses: FxHashMap<ContentHash, MemberIndex>,
}

#[derive(Clone, Copy, PartialEq)]
enum BoundIdentity {
    Member(ContentHash),
    Foreign(ContentHash),
    Builtin(u32),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check_bindings(
    recipe: &Recipe,
    groups: &[Group],
    group_hashes: &[ContentHash],
    group_is_loose: &[bool],
    group_addresses: &[Option<Arc<[ContentHash]>>],
    bodies: &[BodySummary],
    semantics: &impl BackendSemantics,
    retained: &Debit<'_>,
    closure: &mut ExactClosure<ObjectKey>,
    prepared: Option<PreparedEvidence<'_>>,
    entry_candidate: Option<(usize, &DecodedBody, &Annex)>,
    first_engine_err: Option<AdmissionError>,
    load_body: &mut impl FnMut(usize, &Debit<'_>) -> Result<std::sync::Arc<DecodedBody>, AdmissionError>,
) -> Result<CheckedGroups, AdmissionError> {
    let scratch = retained.scratch();
    let budget = &scratch;
    let index = index(recipe, groups, group_hashes, group_addresses, budget)?;
    let group_by_hash: FxHashMap<ContentHash, usize> = group_hashes
        .iter()
        .enumerate()
        .map(|(i, &h)| (h, i))
        .collect();
    let GroupIndex { members, addresses } = &index;
    let mut main = None;
    let mut previous = None;
    charge_rows::<MemberIndex>(budget, recipe.exports.len())?;
    let mut roots = Vec::with_capacity(recipe.exports.len());
    for (row, export) in recipe.exports.iter().enumerate() {
        budget.check()?;
        let conflict = || AdmissionError::Conflict(Box::new(export.identity.clone()));
        if previous.replace(export.name.as_str()) == Some(export.name.as_str())
            || (export.name == "main") != (export.is_serve())
        {
            return Err(conflict());
        }
        let member = *addresses.get(&export.address).ok_or_else(conflict)?;
        if export.is_serve() {
            main = Some((row, member));
        }
        roots.push(member);
    }
    let (serve_row, entry) =
        main.ok_or(AdmissionError::Binding("missing Serve export named main"))?;
    let activation = placement::activation(
        recipe,
        &recipe.exports[serve_row],
        entry,
        groups,
        &index,
        bodies,
        entry_candidate.map(|(idx, decoded, _)| (idx, decoded)),
        load_body,
        budget,
    )?;
    let mut adapters = BTreeMap::new();
    if recipe
        .exports
        .iter()
        .any(|export| matches!(export.role, Role::Publish | Role::Replay))
    {
        for (group, entries) in members.iter().enumerate() {
            for (member, indexed) in entries.iter().enumerate() {
                budget.check()?;
                if let Some(body) = indexed.body.map(|body| &bodies[body])
                    && (body.pack_export
                        || body.identity.definition.0.name.ends_with("$replay_entry"))
                {
                    charge_rows::<(&Identity, MemberIndex)>(budget, 4)?;
                    adapters.insert(&body.identity, MemberIndex { group, member });
                }
            }
        }
    }
    charge_rows::<MemberIndex>(budget, roots.len())?;
    let mut dispatch_roots = roots.clone();
    for (export, root) in recipe.exports.iter().zip(&mut dispatch_roots) {
        let adapter = match export.role {
            Role::Replay => crate::placement::replay_adapter_identity(&export.identity),
            Role::Publish => crate::placement::adapter_identity(&export.identity),
            Role::Serve(_) => continue,
        };
        if let Some(&adapter) = adapters.get(&adapter) {
            *root = adapter;
        }
    }
    let mut foreign = ForeignIndex::new(recipe, budget)?;

    charge_rows::<usize>(budget, groups.len() * 3)?;
    charge_rows::<Vec<usize>>(budget, groups.len())?;
    charge_rows::<bool>(budget, groups.len().saturating_add(recipe.bodies.len()))?;
    let mut pending = Vec::with_capacity(groups.len());
    let mut out = vec![Vec::new(); groups.len()];
    let mut indegree = vec![0; groups.len()];
    let mut group_reached = vec![false; groups.len()];
    let mut body_reached = vec![false; recipe.bodies.len()];
    let member_count = addresses.len();
    charge_map::<&Identity, BoundIdentity>(budget, member_count)?;
    let mut identities = FxHashMap::with_capacity_and_hasher(member_count, Default::default());
    for root in roots.iter().chain(&dispatch_roots) {
        if !std::mem::replace(&mut group_reached[root.group], true) {
            if group_is_loose[root.group] {
                require_object(closure, ObjectKind::Group, group_hashes[root.group])?;
            }
            pending.push(root.group);
        }
    }
    let mut binding = None;
    let mut conflict = None;
    let mut unsupported = None;
    let mut checked_targets = BTreeSet::new();

    // An installed group is closed over the same content-addressed groups on
    // every recipe. Its projection supplies their membership in one lookup.
    // Different app roots may import overlapping projections.
    let mut imported = Vec::new();
    budget.reserve(&mut imported, groups.len())?;
    imported.resize(groups.len(), false);
    while let Some(group) = pending.pop() {
        if imported[group] {
            continue;
        }
        if let Some(projection) = prepared.and_then(|p| p.projected(group_hashes[group])) {
            for hash in projection {
                budget.check()?;
                let child = *group_by_hash
                    .get(&hash)
                    .ok_or(AdmissionError::Missing(hash))?;
                if std::mem::replace(&mut imported[child], true) {
                    continue;
                }
                if !std::mem::replace(&mut group_reached[child], true) && group_is_loose[child] {
                    require_object(closure, ObjectKind::Group, hash)?;
                }
                for (row, indexed) in groups[child].members.iter().zip(&members[child]) {
                    budget.check()?;
                    let ordinal = indexed.body.ok_or(AdmissionError::Missing(row.body))?;
                    let body = &bodies[ordinal];
                    reach_body(recipe, ordinal, &mut body_reached, closure)?;
                    record_identity(
                        &mut identities,
                        &body.identity,
                        BoundIdentity::Member(indexed.address),
                        &mut conflict,
                        budget,
                    )?;
                    // An embedding engine supplies its own builtin versions.
                    for (slot, target) in body.slots.iter().zip(&row.slots) {
                        budget.check()?;
                        if let Binding::Builtin(version) = target {
                            record_identity(
                                &mut identities,
                                &slot.identity,
                                BoundIdentity::Builtin(*version),
                                &mut conflict,
                                budget,
                            )?;
                            if !semantics.supports_builtin(
                                recipe.launch.backend,
                                &slot.identity,
                                *version,
                            ) {
                                unsupported.get_or_insert("builtin identity and version");
                            }
                        }
                    }
                }
            }
            continue;
        }
        let rows = &groups[group].members;
        let mut graph = InternalEdges::new(rows.len(), budget)?;
        let mut previous = None;
        for (member, row) in rows.iter().enumerate() {
            budget.check()?;
            let indexed = &members[group][member];
            let body = indexed.body.ok_or(AdmissionError::Missing(row.body))?;
            let decoded = &bodies[body];
            reach_body(recipe, body, &mut body_reached, closure)?;
            let identity = &decoded.identity;
            if previous.is_some_and(|prev| prev >= identity) {
                binding.get_or_insert("group members are not in ascending identity order");
            }
            previous = Some(identity);
            record_identity(
                &mut identities,
                identity,
                BoundIdentity::Member(indexed.address),
                &mut conflict,
                budget,
            )?;
            // PROG-10: the function slots, then one `Value` per constant slot.
            if row.slots.len() != decoded.slots.len() + decoded.constant_slots.len() {
                binding.get_or_insert("group binding count differs from the body slots");
            }

            let mut foreign_module: Option<(std::sync::Arc<DecodedBody>, Debit<'_>)> = None;
            for (slot_index, target) in row.slots.iter().enumerate() {
                budget.check()?;
                let slot = decoded.slots.get(slot_index);
                if (slot_index >= decoded.slots.len()) != matches!(target, Binding::Value(_)) {
                    binding.get_or_insert("a value binds exactly the constant slots");
                    continue;
                }
                let target = match *target {
                    Binding::Value(_) => continue,
                    Binding::Internal(target) => {
                        let target = target as usize;
                        if target >= rows.len() {
                            binding.get_or_insert("internal member index is out of range");
                            continue;
                        }
                        graph.push(member, target)?;
                        MemberIndex {
                            group,
                            member: target,
                        }
                    }
                    Binding::External(address) => {
                        let Some(&target) = addresses.get(&address) else {
                            let function = foreign
                                .reach(address)
                                .ok_or(AdmissionError::Missing(address))?;
                            // FFI-16: a contained module reaches each import
                            // target by its recorded address and identity.
                            for row in function.imports {
                                budget.check()?;
                                let target = *addresses
                                    .get(&row.target.address)
                                    .ok_or(AdmissionError::Missing(row.target.address))?;
                                let body = members[target.group][target.member]
                                    .body
                                    .ok_or(AdmissionError::Missing(row.target.address))?;
                                if bodies[body].identity != row.target.identity {
                                    binding.get_or_insert(
                                        "an import target's identity differs from its address",
                                    );
                                } else {
                                    // FFI-12: the target's own signature, not
                                    // the recorded lanes alone, fixes what
                                    // crosses into Wasm.
                                    let scratch = budget.scratch();
                                    let decoded = load_body(body, &scratch)?;
                                    let module = &decoded.module;
                                    let signature = &module.signatures
                                        [module.functions[0].signature.index()];
                                    if !closure_foreign::callback_matches(row, signature, module) {
                                        binding.get_or_insert(
                                            "an import target's signature differs from its lanes",
                                        );
                                    }
                                    drop((decoded, scratch));
                                    if checked_targets.insert(row.target.address)
                                        && closure_foreign::checked_reach(
                                            target, groups, &index, load_body, budget,
                                        )?
                                        .is_some()
                                    {
                                        binding.get_or_insert(
                                            "an import target reaches a forbidden operation",
                                        );
                                    }
                                }
                                // The caller's image keeps the target: the
                                // guest calls it through the module's table.
                                if target.group != group {
                                    budget.reserve(&mut out[group], 1)?;
                                    out[group].push(target.group);
                                    indegree[target.group] += 1;
                                }
                                if !std::mem::replace(&mut group_reached[target.group], true) {
                                    if group_is_loose[target.group] {
                                        require_object(
                                            closure,
                                            ObjectKind::Group,
                                            group_hashes[target.group],
                                        )?;
                                    }
                                    pending.push(target.group);
                                }
                            }
                            if let Some(slot) = slot {
                                if slot.identity != function.function.identity
                                    || slot.signature.is_none()
                                {
                                    binding.get_or_insert(
                                        "slot identity differs from its bound foreign function",
                                    );
                                } else if let Some(id) = slot.func {
                                    let (loaded, _) = match &mut foreign_module {
                                        Some(loaded) => loaded,
                                        None => {
                                            let body_scratch = budget.scratch();
                                            let loaded = load_body(body, &body_scratch)?;
                                            foreign_module.insert((loaded, body_scratch))
                                        }
                                    };
                                    let module = &loaded.module;
                                    let signature = &module.signatures
                                        [module.functions[id.index()].signature.index()];
                                    if !function.abi.matches_slot(signature, module) {
                                        binding.get_or_insert(
                                            "slot signature differs from its bound foreign header",
                                        );
                                    }
                                }
                                record_identity(
                                    &mut identities,
                                    &slot.identity,
                                    BoundIdentity::Foreign(address),
                                    &mut conflict,
                                    budget,
                                )?;
                            }
                            continue;
                        };
                        if target.group == group {
                            binding.get_or_insert("external binding stays within the group");
                        } else {
                            budget.reserve(&mut out[group], 1)?;
                            out[group].push(target.group);
                            indegree[target.group] += 1;
                        }
                        if !std::mem::replace(&mut group_reached[target.group], true) {
                            if group_is_loose[target.group] {
                                require_object(
                                    closure,
                                    ObjectKind::Group,
                                    group_hashes[target.group],
                                )?;
                            }
                            pending.push(target.group);
                        }
                        target
                    }
                    Binding::Builtin(version) => {
                        if let Some(slot) = slot {
                            record_identity(
                                &mut identities,
                                &slot.identity,
                                BoundIdentity::Builtin(version),
                                &mut conflict,
                                budget,
                            )?;
                            if slot.signature.is_some() {
                                binding.get_or_insert("callable slot must bind to a member");
                            } else if !semantics.supports_builtin(
                                recipe.launch.backend,
                                &slot.identity,
                                version,
                            ) {
                                unsupported.get_or_insert("builtin identity and version");
                            }
                        }
                        continue;
                    }
                };
                if let (Some(slot), Some(body)) = (slot, members[target.group][target.member].body)
                {
                    check_member(slot, &bodies[body], &mut binding, &mut conflict);
                }
            }
        }
        if !graph.strongly_connected()? {
            binding.get_or_insert("group is not strongly connected");
        }
    }

    if let Some(g) = group_reached.iter().position(|&reached| !reached) {
        return Err(AdmissionError::Extra(group_hashes[g]));
    }
    if let Some(b) = body_reached.iter().position(|&reached| !reached) {
        return Err(AdmissionError::Extra(recipe.bodies[b].body.hash));
    }
    if let Some(address) = foreign.extra() {
        return Err(AdmissionError::Extra(address));
    }
    for ((export, root), dispatch) in recipe.exports.iter().zip(&roots).zip(&dispatch_roots) {
        let body = members[root.group][root.member]
            .body
            .expect("walked export");
        check_export(recipe, export, body, &bodies[body], load_body, budget)?;
        let adapter_idx = members[dispatch.group][dispatch.member]
            .body
            .expect("walked root");
        match export.role {
            Role::Publish => {
                if adapter_idx == body {
                    return Err(AdmissionError::Unsupported(
                        "publication has no PACK-15 adapter",
                    ));
                }
                check_adapter(adapter_idx, &bodies[adapter_idx], export, load_body, budget)?;
            }
            // Older recipes may carry the role but no offline entry. Only an
            // admitted adapter can be given the wrapper's launch parameters.
            Role::Replay if adapter_idx != body => {
                replay::check_adapter(
                    recipe,
                    adapter_idx,
                    &bodies[adapter_idx],
                    export,
                    load_body,
                    budget,
                )?;
            }
            _ => {}
        }
    }
    if let Some(reason) = binding {
        return Err(AdmissionError::Binding(reason));
    }
    if !acyclic(&out, indegree, pending, budget, |_| {})? {
        return Err(AdmissionError::Binding(
            "external group bindings form a cycle",
        ));
    }
    if let Some(identity) = conflict {
        return Err(AdmissionError::Conflict(Box::new(identity.clone())));
    }
    let mut prefixes = BTreeSet::new();
    for leaf in &recipe.foreign_modules {
        charge_rows::<&str>(budget, 1)?;
        if !prefixes.insert(leaf.symbols.as_str()) {
            return Err(AdmissionError::Conflict(Box::new(Identity::plain(
                leaf.module.clone(),
            ))));
        }
    }
    // A grant names its interface as the operator spelled it (`acme.dev/json@1/laws/Laws`),
    // while a function's ABI text carries PROG-9's escaped definition identity
    // (`acme%2Edev%2Fjson@1/laws/Laws`). Key both by the identity: keyed by the grant's
    // spelling, a scoped package's pin is never found and so never enforced.
    let mut grants = BTreeMap::new();
    for grant in &recipe.launch.grants {
        if grant.kind == GrantKind::Foreign {
            let interface = DefPath::from_full(grant.values[0].as_str())
                .ok_or(AdmissionError::Binding("invalid foreign grant interface"))?
                .definition_identity();
            charge_rows::<(String, (Option<ObjectRef>, bool))>(budget, 1)?;
            budget.charge_bytes(interface.len())?;
            if let Some((previous, _)) = grants.insert(interface, (grant.archive, false))
                && previous != grant.archive
            {
                return Err(AdmissionError::Binding(
                    "one foreign interface has different archive grants",
                ));
            }
        }
    }
    for row in &foreign.functions {
        budget.check()?;
        // A function can be in the closure even when the program has no way
        // to make its required capability. If it has the capability, the
        // operator's pin must match the archive whose code will run.
        if let Some((archive, reached)) = grants.get_mut(row.abi.interface) {
            if *archive != Some(row.archive) {
                return Err(AdmissionError::Binding(
                    "foreign function has no matching archive grant",
                ));
            }
            *reached = true;
        }
    }
    if grants
        .values()
        .any(|(archive, reached)| archive.is_some() && !reached)
    {
        return Err(AdmissionError::Binding(
            "archive grant has no reached foreign function",
        ));
    }
    let entry_body = members[entry.group][entry.member]
        .body
        .expect("walked entry body");
    check_launch(recipe, entry_body, bodies, entry_candidate, budget)?;
    // HC-6: the launcher passes the `places` stream to a run that accepts same-host
    // links, so the recipe's fact must be the closure's.
    let accepts_place_links = identities
        .keys()
        .any(|identity| identity.definition.is_core("places.accept"));
    if recipe.launch.accepts_place_links != accepts_place_links {
        return Err(AdmissionError::Binding(
            "place link acceptance differs from the closure",
        ));
    }
    let backend = recipe.launch.backend;
    if !semantics.supports_target(backend, &recipe.launch.target) {
        return Err(AdmissionError::Unsupported("native backend target"));
    }
    if let Some(reason) = unsupported {
        return Err(AdmissionError::Unsupported(reason));
    }
    if let Some(err) = first_engine_err {
        return Err(err);
    }
    let mut secondary = Vec::new();
    if let Some((activation, factory)) = activation {
        budget.reserve(&mut secondary, 1)?;
        secondary.push((dispatch_roots.len(), factory.group));
        budget.reserve(&mut dispatch_roots, 1)?;
        dispatch_roots.push(activation);
    }
    let mut projections = export_groups(
        dispatch_roots,
        &secondary,
        &out,
        group_hashes,
        &group_by_hash,
        prepared,
        retained,
    )?;
    let place = activation.map(|_| projections.pop().expect("checked Place roots"));
    if activation.is_none() {
        for &group in &projections[serve_row] {
            for member in &members[group] {
                budget.check()?;
                let body = &bodies[member.body.expect("walked serving member")];
                let path = &body.identity.definition;
                let trusted = recipe.toolchain.binary_search(&path.0.package).is_ok();
                if crate::placement::runner_member(path, "launch_factory", trusted) {
                    return Err(AdmissionError::Binding(
                        "Program reaches a named serving factory; use Place(binding)",
                    ));
                }
            }
        }
    }
    Ok(CheckedGroups {
        exports: projections,
        place,
    })
}

fn check_export(
    recipe: &Recipe,
    export: &Export,
    body_idx: usize,
    body: &BodySummary,
    load_body: &mut impl FnMut(usize, &Debit<'_>) -> Result<std::sync::Arc<DecodedBody>, AdmissionError>,
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    let declaration = body.export_decl.as_ref();
    if body.identity != export.identity
        || Export::signature(body.signature, declaration) != export.signature
    {
        return Err(AdmissionError::Binding("export differs from its member"));
    }
    if export.is_serve() {
        return if declaration.is_none() {
            Ok(())
        } else {
            Err(AdmissionError::Binding(
                "Serve export carries a factory declaration",
            ))
        };
    }
    let Some(declaration) = declaration.filter(|decl| decl.public && !decl.waits) else {
        return Err(AdmissionError::Binding(
            "export requires a public non-waiting declaration",
        ));
    };
    let allowed = match export.role {
        Role::Replay => {
            let body_scratch = budget.scratch();
            let decoded = load_body(body_idx, &body_scratch)?;
            let module = &decoded.module;
            let signature = &module.signatures[module.functions[0].signature.index()];
            let replay_result = signature.dest.is_some_and(|ty| {
                let name = &module.types[ty.index()].name;
                name.starts_with("runner@1/runner/ReplayEntry[") && name.ends_with(']')
            });
            declaration.parameters == 0
                && declaration.capability_kinds == 0
                && replay_result
                && recipe
                    .toolchain
                    .iter()
                    .any(|package| package.is_toolchain_runner(true))
                && recipe.foreign_modules.is_empty()
        }
        Role::Publish => declaration.capability_kinds == 0,
        Role::Serve(_) => unreachable!(),
    };
    if !allowed || body.has_entry_params {
        return Err(AdmissionError::Binding(
            "member does not fit its export role",
        ));
    }
    Ok(())
}

fn reach_body(
    recipe: &Recipe,
    ordinal: usize,
    body_reached: &mut [bool],
    closure: &mut ExactClosure<ObjectKey>,
) -> Result<(), AdmissionError> {
    if !std::mem::replace(&mut body_reached[ordinal], true) {
        let pair = &recipe.bodies[ordinal];
        if let Some(pack_idx) = pair.pack {
            require_object(
                closure,
                ObjectKind::Body,
                recipe.packs[pack_idx as usize].hash,
            )?;
        } else {
            require_object(closure, ObjectKind::Body, pair.body.hash)?;
            require_object(closure, ObjectKind::Annex, pair.annex.hash)?;
        }
    }
    Ok(())
}

fn index(
    recipe: &Recipe,
    groups: &[Group],
    group_hashes: &[ContentHash],
    group_addresses: &[Option<Arc<[ContentHash]>>],
    budget: &Debit<'_>,
) -> Result<GroupIndex, AdmissionError> {
    charge_rows::<Vec<Member>>(budget, groups.len())?;
    let count = groups.iter().try_fold(0_usize, |count, group| {
        count.checked_add(group.members.len()).ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::Members,
                LimitContext {
                    used: Some(u64::MAX),
                    ..LimitContext::default()
                },
            )
        })
    })?;
    charge_rows::<Member>(budget, count)?;
    charge_map::<ContentHash, MemberIndex>(budget, count)?;
    let body_by_hash: FxHashMap<ContentHash, usize> = recipe
        .bodies
        .iter()
        .enumerate()
        .map(|(i, b)| (b.body.hash, i))
        .collect();
    let mut addresses = FxHashMap::with_capacity_and_hasher(count, Default::default());
    let mut members = Vec::with_capacity(groups.len());
    for (group, rows) in groups.iter().enumerate() {
        let group_hash = group_hashes[group];
        let cached_addrs = group_addresses.get(group).and_then(|a| a.as_deref());
        let mut indexed = Vec::with_capacity(rows.members.len());
        for (member, row) in rows.members.iter().enumerate() {
            budget.check()?;
            let ordinal = u32::try_from(member).map_err(|_| {
                AdmissionError::limit_with(
                    Limit::Members,
                    LimitContext {
                        object_kind: Some(ObjectKind::Group),
                        hash: Some(group_hash),
                        used: Some(member as u64),
                        limit: Some(u32::MAX as u64),
                        ..LimitContext::default()
                    },
                )
            })?;
            let address = cached_addrs
                .and_then(|addrs| addrs.get(member).copied())
                .unwrap_or_else(|| Group::member_address(group_hash, ordinal));
            if addresses
                .insert(address, MemberIndex { group, member })
                .is_some()
            {
                return Err(AdmissionError::Binding("duplicate member address"));
            }
            let body = body_by_hash.get(&row.body).copied();
            indexed.push(Member { address, body });
        }
        members.push(indexed);
    }
    Ok(GroupIndex { members, addresses })
}

fn record_identity<'a>(
    identities: &mut FxHashMap<&'a Identity, BoundIdentity>,
    identity: &'a Identity,
    target: BoundIdentity,
    conflict: &mut Option<&'a Identity>,
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    if !matches!(target, BoundIdentity::Member(_)) {
        charge_map::<&Identity, BoundIdentity>(budget, 1)?;
    }
    if let Some(previous) = identities.insert(identity, target)
        && previous != target
    {
        conflict.get_or_insert(identity);
    }
    Ok(())
}

fn check_member<'a>(
    slot: &'a SlotContract,
    target: &BodySummary,
    binding: &mut Option<&'static str>,
    conflict: &mut Option<&'a Identity>,
) {
    if slot.identity != target.identity || slot.signature.is_none() {
        binding.get_or_insert("slot identity differs from its bound member");
    } else if slot.signature != Some(target.signature) {
        conflict.get_or_insert(&slot.identity);
    }
}

fn check_launch(
    recipe: &Recipe,
    entry: usize,
    bodies: &[BodySummary],
    entry_candidate: Option<(usize, &DecodedBody, &Annex)>,
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    for (i, body) in bodies.iter().enumerate() {
        budget.check()?;
        if body.has_entry_params != (i == entry) {
            return Err(AdmissionError::Binding(
                "startup parameters belong to the entry annex",
            ));
        }
        if body.has_error_desc && i != entry {
            return Err(AdmissionError::Binding(
                "an error description belongs to the entry annex",
            ));
        }
    }
    let (_, entry_decoded, entry_annex) = entry_candidate
        .filter(|(idx, _, _)| *idx == entry)
        .expect("checked entry annex");
    let module = &entry_decoded.module;
    let signature = &module.signatures[module.functions[0].signature.index()];
    if recipe.launch.grants.len() != signature.params.len()
        || recipe
            .launch
            .grants
            .iter()
            .enumerate()
            .any(|(i, grant)| grant.ordinal as usize != i)
    {
        return Err(AdmissionError::Binding(
            "launch grant ordinals differ from entry parameters",
        ));
    }
    let parameters = entry_annex.1.as_deref().expect("checked entry annex");
    let grants = &recipe.launch.grants;
    if grants
        .iter()
        .any(|grant| grant.kind == GrantKind::ChildCall)
    {
        if !matches!(
            recipe.serve().map(|e| &e.role),
            Some(Role::Serve(hirsel_core_ir::release_recipe::Serve::Place(_)))
        ) {
            return Err(AdmissionError::Binding(
                "ChildCall requires a serving Place",
            ));
        }
        let scratch = budget.scratch();
        charge_map::<&str, bool>(&scratch, parameters.len())?;
        let mut managers = BTreeMap::new();
        for (param, grant) in parameters.iter().zip(grants) {
            budget.check()?;
            if param.name.is_empty()
                || managers
                    .insert(
                        param.name.as_str(),
                        grant.kind == GrantKind::Places && grant.values.is_empty(),
                    )
                    .is_some()
            {
                return Err(AdmissionError::Binding(
                    "empty or duplicate serving parameter",
                ));
            }
        }
        for grant in grants
            .iter()
            .filter(|grant| grant.kind == GrantKind::ChildCall)
        {
            if !matches!(grant.values.as_slice(), [class, _] if managers.get(class.as_str()) == Some(&true))
            {
                return Err(AdmissionError::Binding(
                    "ChildCall requires a manager Places binding",
                ));
            }
        }
    }
    for ((parameter, abi), grant) in parameters
        .iter()
        .zip(&signature.params)
        .zip(&recipe.launch.grants)
    {
        budget.check()?;
        let matches = if grant.kind == GrantKind::Foreign {
            parameter
                .foreign_interface()
                .is_some_and(|interface| grant.values.as_slice() == [interface])
        } else {
            hirsel_pkg::grant::kind_of_type(&parameter.ty) == Some(grant.kind as u8)
        };
        // A grant parameter is carried as its type is: a capability as its provider word,
        // and a resource (`Secret`) by address of its own type's row.
        let carried = match abi {
            Param::Value(Ty::Scalar(Scalar::U64)) => true,
            Param::Address {
                place: PlaceTy::Declared(row),
                ..
            } => module.types[row.index()].name == parameter.ty,
            _ => false,
        };
        if !matches || !carried {
            return Err(AdmissionError::Binding(
                "launch grant type differs from entry parameter",
            ));
        }
    }
    let exit = signature.dest.is_some_and(|dest| {
        use hirsel_core_layout::{Body, FieldTy};
        let Body::Variant(cases) = &module.types[dest.index()].body else {
            return false;
        };
        let Some(error) = cases.get(1) else {
            return false;
        };
        matches!(
            error.fields.as_slice(),
            [field] if matches!(field.ty, FieldTy::Inline(row)
                if module.types[row.index()].name == "core@1/core/Exit")
        )
    });
    if recipe.launch.exit_status != exit {
        return Err(AdmissionError::Binding(
            "entry exit status differs from its result shape",
        ));
    }
    // PROG-3: an error other than `Exit` is written from this description.
    let described = entry_annex
        .2
        .as_deref()
        .map(crate::entry_show::ErrorShown::decode);
    if described.is_some() == exit || described.is_some_and(|d| d.is_err()) {
        return Err(AdmissionError::Binding(
            "entry error description differs from its result shape",
        ));
    }
    Ok(())
}

/// Only requested groups need to be ordered. An external address outside
/// this subset either already lives with the receiver or is its refusal.
pub fn send_order(
    recipe: &Recipe,
    groups: &[Group],
    budget: &Debit<'_>,
) -> Result<Vec<usize>, AdmissionError> {
    // Only the order outlives the walk.
    let work = budget.scratch();
    let loose_hashes: Vec<ContentHash> = recipe.groups.iter().map(|g| g.hash).collect();
    let GroupIndex { addresses, .. } = index(recipe, groups, &loose_hashes, &[], &work)?;
    let count = groups.len();
    charge_rows::<Vec<usize>>(&work, count)?;
    charge_rows::<usize>(&work, count.saturating_mul(2))?;
    charge_rows::<usize>(budget, count)?;
    let mut graph = vec![Vec::new(); count];
    let mut indegree = vec![0; count];
    for (group, rows) in groups.iter().enumerate() {
        for binding in rows.members.iter().flat_map(|row| &row.slots) {
            budget.check()?;
            if let Binding::External(address) = binding
                && let Some(target) = addresses.get(address)
            {
                work.reserve(&mut graph[target.group], 1)?;
                graph[target.group].push(group);
                indegree[group] += 1;
            }
        }
    }
    let mut order = Vec::with_capacity(count);
    if !acyclic(&graph, indegree, Vec::with_capacity(count), &work, |i| {
        order.push(i)
    })? {
        return Err(AdmissionError::Binding(
            "external group bindings form a cycle",
        ));
    }
    Ok(order)
}
