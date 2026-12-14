//! Bounded admission of attested release recipes on a host's control socket.

mod bundle;
mod dev_frames;
pub use dev_frames::DevFrames;
pub(crate) use hirsel_code_admission::engine;
pub use hirsel_core_check::recipe_store::{read_listed_recipe, read_stored_recipe};
#[cfg(test)]
pub(crate) mod code_store;
mod exchange;
pub(crate) mod packed;
mod prepared;
use crate::installation::PreparedObjects;
use hirsel_code_admission::{
    BodySummary, VerifyCore, bind_module_constants, prepared::PreparedEvidence,
};
use prepared::HostInstallation;
#[cfg(test)]
use prepared::admit_local_with_verifier;
pub use prepared::{admit_local, admit_local_installed, admit_local_serving};
pub mod incident;
pub use hirsel_code_admission::limits;
#[cfg(test)]
mod operation_tags;
mod reservation;
mod types;
pub(crate) use hirsel_code_admission::SlotContract;
pub use hirsel_code_admission::{
    AdmissionError, AdmissionLimits, BackendSemantics, EngineTag, Limit, LimitContext, ObjectKey,
};
use hirsel_code_admission::{charge_rows, check_hash, check_recipe_hash, decode_rows};
pub(crate) use types::BodySource;
mod verdict;
pub(crate) use verdict::{
    AdmittedAnnex, AdmittedModule, AssemblyUnit, ExportClosure, ProjectionRows,
};
pub use verdict::{RuntimeRelease, Verdicts};
#[cfg(test)]
mod wf_laws;

pub use crate::code_store::ObjectKind;
use crate::code_store::{CodeStore, Object};
pub use bundle::{
    admit_bundle, export_bundle, frame_limit as publication_bundle_limit, send_candidate,
};
pub use exchange::{
    ControlConnection, send_fetched_release, send_release, send_release_objects, send_release_until,
};
pub use reservation::AdmissionStore;

use exchange::Exchange;
#[cfg(test)]
use hirsel_code_admission::listing::ListedObject;
use hirsel_code_admission::listing::{Listing, listed_objects};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::Identity;
use hirsel_core_ir::address::Group;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::normal::{Annex, DecodedBody};
use hirsel_core_ir::release_recipe::{Backend, ObjectRef, Recipe};
#[cfg(test)]
use hirsel_core_ir::{FuncId, normal};
use limits::{budget, deadline};
use reservation::Reservation;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Instant;

pub use hirsel_code_admission::NativeSemantics;

/// A checked recipe and the verified inputs to assembly.
/// Decoded `Module` and `Annex` payloads are streamed and dropped during verification;
/// only compact per-body summaries, the single `Serve` entry, and an on-demand `BodySource`
/// are retained.
pub struct VerifiedRelease {
    root: ContentHash,
    recipe_bytes: Vec<u8>,
    recipe: Recipe,
    groups: Vec<std::sync::Arc<Group>>,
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
    Vec<std::sync::Arc<Group>>,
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
        use hirsel_core_ids::launch::GrantKind;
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
    pub fn groups(&self) -> &[std::sync::Arc<Group>] {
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
    pub(crate) fn root(&self) -> ContentHash {
        self.0.root()
    }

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
        approved_exec: Option<(
            &std::collections::BTreeSet<String>,
            crate::exec_launch::PolicyDir<'_>,
        )>,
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
        let exec_lines = if let Some((approved, at)) = approved_exec {
            if let Some(reason) = crate::exec_launch::refuse_missing(&recipe, approved) {
                return Err(AdmissionError::Refused(reason));
            }
            crate::exec_launch::approval_lines(&recipe, at).map_err(AdmissionError::Refused)?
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

fn verify_archives(
    root: ContentHash,
    recipe: &Recipe,
    budget: &Debit<'_>,
    load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<crate::foreign_archive::LinkArchives, AdmissionError> {
    let inputs = hirsel_code_admission::verify_archives(
        root,
        recipe,
        budget,
        hirsel_code_admission_host::compile_recipe_module,
        load,
    )?;
    Ok(crate::foreign_archive::LinkArchives::from_checked(
        inputs, recipe,
    ))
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
    load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
) -> Result<VerifiedRelease, AdmissionError> {
    let (checked, link_archives) = hirsel_code_admission::verify_release(
        root,
        &recipe,
        listing.keys().copied(),
        budget,
        semantics,
        verify_core,
        prepared.map(|objects| PreparedEvidence(&objects.libraries)),
        load,
        |budget, load| {
            if ASSEMBLY {
                verify_archives(root, &recipe, budget, load)
            } else {
                Ok(crate::foreign_archive::LinkArchives::default())
            }
        },
    )?;
    if let Some(probe) = crate::assembly_memory::Probe::enabled() {
        probe.sample("admission", 0, recipe.bodies[checked.entry_idx].body.len);
    }
    Ok(VerifiedRelease {
        root,
        recipe_bytes,
        recipe,
        groups: checked.groups,
        group_hashes: checked.group_hashes,
        bodies: checked.bodies,
        serve_entry: checked.serve_entry,
        source,
        export_groups: checked.export_groups,
        place_groups: checked.place_groups,
        link_archives,
    })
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
