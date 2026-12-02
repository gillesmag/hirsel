use super::{
    AdmissionError, BackendSemantics, Body, Limit, ObjectKey, ObjectKind, SlotContract, charge_map,
    charge_rows, require_object,
};
use crate::foreign_header::Abi;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::{Binding, Group, contained_address, foreign_address};
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::normal::Slot;
use hirsel_core_ir::release_recipe::{Export, ForeignFunction, GrantKind, ObjectRef, Recipe, Role};
use hirsel_core_ir::{Callee, Identity, Param, PlaceTy};
use hirsel_core_layout::{Scalar, Ty};
use hirsel_pkg::publication_closure::ExactClosure;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read};

/// The bytes the code store holds for recipe `root`, checked against its name.
pub fn read_stored_recipe(
    code: &super::CodeStore,
    root: ContentHash,
    max: Option<usize>,
) -> io::Result<Recipe> {
    let max = max.map_or(u64::MAX, |max| max as u64);
    let mut bytes = Vec::new();
    code.open(ObjectKind::Recipe, root)?
        .take(max.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 <= max && Recipe::obsolete_root(&bytes, root) {
        return Err(hirsel_core_ir::decode::DecodeError::Unsupported("code frame version").into());
    }
    if bytes.len() as u64 > max || Recipe::hash(&bytes) != root {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "stored recipe hash or length",
        ));
    }
    Ok(Recipe::decode(&bytes, &Debit::unlimited())?)
}

#[path = "placement.rs"]
mod placement;
#[path = "projection.rs"]
mod projection;
pub(super) use projection::CheckedGroups;
use projection::export_groups;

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
    addresses: HashMap<ContentHash, MemberIndex>,
}

#[derive(Clone, Copy, PartialEq)]
enum BoundIdentity {
    Member(ContentHash),
    Foreign(ContentHash),
    Builtin(u32),
}

struct ForeignIndex<'a> {
    addresses: HashMap<ContentHash, usize>,
    functions: Vec<ForeignSlot<'a>>,
}

struct ForeignSlot<'a> {
    address: ContentHash,
    function: &'a ForeignFunction,
    abi: Abi<'a>,
    archive: ObjectRef,
    reached: bool,
}

impl<'a> ForeignIndex<'a> {
    fn new(recipe: &'a Recipe, budget: &Debit<'_>) -> Result<Self, AdmissionError> {
        let mut index = Self {
            addresses: HashMap::new(),
            functions: Vec::new(),
        };
        for leaf in &recipe.foreign_modules {
            if leaf.functions.is_empty() {
                return Err(AdmissionError::Refused(format!(
                    "Extra(foreign module {})",
                    leaf.module
                )));
            }
            budget.check()?;
            // FFI-16: a contained function is addressed by its module's pin,
            // which is also what its grant binds; a linked one by its
            // archive-set digest, with its target's archive.
            let (code, archive) = match leaf.wasm() {
                Some(module) => (Ok(module.hash.0), module),
                None => {
                    let encoded = budget.scratch();
                    let len = leaf.targets().iter().map(|row| row.target.len() + 43).sum();
                    charge_rows::<u8>(&encoded, len)?;
                    let mut rows = Vec::with_capacity(len);
                    leaf.encode_archive_rows(&mut rows);
                    let archives = ContentHash(Sha256::digest(&rows).into());
                    drop((rows, encoded));
                    let selected = leaf
                        .targets()
                        .binary_search_by(|row| row.target.cmp(&recipe.launch.target))
                        .expect("archive inventory selects a row for each reached module");
                    (Err(archives), leaf.targets()[selected].archive)
                }
            };
            for function in &leaf.functions {
                budget.charge_slots(1)?;
                let abi = Abi::parse(&function.header)
                    .ok_or(AdmissionError::Binding("invalid foreign function header"))?;
                let address = match code {
                    Ok(pin) => contained_address(function, &leaf.symbols, pin),
                    Err(archives) => foreign_address(function, &leaf.symbols, archives),
                };
                charge_map::<ContentHash, usize>(budget, 1)?;
                if index
                    .addresses
                    .insert(address, index.functions.len())
                    .is_some()
                {
                    return Err(AdmissionError::Binding("duplicate foreign address"));
                }
                budget.reserve(&mut index.functions, 1)?;
                index.functions.push(ForeignSlot {
                    address,
                    function,
                    abi,
                    archive,
                    reached: false,
                });
            }
        }
        Ok(index)
    }

    fn reach(&mut self, address: ContentHash) -> Option<&ForeignSlot<'a>> {
        let &index = self.addresses.get(&address)?;
        let row = &mut self.functions[index];
        row.reached = true;
        Some(row)
    }

    fn extra(&self) -> Option<ContentHash> {
        self.functions
            .iter()
            .find_map(|row| (!row.reached).then_some(row.address))
    }
}

pub(super) fn check_bindings(
    recipe: &Recipe,
    groups: &[Group],
    bodies: &[Body],
    semantics: &impl BackendSemantics,
    retained: &Debit<'_>,
    closure: &mut ExactClosure<ObjectKey>,
    prepared: Option<&super::PreparedObjects>,
) -> Result<CheckedGroups, AdmissionError> {
    let scratch = retained.scratch();
    let budget = &scratch;
    let index = index(recipe, groups, budget)?;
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
        budget,
    )?;
    let mut adapters = BTreeMap::new();
    if recipe
        .exports
        .iter()
        .any(|export| export.role == Role::Publish)
    {
        for (group, entries) in members.iter().enumerate() {
            for (member, indexed) in entries.iter().enumerate() {
                budget.check()?;
                if let Some(body) = indexed.body.map(|body| &bodies[body])
                    && body.decoded.module.functions[0].pack_export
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
        if export.role == Role::Publish
            && let Some(&adapter) =
                adapters.get(&crate::program_exports::adapter_identity(&export.identity))
        {
            *root = adapter;
        }
    }
    let mut foreign = ForeignIndex::new(recipe, budget)?;

    charge_rows::<usize>(budget, groups.len() * 3)?;
    charge_rows::<Vec<usize>>(budget, groups.len())?;
    let mut pending = Vec::with_capacity(groups.len());
    let mut out = vec![Vec::new(); groups.len()];
    let mut indegree = vec![0; groups.len()];
    let member_count = addresses.len();
    charge_map::<&Identity, BoundIdentity>(budget, member_count)?;
    let mut identities = HashMap::with_capacity(member_count);
    for root in roots.iter().chain(&dispatch_roots) {
        if require_object(closure, ObjectKind::Group, recipe.groups[root.group].hash)? {
            pending.push(root.group);
        }
    }
    let mut binding = None;
    let mut conflict = None;
    let mut unsupported = None;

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
        if let Some(projection) = prepared.and_then(|p| p.projected(recipe.groups[group].hash)) {
            for hash in projection {
                budget.check()?;
                let child = recipe
                    .groups
                    .binary_search_by_key(&hash, |g| g.hash)
                    .map_err(|_| AdmissionError::Missing(hash))?;
                if std::mem::replace(&mut imported[child], true) {
                    continue;
                }
                require_object(closure, ObjectKind::Group, hash)?;
                for (row, indexed) in groups[child].members.iter().zip(&members[child]) {
                    budget.check()?;
                    let ordinal = indexed.body.ok_or(AdmissionError::Missing(row.body))?;
                    let body = &bodies[ordinal];
                    require_object(closure, ObjectKind::Body, row.body)?;
                    require_object(
                        closure,
                        ObjectKind::Annex,
                        recipe.bodies[ordinal].annex.hash,
                    )?;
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
            require_object(closure, ObjectKind::Body, row.body)?;
            require_object(closure, ObjectKind::Annex, recipe.bodies[body].annex.hash)?;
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
            if row.slots.len() != decoded.slots.len() + decoded.decoded.constant_slots.len() {
                binding.get_or_insert("group binding count differs from the body slots");
            }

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
                            if let Some(slot) = slot {
                                if slot.identity != function.function.identity
                                    || slot.signature.is_none()
                                {
                                    binding.get_or_insert(
                                        "slot identity differs from its bound foreign function",
                                    );
                                } else if let Slot::External(id) = decoded.decoded.slots[slot_index]
                                {
                                    let module = &decoded.decoded.module;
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
                        if require_object(
                            closure,
                            ObjectKind::Group,
                            recipe.groups[target.group].hash,
                        )? {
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

    if let Some(address) = foreign.extra() {
        return Err(AdmissionError::Extra(address));
    }
    for ((export, root), dispatch) in recipe.exports.iter().zip(&roots).zip(&dispatch_roots) {
        let body = members[root.group][root.member]
            .body
            .expect("walked export");
        check_export(recipe, export, &bodies[body])?;
        if export.role == Role::Publish {
            if root.group == dispatch.group && root.member == dispatch.member {
                return Err(AdmissionError::Unsupported(
                    "publication has no PACK-15 adapter",
                ));
            }
            let adapter = &bodies[members[dispatch.group][dispatch.member]
                .body
                .expect("walked adapter")];
            check_adapter(adapter, export, budget)?;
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
    let mut grants = BTreeMap::new();
    for grant in &recipe.launch.grants {
        if let Some(archive) = grant.archive {
            charge_rows::<(&str, ObjectRef)>(budget, 1)?;
            let interface = grant.values[0].as_str();
            if let Some(previous) = grants.insert(interface, archive)
                && previous != archive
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
        if let Some(archive) = grants.get(row.abi.interface)
            && archive != &row.archive
        {
            return Err(AdmissionError::Binding(
                "foreign function has no matching archive grant",
            ));
        }
    }
    let entry_body = members[entry.group][entry.member]
        .body
        .expect("walked entry body");
    check_launch(recipe, entry_body, bodies, budget)?;
    let backend = recipe.launch.backend;
    if !semantics.supports_target(backend, &recipe.launch.target) {
        return Err(AdmissionError::Unsupported("native backend target"));
    }
    if let Some(reason) = unsupported {
        return Err(AdmissionError::Unsupported(reason));
    }
    for (body, refs) in bodies.iter().zip(&recipe.bodies) {
        let require = |requirement: super::engine::Requirement| {
            budget.check()?;
            requirement.check(&body.identity, recipe, semantics)
        };
        if let Some(row) = prepared.and_then(|library| library.engine_row(refs.body.hash)) {
            super::engine::visit_installed(row, require)?;
        } else {
            super::engine::visit(&body.decoded.module, require)?;
        }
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
        &recipe.groups,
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

fn check_adapter(
    adapter: &Body,
    export: &Export,
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    let module = &adapter.decoded.module;
    let Some(body) = module.functions[0].body.as_ref() else {
        return Err(AdmissionError::Binding("missing Publish adapter body"));
    };
    let member =
        adapter.slots.iter().zip(&adapter.decoded.slots).find_map(
            |(slot, decoded)| match *decoded {
                Slot::External(function) if slot.identity == export.identity => Some(function),
                _ => None,
            },
        );
    for call in &body.calls {
        budget.check()?;
        if let Callee::Direct(function) = call.callee
            && Some(function) == member
        {
            return Ok(());
        }
    }
    Err(AdmissionError::Binding(
        "Publish adapter does not call its member",
    ))
}

fn check_export(recipe: &Recipe, export: &Export, body: &Body) -> Result<(), AdmissionError> {
    let declaration = body.annex.3.as_ref();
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
            let module = &body.decoded.module;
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
    if !allowed || body.annex.1.is_some() {
        return Err(AdmissionError::Binding(
            "member does not fit its export role",
        ));
    }
    Ok(())
}

fn index(
    recipe: &Recipe,
    groups: &[Group],
    budget: &Debit<'_>,
) -> Result<GroupIndex, AdmissionError> {
    charge_rows::<Vec<Member>>(budget, groups.len())?;
    let count = groups.iter().try_fold(0_usize, |count, group| {
        count
            .checked_add(group.members.len())
            .ok_or(AdmissionError::Limit(Limit::Members))
    })?;
    charge_rows::<Member>(budget, count)?;
    charge_map::<ContentHash, MemberIndex>(budget, count)?;
    let mut addresses = HashMap::with_capacity(count);
    let mut members = Vec::with_capacity(groups.len());
    for (group, rows) in groups.iter().enumerate() {
        let group_hash = recipe.groups[group].hash;
        let mut indexed = Vec::with_capacity(rows.members.len());
        for (member, row) in rows.members.iter().enumerate() {
            budget.check()?;
            let ordinal =
                u32::try_from(member).map_err(|_| AdmissionError::Limit(Limit::Members))?;
            let address = Group::member_address(group_hash, ordinal);
            if addresses
                .insert(address, MemberIndex { group, member })
                .is_some()
            {
                return Err(AdmissionError::Binding("duplicate member address"));
            }
            let body = recipe
                .bodies
                .binary_search_by_key(&row.body, |body| body.body.hash)
                .ok();
            indexed.push(Member { address, body });
        }
        members.push(indexed);
    }
    Ok(GroupIndex { members, addresses })
}

fn record_identity<'a>(
    identities: &mut HashMap<&'a Identity, BoundIdentity>,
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
    target: &Body,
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
    bodies: &[Body],
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    for (i, body) in bodies.iter().enumerate() {
        budget.check()?;
        if body.annex.1.is_some() != (i == entry) {
            return Err(AdmissionError::Binding(
                "startup parameters belong to the entry annex",
            ));
        }
        if body.annex.2.is_some() && i != entry {
            return Err(AdmissionError::Binding(
                "an error description belongs to the entry annex",
            ));
        }
    }
    let body = &bodies[entry];
    let module = &body.decoded.module;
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
    let parameters = body.annex.1.as_deref().expect("checked entry annex");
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
    let described = body
        .annex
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

// Record each internal edge when resolving the member's slots. The forward and
// reverse searches then prove strong connectivity without decoding an edge again.
// The edges of one group are given back when the next group is walked.
struct InternalEdges<'b> {
    forward: Vec<Vec<usize>>,
    reverse: Vec<Vec<usize>>,
    debit: Debit<'b>,
}

impl<'b> InternalEdges<'b> {
    fn new(members: usize, budget: &Debit<'b>) -> Result<Self, AdmissionError> {
        let debit = budget.scratch();
        charge_rows::<Vec<usize>>(&debit, members.saturating_mul(2))?;
        Ok(Self {
            forward: vec![Vec::new(); members],
            reverse: vec![Vec::new(); members],
            debit,
        })
    }

    fn push(&mut self, source: usize, target: usize) -> Result<(), AdmissionError> {
        self.debit.reserve(&mut self.forward[source], 1)?;
        self.forward[source].push(target);
        self.debit.reserve(&mut self.reverse[target], 1)?;
        self.reverse[target].push(source);
        Ok(())
    }

    fn strongly_connected(&self) -> Result<bool, AdmissionError> {
        let n = self.forward.len();
        if n <= 1 {
            return Ok(n == 1);
        }
        let budget = self.debit.scratch();
        charge_rows::<bool>(&budget, n)?;
        charge_rows::<usize>(&budget, n)?;
        let mut seen = vec![false; n];
        let mut pending = Vec::with_capacity(n);
        for graph in [&self.forward, &self.reverse] {
            seen.fill(false);
            seen[0] = true;
            pending.push(0);
            let mut reached = 0;
            while let Some(node) = pending.pop() {
                reached += 1;
                for &target in &graph[node] {
                    budget.check()?;
                    if !std::mem::replace(&mut seen[target], true) {
                        pending.push(target);
                    }
                }
            }
            if reached != n {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Only requested groups need to be ordered. An external address outside
/// this subset either already lives with the receiver or is its refusal.
pub(super) fn send_order(
    recipe: &Recipe,
    groups: &[Group],
    budget: &Debit<'_>,
) -> Result<Vec<usize>, AdmissionError> {
    // Only the order outlives the walk.
    let work = budget.scratch();
    let GroupIndex { addresses, .. } = index(recipe, groups, &work)?;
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

fn acyclic(
    graph: &[Vec<usize>],
    mut indegree: Vec<usize>,
    mut pending: Vec<usize>,
    budget: &Debit<'_>,
    mut visit: impl FnMut(usize),
) -> Result<bool, AdmissionError> {
    pending.extend(
        indegree
            .iter()
            .enumerate()
            .filter_map(|(i, &n)| (n == 0).then_some(i)),
    );
    let mut removed = 0;
    while let Some(node) = pending.pop() {
        budget.check()?;
        removed += 1;
        visit(node);
        for &target in &graph[node] {
            budget.check()?;
            indegree[target] -= 1;
            if indegree[target] == 0 {
                pending.push(target);
            }
        }
    }
    Ok(removed == graph.len())
}

pub(super) fn verify_archives(
    recipe: &Recipe,
    budget: &Debit<'_>,
    mut load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<crate::foreign_archive::LinkArchives, AdmissionError> {
    let mut link_archives = crate::foreign_archive::LinkArchives::default();
    if recipe.has_foreign() {
        charge_rows::<crate::foreign_archive::ArchiveOrigin<'_>>(
            budget,
            recipe.foreign_modules.len(),
        )?;
        for leaf in &recipe.foreign_modules {
            let target = &recipe.launch.target;
            if let Some(module) = leaf.wasm() {
                let bytes = load(ObjectKind::ForeignArchive, &module, budget)?;
                let artifact = crate::foreign_archive::contained::compile_bytes(
                    leaf,
                    module.hash.0,
                    &module.hash.to_string(),
                    &bytes,
                    target,
                    None,
                )?;
                link_archives.contain(module.hash, artifact);
                continue;
            }
            let row = leaf
                .targets()
                .binary_search_by(|row| row.target.cmp(target))
                .expect("the checked archive inventory selects a row for each leaf");
            let archive = leaf.targets()[row].archive;
            link_archives.admit(archive, leaf, target, None, budget, || {
                load(ObjectKind::ForeignArchive, &archive, budget)
            })?;
        }
        link_archives.definitions(&budget.scratch())?;
        for archive in &recipe.foreign_archives {
            if !link_archives.contains(archive.hash) {
                load(ObjectKind::ForeignArchive, archive, budget)?;
            }
        }
    }
    Ok(link_archives)
}
