//! Bounded admission of attested release recipes on a host's control socket.

mod archives;
mod bundle;
mod closure;
mod dev_frames;
pub use dev_frames::DevFrames;
pub(crate) mod engine;
pub use closure::read_stored_recipe;
#[cfg(test)]
pub(crate) mod code_store;
mod exchange;
pub(crate) mod packed;
mod prepared;
use crate::installation::PreparedObjects;
#[cfg(test)]
use prepared::admit_local_with_verifier;
use prepared::{HostInstallation, VerifyCore};
pub use prepared::{admit_local, admit_local_installed, admit_local_serving};
pub mod incident;
pub mod limits;
#[cfg(test)]
mod operation_tags;
mod reservation;
mod types;
pub use types::{AdmissionError, Limit, LimitContext};
pub(crate) use types::{BodySource, SlotContract};
use types::{BodySummary, bind_module_constants};
mod verdict;
pub(crate) use verdict::{AdmittedAnnex, AdmittedModule, AssemblyUnit, ExportClosure};
pub use verdict::{RuntimeRelease, Verdicts};
#[cfg(test)]
mod wf_laws;

pub use crate::code_store::ObjectKind;
use crate::code_store::{CodeStore, Object};
pub use bundle::{
    AdmittedPublication, admit_bundle, admit_publication, export_bundle,
    frame_limit as publication_bundle_limit, send_candidate,
};
pub use exchange::{ControlConnection, send_release, send_release_objects, send_release_until};
use hirsel_pkg::publication_closure::ExactClosure;
pub use reservation::AdmissionStore;

use exchange::Exchange;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::address::Group;
use hirsel_core_ir::decode::Debit;
pub use hirsel_core_ir::normal::EngineTag;
use hirsel_core_ir::normal::{self, Annex, DecodedBody};
use hirsel_core_ir::release_recipe::{Backend, ObjectRef, Recipe};
use hirsel_core_ir::{FuncId, Identity};
use limits::{budget, deadline};
use reservation::{ListedObject, Listing, Reservation};
use std::collections::btree_map::Entry;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ObjectKey {
    pub kind: ObjectKind,
    pub hash: ContentHash,
}

/// Limits for one admission. The store separately owns the host-wide staging limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdmissionLimits {
    pub recipe_bytes: usize,
    pub closure_objects: usize,
    pub object_bytes: u64,
    pub decoded_bytes: usize,
    pub members: usize,
    pub edges: usize,
    pub nesting: usize,
    pub outstanding: usize,
    /// Required for the socket exchange. Local verification has no deadline.
    pub timeout: Option<Duration>,
}

/// The implementation table belongs to the engine installation, not the sender.
pub trait BackendSemantics {
    fn supports_target(&self, backend: Backend, target: &str) -> bool;
    fn supports_builtin(&self, backend: Backend, identity: &Identity, version: u32) -> bool;
    fn supports_tag(&self, backend: Backend, tag: EngineTag) -> bool;
}

/// The semantics implemented by this installation's two native engines.
pub struct NativeSemantics;

impl BackendSemantics for NativeSemantics {
    fn supports_target(&self, backend: Backend, target: &str) -> bool {
        match backend {
            Backend::Cranelift => crate::Backend::Cranelift,
            Backend::Llvm => crate::Backend::Llvm,
        }
        .supports_target(target)
    }

    fn supports_builtin(&self, backend: Backend, identity: &Identity, version: u32) -> bool {
        match backend {
            Backend::Cranelift | Backend::Llvm => {
                identity.dictionaries.is_empty()
                    && identity.closures.is_empty()
                    && hirsel_core_ir::address::builtin_semantics_number(&identity.definition)
                        == Some(version)
            }
        }
    }

    fn supports_tag(&self, backend: Backend, tag: EngineTag) -> bool {
        match backend {
            Backend::Cranelift | Backend::Llvm => tag.is_defined(),
        }
    }
}

/// A checked recipe and the verified inputs to assembly.
/// Decoded `Module` and `Annex` payloads are streamed and dropped during verification;
/// only compact per-body summaries, the single `Serve` entry, and an on-demand `BodySource`
/// are retained.
pub struct VerifiedRelease {
    root: ContentHash,
    recipe_bytes: Vec<u8>,
    recipe: Recipe,
    groups: Vec<Group>,
    group_hashes: Vec<ContentHash>,
    bodies: Vec<BodySummary>,
    serve_entry: (DecodedBody, std::sync::Arc<Annex>),
    source: std::sync::Arc<BodySource>,
    export_groups: Vec<Vec<usize>>,
    place_groups: Option<Vec<usize>>,
    pub(crate) link_archives: crate::foreign_archive::LinkArchives,
}

pub type VerifiedParts = (
    ContentHash,
    Recipe,
    Vec<Group>,
    Vec<Identity>,
    Vec<Vec<usize>>,
);

impl VerifiedRelease {
    pub fn foreign_audits(
        &self,
    ) -> impl Iterator<Item = &crate::foreign_archive::late_load::ArchiveAudit> {
        self.link_archives.closure_audits()
    }
    /// Resolve a Loader parameter of this admitted release in the pack host's
    /// approved pools for this launch. Pool handles have process-local identity.
    pub fn resolve_loader(
        &self,
        ordinal: usize,
        issued_handle: impl FnOnce(&str) -> Option<u64>,
    ) -> io::Result<u64> {
        use hirsel_core_ir::release_recipe::GrantKind;
        let binding = self
            .recipe
            .launch
            .grants
            .get(ordinal)
            .filter(|binding| binding.kind == GrantKind::Loader)
            .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "Loader not granted"))?;
        let [pool] = binding.values.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing Loader pool",
            ));
        };
        issued_handle(pool)
            .filter(|handle| *handle != 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("Loader pool {pool} unavailable"),
                )
            })
    }

    /// Groups in ascending content-hash order (loose + inline merged).
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// Content hash of group `index` in unified group order.
    pub fn group_hash(&self, index: usize) -> ContentHash {
        self.group_hashes[index]
    }

    pub(crate) fn source(&self) -> std::sync::Arc<BodySource> {
        std::sync::Arc::clone(&self.source)
    }

    /// Verified body count in recipe order.
    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Verified body identity in recipe order.
    pub fn body_identity(&self, index: usize) -> Option<&Identity> {
        self.bodies.get(index).map(|body| &body.identity)
    }

    pub fn into_parts(self) -> VerifiedParts {
        let bodies = self.bodies.into_iter().map(|body| body.identity).collect();
        (
            self.root,
            self.recipe,
            self.groups,
            bodies,
            self.export_groups,
        )
    }
}

/// The verified inputs and their collection and staging leases.
pub struct AdmittedRelease<'a, R = VerifiedRelease> {
    pub exec_lines: String,
    release: R,
    lease: ReleaseLease<'a>,
}

impl<'a, R> AdmittedRelease<'a, R> {
    pub fn release(&self) -> &R {
        &self.release
    }

    /// Move the verified inputs into assembly while retaining the host's leases.
    pub fn into_parts(self) -> (R, ReleaseLease<'a>) {
        (self.release, self.lease)
    }

    pub fn staged_objects(&self) -> impl Iterator<Item = (ObjectKey, PathBuf)> + '_ {
        self.lease.staged_objects()
    }
}

/// Keeps the staged files and collection pins until the host has published its
/// durable roots. Dropping the lease frees the pins and discards staging.
pub struct ReleaseLease<'a>(Reservation<'a>);

impl ReleaseLease<'_> {
    /// The private files containing verified objects received in this attempt.
    pub fn staged_objects(&self) -> impl Iterator<Item = (ObjectKey, PathBuf)> + '_ {
        self.0
            .objects
            .iter()
            .filter(|(_, row)| row.received)
            .map(|(&key, _)| (key, self.0.staged_path(key).expect("received in staging")))
    }

    pub(crate) fn body_source(&self, packs: &[ObjectRef]) -> BodySource {
        self.0.body_source(packs)
    }

    pub fn publish(&self, store: &CodeStore, recipe: &[u8]) -> io::Result<()> {
        self.0.publish_installed(store)?;
        for (key, path) in self.staged_objects() {
            store.publish_staged(key.kind, key.hash, &path)?;
        }
        store.put(ObjectKind::Recipe, recipe)?;
        Ok(())
    }
}

impl AdmissionStore {
    fn admit_exchange<R>(
        &self,
        connection: &mut ControlConnection,
        host: HostInstallation,
        limits: &AdmissionLimits,
        deadline: Instant,
        recording: bool,
        approved_foreign: Option<&std::collections::BTreeSet<String>>,
        approved_exec: Option<(&std::collections::BTreeSet<String>, &Path)>,
        attested: Option<ContentHash>,
        check_recipe: impl FnOnce(&Recipe) -> Result<(), AdmissionError>,
        verify: impl FnOnce(
            ContentHash,
            Vec<u8>,
            Recipe,
            &Reservation<'_>,
            &Debit<'_>,
        ) -> Result<R, AdmissionError>,
    ) -> Result<AdmittedRelease<'_, R>, AdmissionError> {
        let offer = crate::meter::trace::span("admission offer and reservation");
        let mut exchange = Exchange::new(connection, deadline);
        let (root, recipe_bytes) = exchange.recipe(limits.recipe_bytes)?;
        check_recipe_hash(&recipe_bytes, root)?;
        if attested.is_some_and(|attested| attested != root) {
            return Err(AdmissionError::Malformed(
                "the recipe is not the attested root",
            ));
        }

        let budget = budget(limits, Some(deadline));
        let held = budget.debit();
        let recipe = Recipe::decode(&recipe_bytes, &held).map_err(|e| {
            AdmissionError::from(e).with_limit_context(
                Some(root),
                Some(ObjectKind::Recipe),
                Some(root),
            )
        })?;
        if recording && let Some(reason) = crate::reachability::foreign_recording_refusal(&recipe) {
            return Err(AdmissionError::RecordingForeign(reason));
        }
        if let Some(approved) = approved_foreign
            && let Some(reason) =
                crate::native::recipe_build::foreign_grant_refusal(&recipe, approved)
        {
            return Err(AdmissionError::Refused(reason));
        }
        check_recipe(&recipe)?;
        let exec_lines = if let Some((approved, workdir)) = approved_exec {
            if let Some(reason) = crate::exec_launch::refuse_missing(&recipe, approved) {
                return Err(AdmissionError::Refused(reason));
            }
            crate::exec_launch::approval_lines(&recipe, workdir).map_err(AdmissionError::Refused)?
        } else {
            String::new()
        };
        let prepared = host
            .resolve(&recipe, &held)
            .map_err(|e| e.with_limit_context(Some(root), None, None))?;
        let objects = listed_objects(root, &recipe, limits, &held)?;
        let mut reservation = self.reserve(root, objects, prepared, limits.outstanding, &held)?;
        drop(offer);
        let transfer_span = crate::meter::trace::span("admission object transfer");
        transfer(
            root,
            &mut exchange,
            &mut reservation,
            limits.object_bytes,
            &held,
        )?;

        drop(transfer_span);
        let _verification = crate::meter::trace::span("admission verification");
        let release = verify(root, recipe_bytes, recipe, &reservation, &held)
            .map_err(|e| e.with_limit_context(Some(root), None, None))?;
        exchange
            .check_deadline()
            .map_err(|e| e.with_limit_context(Some(root), None, None))?;
        Ok(AdmittedRelease {
            exec_lines,
            release,
            lease: ReleaseLease(reservation),
        })
    }
}

fn verify_release<const ASSEMBLY: bool>(
    root: ContentHash,
    recipe_bytes: Vec<u8>,
    recipe: Recipe,
    listing: &Listing,
    budget: &Debit<'_>,
    semantics: &impl BackendSemantics,
    verify_core: VerifyCore<'_>,
    prepared: Option<&PreparedObjects>,
    source: std::sync::Arc<BodySource>,
    mut load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<VerifiedRelease, AdmissionError> {
    let inventory_memory = budget.scratch();
    charge_rows::<(ObjectKey, bool)>(
        &inventory_memory,
        listing.len().saturating_add(1).saturating_mul(4),
    )
    .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root)))?;
    let root_key = ObjectKey {
        kind: ObjectKind::Recipe,
        hash: root,
    };
    let mut closure = ExactClosure::new(listing.keys().copied().chain([root_key]));
    closure.require(root_key);
    let mut frames = match &verify_core {
        VerifyCore::Dev { frames, reread, .. } => dev_frames::Frames::new(Some(frames), *reread),
        _ => dev_frames::Frames::new(None, false),
    };
    let loose_groups = decode_rows(&recipe.groups, budget, |object, budget| {
        frames
            .group(object, budget, || {
                let raw_scratch = budget.scratch();
                load(ObjectKind::Group, object, &raw_scratch)
            })
            .map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Group), Some(object.hash))
            })
    })
    .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Group), None))?;
    let (groups, group_hashes, group_is_loose) =
        packed::merge_groups(root, &recipe, loose_groups, budget)?;
    let decode = crate::meter::trace::span("admission stream-verify bodies and contracts");
    let trusted = match verify_core {
        VerifyCore::Admission | VerifyCore::Dev { .. } => prepared,
        #[cfg(test)]
        VerifyCore::Strict => None,
    };
    let mut first_engine_err: Option<AdmissionError> = None;
    let mut first_wf_err: Option<AdmissionError> = None;
    let mut entry_candidate: Option<(usize, DecodedBody, std::sync::Arc<Annex>)> = None;
    let mut bodies = packed::stream_verify_bodies(
        root,
        &recipe,
        &mut frames,
        budget,
        semantics,
        &verify_core,
        trusted,
        prepared,
        &mut first_engine_err,
        &mut first_wf_err,
        &mut entry_candidate,
        &mut load,
    )?;
    drop(decode);
    let bindings = crate::meter::trace::span("admission check bindings");
    archives::check_foreign_archive_bindings(&recipe, &budget.scratch(), &mut closure)
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::ForeignArchive), None))?;
    let entry_ref = entry_candidate
        .as_ref()
        .map(|(idx, decoded, annex)| (*idx, decoded, annex.as_ref()));
    let mut pack_cache: packed::PackCache<'_> = None;
    let export_groups = closure::check_bindings(
        &recipe,
        &groups,
        &group_hashes,
        &group_is_loose,
        &bodies,
        semantics,
        budget,
        &mut closure,
        trusted,
        entry_ref,
        first_engine_err,
        &mut |body_idx, scratch| {
            packed::decode_body_for(
                root,
                &recipe,
                body_idx,
                budget,
                scratch,
                &mut pack_cache,
                &mut load,
            )
        },
    )
    .map_err(|e| e.with_limit_context(Some(root), None, None))?;
    let values = decode_rows(&recipe.values, budget, |object, budget| {
        frames
            .value(object, budget, || {
                let raw_scratch = budget.scratch();
                load(ObjectKind::Value, object, &raw_scratch)
            })
            .map_err(|e| {
                e.with_limit_context(Some(root), Some(ObjectKind::Value), Some(object.hash))
            })
    })
    .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Value), None))?;
    bind_constant_slots(
        root,
        &recipe,
        &groups,
        &mut bodies,
        values,
        budget,
        &mut closure,
        &verify_core,
        prepared,
        &mut first_wf_err,
        &mut entry_candidate,
        &mut |body_idx, scratch| {
            packed::decode_body_for(
                root,
                &recipe,
                body_idx,
                budget,
                scratch,
                &mut pack_cache,
                &mut load,
            )
        },
    )?;
    drop(pack_cache);
    if let Some(extra) = closure.extra() {
        return Err(AdmissionError::Extra(extra.hash));
    }
    drop((closure, inventory_memory));
    drop(bindings);
    if let Some(err) = first_wf_err {
        return Err(err);
    }
    let link_archives = if ASSEMBLY {
        archives::verify_archives(root, &recipe, budget, load)?
    } else {
        crate::foreign_archive::LinkArchives::default()
    };
    budget
        .check()
        .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
    let next = frames.next;
    if let VerifyCore::Dev { frames: prior, .. } = verify_core {
        *prior = next;
    }
    let (entry_idx, entry_decoded, entry_annex) =
        entry_candidate.expect("checked Serve entry carries startup parameters");
    if let Some(probe) = crate::assembly_memory::Probe::enabled() {
        probe.sample("admission", 0, recipe.bodies[entry_idx].body.len);
    }
    Ok(VerifiedRelease {
        root,
        recipe_bytes,
        recipe,
        groups,
        group_hashes,
        bodies,
        serve_entry: (entry_decoded, entry_annex),
        source,
        export_groups: export_groups.exports,
        place_groups: export_groups.place,
        link_archives,
    })
}

fn require_object(
    closure: &mut ExactClosure<ObjectKey>,
    kind: ObjectKind,
    hash: ContentHash,
) -> Result<bool, AdmissionError> {
    closure
        .require(ObjectKey { kind, hash })
        .ok_or(AdmissionError::Missing(hash))
}

/// Bind every constant slot of the closure to its value (PROG-10), so no
/// verified body holds an unbound computed constant: a member's group binds
/// each slot `Value(h)`, and the value object whose claim is `h` must have the
/// slot's type and hash to `h` under it.
#[allow(clippy::too_many_arguments)]
fn bind_constant_slots(
    root: ContentHash,
    recipe: &Recipe,
    groups: &[Group],
    bodies: &mut [BodySummary],
    values: Vec<(ContentHash, ContentHash, hirsel_core_ir::StaticValue)>,
    budget: &Debit<'_>,
    closure: &mut ExactClosure<ObjectKey>,
    verify_core: &VerifyCore<'_>,
    prepared: Option<&PreparedObjects>,
    first_wf_err: &mut Option<AdmissionError>,
    entry_candidate: &mut Option<(usize, DecodedBody, std::sync::Arc<Annex>)>,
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
    let mut with_constants = Vec::new();
    for member in groups.iter().flat_map(|group| &group.members) {
        budget
            .check()
            .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
        let at = recipe
            .bodies
            .binary_search_by_key(&member.body, |row| row.body.hash)
            .map_err(|_| AdmissionError::Missing(member.body))?;
        if !bodies[at].constant_slots.is_empty() {
            with_constants.push((recipe.bodies[at].pack, at, member));
        }
    }
    with_constants.sort_by_key(|&(pack, _, _)| pack);
    for (_, at, member) in with_constants {
        budget
            .check()
            .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
        let body = &mut bodies[at];
        let body_scratch = budget.scratch();
        let mut decoded = load_body(at, &body_scratch)?;
        let function_slots = body.slots.len();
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
        let pair = &recipe.bodies[at];
        match verify_core.check(pair, &decoded, prepared, &budget.scratch()) {
            Ok(()) => {}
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
        drop((decoded, body_scratch));
    }
    Ok(())
}

fn listed_objects(
    root: ContentHash,
    recipe: &Recipe,
    limits: &AdmissionLimits,
    budget: &Debit<'_>,
) -> Result<Listing, AdmissionError> {
    let loose_bodies = recipe.bodies.iter().filter(|b| b.pack.is_none()).count();
    let raw_count = loose_bodies
        .checked_mul(2)
        .and_then(|n| n.checked_add(recipe.groups.len()))
        .and_then(|n| n.checked_add(recipe.packs.len()))
        .and_then(|n| n.checked_add(recipe.values.len()))
        .and_then(|n| n.checked_add(recipe.foreign_archives.len()));
    let count = raw_count
        .filter(|&n| n <= limits.closure_objects)
        .ok_or_else(|| {
            AdmissionError::limit_with(
                Limit::ClosureObjects,
                LimitContext {
                    recipe: Some(root),
                    object_kind: Some(ObjectKind::Recipe),
                    hash: Some(root),
                    used: Some(raw_count.map_or(u64::MAX, |n| n as u64)),
                    limit: Some(limits.closure_objects as u64),
                },
            )
        })?;
    if recipe.total_groups() > limits.members {
        return Err(AdmissionError::limit_with(
            Limit::Members,
            LimitContext {
                recipe: Some(root),
                object_kind: Some(ObjectKind::Recipe),
                hash: Some(root),
                used: Some(recipe.total_groups() as u64),
                limit: Some(limits.members as u64),
            },
        ));
    }
    charge_rows::<(ObjectKey, ListedObject)>(budget, count.saturating_mul(4))
        .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root)))?;
    let mut objects = Listing::new();
    let mut total = 0_u64;
    let rows = recipe
        .groups
        .iter()
        .map(|object| (ObjectKind::Group, object))
        .chain(recipe.packs.iter().map(|object| (ObjectKind::Body, object)))
        .chain(
            recipe
                .bodies
                .iter()
                .filter(|row| row.pack.is_none())
                .flat_map(|row| {
                    [
                        (ObjectKind::Body, &row.body),
                        (ObjectKind::Annex, &row.annex),
                    ]
                }),
        )
        .chain(
            recipe
                .values
                .iter()
                .map(|object| (ObjectKind::Value, object)),
        )
        .chain(
            recipe
                .foreign_archives
                .iter()
                .map(|object| (ObjectKind::ForeignArchive, object)),
        );
    for (kind, row) in rows {
        budget.check().map_err(|e| {
            AdmissionError::from(e).with_limit_context(Some(root), Some(kind), Some(row.hash))
        })?;
        let key = ObjectKey {
            kind,
            hash: row.hash,
        };
        match objects.entry(key) {
            Entry::Occupied(entry) if entry.get().len != row.len => {
                return Err(AdmissionError::Malformed(
                    "inconsistent lengths for an annex",
                ));
            }
            Entry::Occupied(_) => {}
            Entry::Vacant(entry) => {
                let next = total.checked_add(row.len);
                total = next
                    .filter(|&total| total <= limits.object_bytes)
                    .ok_or_else(|| {
                        AdmissionError::limit_with(
                            Limit::ObjectBytes,
                            LimitContext {
                                recipe: Some(root),
                                object_kind: Some(kind),
                                hash: Some(row.hash),
                                used: Some(next.unwrap_or(u64::MAX)),
                                limit: Some(limits.object_bytes),
                            },
                        )
                    })?;
                entry.insert(ListedObject::new(row.len));
            }
        }
    }
    Ok(objects)
}

fn transfer(
    root: ContentHash,
    exchange: &mut Exchange<'_>,
    reservation: &mut Reservation<'_>,
    max_bytes: u64,
    budget: &Debit<'_>,
) -> Result<(), AdmissionError> {
    let needs = reservation
        .objects
        .iter()
        .filter_map(|(&key, row)| row.needed().then_some(key));
    exchange.need(needs.clone().count(), needs)?;
    while let Some(key) = exchange.next_key()? {
        let len = reservation
            .objects
            .get(&key)
            .filter(|row| row.needed())
            .ok_or(AdmissionError::Unsolicited(key))?
            .len;
        let frame_len = exchange.length()?;
        if frame_len > len {
            return Err(AdmissionError::limit_with(
                Limit::ObjectBytes,
                LimitContext {
                    recipe: Some(root),
                    object_kind: Some(key.kind),
                    hash: Some(key.hash),
                    used: Some(frame_len),
                    limit: Some(len),
                },
            ));
        }
        if frame_len != len {
            return Err(AdmissionError::Malformed(
                "object frame length differs from the recipe",
            ));
        }
        let path = reservation
            .staged_path(key)
            .expect("needed object has staging");
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        exchange
            .object(key, len, max_bytes, &mut file)
            .map_err(|e| e.with_limit_context(Some(root), Some(key.kind), Some(key.hash)))?;
        reservation
            .objects
            .get_mut(&key)
            .expect("listed object")
            .received = true;
    }
    if let Some((key, _)) = reservation.objects.iter().find(|(_, row)| row.needed()) {
        return Err(AdmissionError::Missing(key.hash));
    }
    budget
        .check()
        .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
    Ok(())
}

fn decode_rows<T, U>(
    rows: &[T],
    budget: &Debit<'_>,
    mut decode: impl FnMut(&T, &Debit<'_>) -> Result<U, AdmissionError>,
) -> Result<Vec<U>, AdmissionError> {
    charge_rows::<U>(budget, rows.len())?;
    let mut decoded = Vec::with_capacity(rows.len());
    for row in rows {
        budget.check()?;
        decoded.push(decode(row, budget)?);
    }
    Ok(decoded)
}

fn read_recipe(
    store: &CodeStore,
    root: ContentHash,
    max_bytes: usize,
    budget: &Debit<'_>,
) -> Result<Vec<u8>, AdmissionError> {
    let file = open_object(store, ObjectKind::Recipe, root)?;
    let len = file.len();
    if len > max_bytes as u64 {
        return Err(AdmissionError::limit_with(
            Limit::RecipeBytes,
            LimitContext {
                recipe: Some(root),
                object_kind: Some(ObjectKind::Recipe),
                hash: Some(root),
                used: Some(len),
                limit: Some(max_bytes as u64),
            },
        ));
    }
    read_verified(
        file,
        ObjectKind::Recipe,
        &ObjectRef { hash: root, len },
        budget,
    )
    .map_err(|e| e.with_limit_context(Some(root), Some(ObjectKind::Recipe), Some(root)))
}

fn open_object(
    store: &CodeStore,
    kind: ObjectKind,
    hash: ContentHash,
) -> Result<Object, AdmissionError> {
    store
        .open(kind, hash)
        .map_err(|error| object_error(hash, error))
}

fn object_error(hash: ContentHash, error: io::Error) -> AdmissionError {
    match error.kind() {
        io::ErrorKind::NotFound => AdmissionError::Missing(hash),
        _ => AdmissionError::Io(error),
    }
}

pub(crate) fn read_stored_object(
    store: &CodeStore,
    kind: ObjectKind,
    object: &ObjectRef,
    budget: &Debit<'_>,
) -> Result<Vec<u8>, AdmissionError> {
    read_verified(open_object(store, kind, object.hash)?, kind, object, budget)
}

fn read_verified(
    mut file: Object,
    kind: ObjectKind,
    object: &ObjectRef,
    budget: &Debit<'_>,
) -> Result<Vec<u8>, AdmissionError> {
    if file.len() != object.len {
        return Err(AdmissionError::Hash(object.hash));
    }
    let length = usize::try_from(object.len).map_err(|_| {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                object_kind: Some(kind),
                hash: Some(object.hash),
                used: Some(object.len),
                ..LimitContext::default()
            },
        )
    })?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(|_| {
        AdmissionError::limit_with(
            Limit::ObjectBytes,
            LimitContext {
                object_kind: Some(kind),
                hash: Some(object.hash),
                used: Some(object.len),
                ..LimitContext::default()
            },
        )
    })?;
    let mut scratch = [0; 8192];
    while bytes.len() < length {
        budget.check().map_err(|e| {
            AdmissionError::from(e).with_limit_context(None, Some(kind), Some(object.hash))
        })?;
        let size = (length - bytes.len()).min(scratch.len());
        let n = file
            .read(&mut scratch[..size])
            .map_err(AdmissionError::Io)?;
        if n == 0 {
            return Err(AdmissionError::Hash(object.hash));
        }
        bytes.extend_from_slice(&scratch[..n]);
    }
    if file.read(&mut [0; 1]).map_err(AdmissionError::Io)? != 0 {
        return Err(AdmissionError::Hash(object.hash));
    }
    if kind == ObjectKind::Recipe {
        check_recipe_hash(&bytes, object.hash)?;
    } else {
        check_hash(kind.hash(&bytes), object.hash)?;
    }
    budget.check().map_err(|e| {
        AdmissionError::from(e).with_limit_context(None, Some(kind), Some(object.hash))
    })?;
    Ok(bytes)
}

fn check_recipe_hash(bytes: &[u8], root: ContentHash) -> Result<(), AdmissionError> {
    if Recipe::obsolete_root(bytes, root) {
        return Err(AdmissionError::Unsupported("code frame version"));
    }
    check_hash(Recipe::hash(bytes), root)
}

fn check_hash(actual: ContentHash, expected: ContentHash) -> Result<(), AdmissionError> {
    if actual != expected {
        return Err(AdmissionError::Hash(expected));
    }
    Ok(())
}

fn charge_map<K, V>(budget: &Debit<'_>, count: usize) -> Result<(), AdmissionError> {
    // Bound hash-table growth and its control bytes as well as the entries.
    charge_rows::<(K, V, u8)>(budget, count.saturating_mul(4))
}

fn charge_rows<T>(budget: &Debit<'_>, count: usize) -> Result<(), AdmissionError> {
    let size = count.checked_mul(size_of::<T>()).ok_or_else(|| {
        AdmissionError::limit_with(
            Limit::DecodeBytes,
            LimitContext {
                used: Some(u64::MAX),
                limit: Some(budget.limit_bytes() as u64),
                ..LimitContext::default()
            },
        )
    })?;
    budget.charge_bytes(size)?;
    Ok(())
}
