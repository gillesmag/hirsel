//! Only the launcher that verified these objects can supply their decoded facts.
use super::*;
use hirsel_core_ir::address::Binding;
use hirsel_core_ir::release_recipe::BodyRef;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

enum AdmittedBody {
    Stored(Arc<BodySource>, BodyRef),
    Verified(Box<[u8]>),
    Shared(Arc<hirsel_core_ir::Module>),
}

pub(crate) struct AdmittedModule {
    source: Option<AdmittedBody>,
    values: Vec<(hirsel_core_ids::DefPath, Arc<hirsel_core_ir::StaticValue>)>,
    // A retained member normally never needs its IR. Keep the empty cell
    // small when moving thousands of units through a Place projection.
    decoded: std::sync::OnceLock<Box<hirsel_core_ir::Module>>,
}

impl AdmittedModule {
    pub(crate) fn new(
        source: Arc<BodySource>,
        code: BodyRef,
        values: Vec<(hirsel_core_ids::DefPath, Arc<hirsel_core_ir::StaticValue>)>,
    ) -> Self {
        Self {
            source: Some(AdmittedBody::Stored(source, code)),
            values,
            decoded: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn verified_bytes(
        body: Vec<u8>,
        values: Vec<(hirsel_core_ids::DefPath, Arc<hirsel_core_ir::StaticValue>)>,
    ) -> Self {
        Self {
            source: Some(AdmittedBody::Verified(body.into_boxed_slice())),
            values,
            decoded: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn owned(module: hirsel_core_ir::Module) -> Self {
        Self {
            source: None,
            values: Vec::new(),
            decoded: std::sync::OnceLock::from(Box::new(module)),
        }
    }

    pub(crate) fn shared(module: Arc<hirsel_core_ir::Module>) -> Self {
        Self {
            source: Some(AdmittedBody::Shared(module)),
            values: Vec::new(),
            decoded: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn is_owned(&self) -> bool {
        matches!(self.source, None | Some(AdmittedBody::Shared(_)))
    }

    pub(crate) fn retain_packed_bytes(mut self) -> Self {
        if let Some(AdmittedBody::Stored(source, code)) = &self.source
            && code.pack.is_some()
        {
            let bytes = source
                .read_body(code)
                .expect("verified body present in BodySource");
            self.source = Some(AdmittedBody::Verified(bytes.into_boxed_slice()));
        }
        self
    }

    pub(crate) fn transient(&self) -> std::borrow::Cow<'_, hirsel_core_ir::Module> {
        match (self.decoded.get(), &self.source) {
            (Some(module), _) => std::borrow::Cow::Borrowed(module),
            (None, Some(AdmittedBody::Shared(module))) => std::borrow::Cow::Borrowed(module),
            (None, _) => std::borrow::Cow::Owned(self.decode_fresh()),
        }
    }

    pub(crate) fn decode_fresh(&self) -> hirsel_core_ir::Module {
        if let Some(module) = self.decoded.get() {
            return (**module).clone();
        }
        let mut module = match self
            .source
            .as_ref()
            .expect("admitted body or decoded module")
        {
            AdmittedBody::Stored(source, code) => source
                .read_module(code)
                .expect("verified body present in BodySource"),
            AdmittedBody::Verified(bytes) => hirsel_core_ir::normal::assembly_module(bytes),
            AdmittedBody::Shared(module) => (**module).clone(),
        };
        if !self.values.is_empty() {
            bind_module_constants(&mut module, &self.values);
        }
        module
    }

    pub(crate) fn module(&self) -> &hirsel_core_ir::Module {
        if let Some(AdmittedBody::Shared(module)) = &self.source {
            return module;
        }
        self.decoded.get_or_init(|| Box::new(self.decode_fresh()))
    }

    pub(crate) fn into_module(mut self) -> hirsel_core_ir::Module {
        if let Some(module) = self.decoded.take() {
            return *module;
        }
        match self.source.take() {
            Some(AdmittedBody::Shared(module)) => Arc::unwrap_or_clone(module),
            source => {
                self.source = source;
                self.decode_fresh()
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct AdmittedAnnex(Arc<AnnexCell>);

struct AnnexCell {
    stored: Option<Stored>,
    decoded: std::sync::OnceLock<Arc<Annex>>,
}

struct Stored {
    source: Arc<BodySource>,
    code: BodyRef,
    functions: usize,
    declaration: Option<hirsel_core_ir::normal::ExportDeclaration>,
}

impl AdmittedAnnex {
    pub(crate) fn decoded(annex: Arc<Annex>) -> Self {
        Self(Arc::new(AnnexCell {
            stored: None,
            decoded: std::sync::OnceLock::from(annex),
        }))
    }

    fn stored(
        source: Arc<BodySource>,
        code: BodyRef,
        functions: usize,
        declaration: Option<hirsel_core_ir::normal::ExportDeclaration>,
    ) -> Self {
        Self(Arc::new(AnnexCell {
            stored: Some(Stored {
                source,
                code,
                functions,
                declaration,
            }),
            decoded: std::sync::OnceLock::new(),
        }))
    }

    fn read(source: &BodySource, code: &BodyRef, functions: usize) -> Self {
        Self::decoded(Self::decode(source, code, functions))
    }

    fn decode(source: &BodySource, code: &BodyRef, functions: usize) -> Arc<Annex> {
        let raw = source
            .read_annex(code)
            .expect("verified annex present in BodySource");
        Arc::new(
            Annex::read_frame(
                &raw,
                functions,
                &crate::code_admission::limits::local_budget().debit(),
            )
            .expect("verified annex decodes"),
        )
    }

    pub(crate) fn shared(&self) -> &Arc<Annex> {
        match self.0.stored.as_ref() {
            Some(stored) => self.shared_from(&stored.source),
            None => self.0.decoded.get().expect("decoded annex"),
        }
    }

    /// Reopen lazy annexes against the assembly attempt's lease. A live verdict
    /// can outlast the staging paths of the attempt that admitted it.
    pub(crate) fn for_source(&self, source: &Arc<BodySource>) -> Self {
        let Some(stored) = self.0.stored.as_ref() else {
            return self.clone();
        };
        if Arc::ptr_eq(&stored.source, source) || self.0.decoded.get().is_some() {
            return self.clone();
        }
        Self::stored(
            source.clone(),
            stored.code,
            stored.functions,
            stored.declaration.clone(),
        )
    }

    pub(crate) fn shared_from(&self, source: &BodySource) -> &Arc<Annex> {
        self.0.decoded.get_or_init(|| {
            let stored = self.0.stored.as_ref().expect("stored annex");
            Self::decode(source, &stored.code, stored.functions)
        })
    }

    pub(crate) fn declaration(&self) -> Option<&hirsel_core_ir::normal::ExportDeclaration> {
        match &self.0.stored {
            Some(stored) => stored.declaration.as_ref(),
            None => self.shared().3.as_ref(),
        }
    }
}

impl std::ops::Deref for AdmittedAnnex {
    type Target = Annex;

    fn deref(&self) -> &Annex {
        self.shared()
    }
}

pub(crate) struct AssemblyUnit<M> {
    pub code: BodyRef,
    pub module: M,
    pub values: Vec<(hirsel_core_ids::DefPath, Arc<hirsel_core_ir::StaticValue>)>,
    pub annex: AdmittedAnnex,
    pub builtins: Vec<u32>,
    pub dependencies: Arc<[ContentHash]>,
    pub builtin_identities: Arc<[Identity]>,
    pub has_pack_exports: bool,
}

struct ProjectedMember {
    address: ContentHash,
    builtins: Vec<u32>,
    builtin_identities: Arc<[Identity]>,
    dependencies: Arc<[ContentHash]>,
}

#[derive(Default)]
pub(crate) struct ProjectionRows(rustc_hash::FxHashMap<ContentHash, Arc<[ProjectedMember]>>);

pub(crate) struct ExportClosure<M> {
    pub units: BTreeMap<Identity, AssemblyUnit<M>>,
    pub addresses: Arc<BTreeMap<Identity, ContentHash>>,
}

enum Projection<'a> {
    Eager,
    LazyAnnexes,
    LazyServe(Option<&'a mut Vec<ContentHash>>),
}

impl VerifiedRelease {
    pub fn root(&self) -> ContentHash {
        self.root
    }

    pub fn recipe_bytes(&self) -> &[u8] {
        &self.recipe_bytes
    }

    pub fn recipe(&self) -> &Recipe {
        &self.recipe
    }

    pub(crate) fn serving<M>(
        &mut self,
        lazy: bool,
        retained: Option<(&mut Vec<ContentHash>, &mut ProjectionRows)>,
        module: impl FnMut(AdmittedModule) -> M,
    ) -> ExportClosure<M> {
        let main = self
            .recipe
            .exports
            .iter()
            .position(|e| e.is_serve())
            .expect("verified Serve");
        let groups = std::mem::take(&mut self.export_groups[main]);
        let (order, rows) = retained.unzip();
        self.project_groups(
            groups,
            module,
            if lazy {
                Projection::LazyServe(order)
            } else {
                Projection::Eager
            },
            rows,
        )
    }

    fn place_bodies_with(
        &self,
        held: &Debit<'_>,
    ) -> Result<Option<Vec<ContentHash>>, AdmissionError> {
        let Some(groups) = &self.place_groups else {
            return Ok(None);
        };
        let mut bodies = Vec::new();
        for &group in groups {
            let members = &self.groups[group].members;
            held.reserve(&mut bodies, members.len())?;
            bodies.extend(members.iter().map(|member| member.body));
        }
        bodies.sort_unstable();
        Ok(Some(bodies))
    }

    pub(crate) fn place_bodies(&self) -> Option<Vec<ContentHash>> {
        self.place_bodies_with(&crate::code_admission::limits::local_budget().debit())
            .expect("a verified projection fits the local limits")
    }

    fn runtime_place(&self, held: &Debit<'_>) -> Result<Option<RuntimePlace>, AdmissionError> {
        let Some(bodies) = self.place_bodies_with(held)? else {
            return Ok(None);
        };
        let recipe = self
            .serving_recipe_with_budget(held)?
            .expect("verified Place projection belongs to a Place");
        Ok(Some(RuntimePlace { bodies, recipe }))
    }

    pub(crate) fn project<M>(
        &mut self,
        export: usize,
        lazy_annexes: bool,
        module: impl FnMut(AdmittedModule) -> M,
    ) -> ExportClosure<M> {
        let groups = std::mem::take(&mut self.export_groups[export]);
        self.project_groups(
            groups,
            module,
            if lazy_annexes {
                Projection::LazyAnnexes
            } else {
                Projection::Eager
            },
            None,
        )
    }

    pub(crate) fn serve_body(&self) -> (&DecodedBody, &Annex) {
        (&self.serve_entry.0, self.serve_entry.1.as_ref())
    }

    pub(crate) fn place_image<M>(
        &mut self,
        module: impl FnMut(AdmittedModule) -> M,
    ) -> Option<ExportClosure<M>> {
        let groups = self.place_groups.take()?;
        Some(self.project_groups(groups, module, Projection::Eager, None))
    }

    fn project_group(&self, group: usize, ordinals: &[usize]) -> Arc<[ProjectedMember]> {
        let hash = self.group_hashes[group];
        self.groups[group]
            .members
            .iter()
            .zip(ordinals)
            .enumerate()
            .map(|(i, (member, &ordinal))| {
                let mut builtins = Vec::new();
                let mut builtin_identities = Vec::new();
                for (slot, binding) in self.bodies[ordinal].slots.iter().zip(&member.slots) {
                    if let Binding::Builtin(number) = binding {
                        builtin_identities.push(slot.identity.clone());
                        builtins.push(*number);
                    }
                }
                ProjectedMember {
                    address: Group::member_address(hash, i as u32),
                    builtins,
                    builtin_identities: builtin_identities.into(),
                    dependencies: member
                        .slots
                        .iter()
                        .filter_map(|binding| match binding {
                            Binding::External(address) => Some(*address),
                            Binding::Internal(i) => Some(Group::member_address(hash, *i)),
                            _ => None,
                        })
                        .collect(),
                }
            })
            .collect()
    }

    fn project_groups<M>(
        &mut self,
        groups: Vec<usize>,
        mut module: impl FnMut(AdmittedModule) -> M,
        projection: Projection<'_>,
        mut retained: Option<&mut ProjectionRows>,
    ) -> ExportClosure<M> {
        let serve_id = self.recipe.serve().map(|e| e.identity.clone());
        let mut bodies: rustc_hash::FxHashMap<_, _> = self
            .recipe
            .bodies
            .iter()
            .enumerate()
            .map(|(i, code)| (code.body.hash, i))
            .collect();
        let mut members = Vec::with_capacity(bodies.len());
        let prior = retained.as_deref_mut().map(std::mem::take);
        let mut next = ProjectionRows::default();
        let mut rows: Vec<Option<Arc<[ProjectedMember]>>> = vec![None; self.groups.len()];
        let mut ordinals = Vec::new();
        for index in groups {
            ordinals.clear();
            for (i, member) in self.groups[index].members.iter().enumerate() {
                let ordinal = bodies.remove(&member.body).expect("admitted member");
                members.push((index, i, ordinal));
                ordinals.push(ordinal);
            }
            let hash = self.group_hashes[index];
            let row = match prior.as_ref().and_then(|prior| prior.0.get(&hash)) {
                Some(row) => Arc::clone(row),
                None => self.project_group(index, &ordinals),
            };
            if retained.is_some() {
                next.0.insert(hash, Arc::clone(&row));
            }
            rows[index] = Some(row);
        }
        drop((bodies, prior));
        if let Some(retained) = retained {
            *retained = next;
        }
        let eager = matches!(projection, Projection::Eager);
        // A body edit usually leaves the identity order intact. Visit the
        // surviving hashes in their previous order, then append new members.
        // The adaptive sort still compares the admitted identities themselves.
        // Other projections can do I/O in the callback even with lazy annexes.
        if let Projection::LazyServe(order) = projection {
            if let Some(order) = order {
                if !order.is_empty() {
                    let mut current = rustc_hash::FxHashMap::with_capacity_and_hasher(
                        members.len(),
                        Default::default(),
                    );
                    for row in members.drain(..) {
                        current.insert(self.recipe.bodies[row.2].body.hash, row);
                    }
                    members.extend(order.iter().filter_map(|hash| current.remove(hash)));
                    members.extend(current.into_values());
                }
                members.sort_by(|a, b| self.bodies[a.2].identity.cmp(&self.bodies[b.2].identity));
                order.clear();
                order.extend(
                    members
                        .iter()
                        .map(|row| self.recipe.bodies[row.2].body.hash),
                );
            } else {
                members.sort_unstable_by(|a, b| {
                    self.bodies[a.2].identity.cmp(&self.bodies[b.2].identity)
                });
            }
        } else {
            members.sort_by_key(|&(_, _, ordinal)| self.recipe.bodies[ordinal].pack);
        }
        let mut bodies: Vec<_> = std::mem::take(&mut self.bodies)
            .into_iter()
            .map(Some)
            .collect();
        let mut addresses = Vec::with_capacity(members.len());
        let mut builtin_addresses = rustc_hash::FxHashMap::default();
        let mut units = Vec::with_capacity(members.len());
        for (index, i, ordinal) in members {
            let code = self.recipe.bodies[ordinal];
            let body = bodies[ordinal].take().expect("unique admitted member");
            let row = &rows[index].as_ref().expect("projected group")[i];
            let BodySummary {
                identity,
                constant_slots,
                function_count,
                has_pack_exports,
                values,
                export_decl,
                ..
            } = body;
            addresses.push((identity.clone(), row.address));
            for builtin in row.builtin_identities.iter() {
                if !builtin_addresses.contains_key(builtin) {
                    builtin_addresses.insert(
                        builtin.clone(),
                        hirsel_core_ir::builtin_address(builtin).expect("admitted builtin"),
                    );
                }
            }
            let values: Vec<_> = constant_slots.into_iter().zip(values).collect();
            let annex = if serve_id.as_ref() == Some(&identity) {
                AdmittedAnnex::decoded(Arc::clone(&self.serve_entry.1))
            } else if !eager {
                AdmittedAnnex::stored(Arc::clone(&self.source), code, function_count, export_decl)
            } else {
                AdmittedAnnex::read(&self.source, &code, function_count)
            };
            let admitted = AdmittedModule::new(Arc::clone(&self.source), code, values.clone());
            units.push((
                identity,
                AssemblyUnit {
                    code,
                    dependencies: Arc::clone(&row.dependencies),
                    module: module(admitted),
                    values,
                    annex,
                    builtins: row.builtins.clone(),
                    builtin_identities: Arc::clone(&row.builtin_identities),
                    has_pack_exports,
                },
            ));
        }
        self.source.clear_pack_cache();
        let mut addresses: BTreeMap<_, _> = addresses.into_iter().collect();
        addresses.extend(builtin_addresses);
        ExportClosure {
            units: units.into_iter().collect(),
            addresses: Arc::new(addresses),
        }
    }
}

// Admission records the distinct questions asked of the installed backend.
// Another attempt answers them against its own backend after checking its bytes.
#[derive(Default)]
struct Requirements {
    builtins: BTreeMap<Identity, u32>,
    tags: BTreeSet<EngineTag>,
}

struct Observe<'a, S>(&'a S, RefCell<Requirements>);

impl<S: BackendSemantics> BackendSemantics for Observe<'_, S> {
    fn supports_target(&self, backend: Backend, target: &str) -> bool {
        self.0.supports_target(backend, target)
    }
    fn supports_builtin(&self, backend: Backend, identity: &Identity, version: u32) -> bool {
        if !self.0.supports_builtin(backend, identity, version) {
            return false;
        }
        let mut requirements = self.1.borrow_mut();
        if !requirements.builtins.contains_key(identity) {
            requirements.builtins.insert(identity.clone(), version);
        }
        true
    }
    fn supports_tag(&self, backend: Backend, tag: EngineTag) -> bool {
        if !self.0.supports_tag(backend, tag) {
            return false;
        }
        self.1.borrow_mut().tags.insert(tag);
        true
    }
}

pub(crate) struct ServingClosure {
    root: ContentHash,
    limits: AdmissionLimits,
    pub export: ExportClosure<()>,
    pub place: Option<RuntimePlace>,
    requirements: Requirements,
}

pub(crate) struct RuntimePlace {
    pub bodies: Vec<ContentHash>,
    pub recipe: hirsel_mod::ServingRecipe,
}

/// A pass is scoped to this launcher's immutable verifier. Eviction costs a verification.
pub struct Verdicts {
    compiler: CompilerIdentity,
    bodies: hirsel_code_admission::BodyVerdicts,
    live: Mutex<std::sync::Weak<ServingClosure>>,
}

impl Verdicts {
    pub fn new(compiler: CompilerIdentity) -> Self {
        Self {
            compiler,
            bodies: Default::default(),
            live: Mutex::default(),
        }
    }
}

pub struct RuntimeRelease {
    pub(crate) closure: Arc<ServingClosure>,
    pub(crate) recipe: Recipe,
    recipe_bytes: Vec<u8>,
    pub(crate) link_archives: crate::foreign_archive::LinkArchives,
}

impl RuntimeRelease {
    pub fn recipe(&self) -> &Recipe {
        &self.recipe
    }

    /// Trusted FFI-3 reviews for the verified archives selected on this target.
    pub fn foreign_audits(
        &self,
    ) -> impl Iterator<Item = &crate::foreign_archive::late_load::ArchiveAudit> {
        self.link_archives.closure_audits()
    }

    pub fn recipe_bytes(&self) -> &[u8] {
        &self.recipe_bytes
    }

    pub fn root(&self) -> ContentHash {
        self.closure.root
    }

    /// Recheck the host-side policy that may have changed while an operator
    /// considered a decision on this release. The recipe and admitted closure
    /// are still held by the original admission.
    pub fn recheck_host_approvals(
        &self,
        compiler: CompilerIdentity,
        recording: bool,
        policy: crate::exec_launch::PolicyDir<'_>,
    ) -> Result<String, AdmissionError> {
        crate::foreign_archive::late_load::require_installed_p3(
            compiler,
            self.recipe(),
            recording,
        )?;
        crate::exec_launch::approval_lines(self.recipe(), policy).map_err(AdmissionError::Refused)
    }
}

impl AdmissionStore {
    pub fn admit_for_runtime(
        &self,
        connection: &mut ControlConnection,
        limits: &AdmissionLimits,
        deadline: Instant,
        semantics: &impl BackendSemantics,
        recording: bool,
        foreign: Option<&BTreeSet<String>>,
        exec: Option<(&BTreeSet<String>, crate::exec_launch::PolicyDir<'_>)>,
        attested: Option<ContentHash>,
        retained_link: Option<ContentHash>,
        passes: &Verdicts,
    ) -> Result<AdmittedRelease<'_, RuntimeRelease>, AdmissionError> {
        let compiler = passes.compiler;
        self.admit_exchange(
            connection,
            HostInstallation::Current(compiler),
            limits,
            deadline,
            recording,
            foreign,
            exec,
            attested,
            |recipe| {
                use crate::foreign_archive::late_load::{require_installed_p3, require_stored_p3};
                match retained_link {
                    Some(closure) => require_stored_p3(compiler, recipe, closure),
                    None => require_installed_p3(compiler, recipe, recording),
                }
            },
            |root, recipe_bytes, recipe, reservation, held| {
                let hit = passes
                    .live
                    .lock()
                    .unwrap()
                    .upgrade()
                    .filter(|pass| pass.root == root && pass.limits == *limits);
                let load = |kind, object: &ObjectRef, budget: &Debit<'_>| {
                    reservation.read(kind, object, budget)
                };
                let release = if let Some(pass) = hit {
                    for (&key, row) in &reservation.objects {
                        if !row.received && key.kind != ObjectKind::ForeignArchive {
                            reservation.check_bytes(key, row.len, held)?;
                        }
                    }
                    let backend = recipe.launch.backend;
                    if !semantics.supports_target(backend, &recipe.launch.target) {
                        return Err(AdmissionError::Unsupported("native backend target"));
                    }
                    for (identity, version) in &pass.requirements.builtins {
                        held.check()?;
                        if !semantics.supports_builtin(backend, identity, *version) {
                            return Err(AdmissionError::Unsupported(
                                "builtin identity and version",
                            ));
                        }
                    }
                    for &tag in &pass.requirements.tags {
                        held.check()?;
                        if !semantics.supports_tag(backend, tag) {
                            return Err(AdmissionError::Unsupported("engine operation tag"));
                        }
                    }
                    let link_archives = verify_archives(root, &recipe, held, load)?;
                    RuntimeRelease {
                        closure: pass,
                        recipe_bytes,
                        recipe,
                        link_archives,
                    }
                } else {
                    let observed = Observe(semantics, RefCell::default());
                    let source = Arc::new(reservation.body_source(&recipe.packs));
                    let mut verified = verify_release::<true>(
                        root,
                        recipe_bytes,
                        recipe,
                        &reservation.objects,
                        held,
                        &observed,
                        VerifyCore::Runtime(&passes.bodies),
                        reservation.prepared.as_ref(),
                        source,
                        load,
                    )?;
                    let place = verified.runtime_place(held)?;
                    let pass = Arc::new(ServingClosure {
                        root,
                        limits: *limits,
                        export: verified.serving(true, None, |_| ()),
                        place,
                        requirements: observed.1.into_inner(),
                    });
                    let release = RuntimeRelease {
                        closure: pass.clone(),
                        recipe_bytes: verified.recipe_bytes,
                        recipe: verified.recipe,
                        link_archives: verified.link_archives,
                    };
                    held.check()?;
                    *passes.live.lock().unwrap() = Arc::downgrade(&pass);
                    release
                };
                Ok(release)
            },
        )
    }
}

impl Reservation<'_> {
    /// The exchange already checked staged objects. Check a reserved object's
    /// bytes with bounded scratch before using the facts recorded for them.
    fn check_bytes(
        &self,
        key: ObjectKey,
        len: u64,
        held: &Debit<'_>,
    ) -> Result<(), AdmissionError> {
        let mut file = self.open(key).map_err(|e| object_error(key.hash, e))?;
        if file.len() != len {
            return Err(AdmissionError::Hash(key.hash));
        }
        let mut remaining = len;
        let hash = key
            .kind
            .hash_stream(len, |hasher| {
                let mut buf = [0; 8192];
                while remaining != 0 {
                    held.check()?;
                    let count = remaining.min(buf.len() as u64) as usize;
                    let n = file.read(&mut buf[..count])?;
                    if n == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    hasher.write_all(&buf[..n])?;
                    remaining -= n as u64;
                }
                Ok(())
            })
            .map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof => AdmissionError::Hash(key.hash),
                _ => AdmissionError::from(e),
            })?;
        if file.read(&mut [0; 1])? != 0 {
            return Err(AdmissionError::Hash(key.hash));
        }
        held.check()?;
        check_hash(hash, key.hash)
    }
}
