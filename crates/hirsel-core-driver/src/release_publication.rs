//! Publish a checked program's typed export directory and code closure.
use super::recipe_grants::{directory_grant, grant_name, net_rule};
use super::std_release::{StdSide, std_side};
use super::*;
use crate::code_admission::{
    AdmissionError, AdmissionLimits, NativeSemantics, VerifiedRelease, admit_local,
};
use crate::code_store::{CodeStore, ObjectKind};
use crate::foreign_archive::{LinkArchives, archive_ref, contained, recipe_code, select};
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::{
    FuncId,
    address::{Binding, Group, Member, builtin_semantics_number},
    normal::{self, Annex, ExportDeclaration},
    release_recipe::{
        self as wire, BodyRef, Export, ForeignFunction, ForeignLeaf, GrantBinding, Launch,
        ObjectRef, Recipe, Role,
    },
    source::anchored_items,
};
use hirsel_core_resolve::{ForeignArchiveCapture, ForeignCode, ForeignModuleCapture};
use hirsel_pkg::grant::{GRANT_NAMES, kind};
#[path = "release_assembly.rs"]
mod assembly;
#[path = "publication_dispatch.rs"]
mod dispatch;
use assembly::launch_options;
pub use assembly::{LIBRARY_OBJECTS, parse_root};
pub use dispatch::run_publication_worker;
#[path = "release_recipe_foreign.rs"]
mod foreign;
#[path = "replay_dispatch.rs"]
mod replay_dispatch;
pub use foreign::{display_grants, foreign_grant_lines, foreign_grant_refusal, unapproved_foreign};
#[path = "recipe_binding.rs"]
pub(in crate::native) mod binding;
use binding::{Bindings, bind_module, source_bindings};
pub(super) use binding::{Sources, bind_annexes, source_rows, std_sources};
#[path = "recipe_unit.rs"]
mod unit;
pub(super) use unit::{StagedStdUnit, prepare_std_unit};
use unit::{file_digests, instance_builtins, memo_key, prepare_unit};
#[path = "place_image.rs"]
mod place_image;
#[path = "place_members.rs"]
mod place_members;
#[path = "place_objects.rs"]
mod place_objects;
#[path = "place_revisions.rs"]
mod place_revisions;
#[cfg(unix)]
pub use place_image::ServingInput;
pub use place_image::{
    EvaluatorPlace, ServingExecutor, evaluate_packed_describe, packed_module, read_packed_launch,
    read_serve_bindings, read_serve_services,
};
pub use place_members::PlaceLink;
#[path = "release_placement.rs"]
mod placement;
#[path = "release_units.rs"]
mod release_units;
/// The launcher's record of one assembly (launch.md "Recording and replay"). It lists
/// the admitted recipe's encoded length and the admitting envelope's `decoded_bytes`, so a
/// later re-read or packed re-admission is bounded by what was admitted rather than by
/// the current envelope or the process allowance.
#[derive(Debug, Serialize)]
pub struct AssemblyRecord {
    pub identity: ContentHash,
    pub recipe: ContentHash,
    pub recipe_len: u64,
    pub decoded_bytes: u64,
    pub toolchain: ContentHash,
    pub link_closure: ContentHash,
    pub digest: ContentHash,
    pub recording: bool,
    pub packed: bool,
}

impl AssemblyRecord {
    pub const LEN: usize = 145;

    pub fn new(
        recipe: ObjectRef,
        toolchain: ContentHash,
        link_closure: ContentHash,
        decoded_bytes: u64,
        bytes: &[u8],
        recording: bool,
    ) -> Self {
        let digest = hirsel_native_link::native_debug::ImageDigest::Assembly.hash(bytes);
        Self::with_digest(
            recipe,
            toolchain,
            link_closure,
            decoded_bytes,
            digest,
            recording,
        )
    }

    pub(crate) fn with_digest(
        recipe: ObjectRef,
        toolchain: ContentHash,
        link_closure: ContentHash,
        decoded_bytes: u64,
        digest: ContentHash,
        recording: bool,
    ) -> Self {
        let mut record = Self {
            identity: ContentHash([0; 32]),
            recipe: recipe.hash,
            recipe_len: recipe.len,
            decoded_bytes,
            toolchain,
            link_closure,
            digest,
            recording,
            packed: false,
        };
        record.identity = Self::key(&record.encode());
        record
    }

    pub fn new_packed(
        recipe: ObjectRef,
        toolchain: ContentHash,
        decoded_bytes: u64,
        module_bytes: &[u8],
    ) -> Self {
        let digest = hirsel_mod::digest(module_bytes);
        let mut record = Self {
            identity: ContentHash([0; 32]),
            recipe: recipe.hash,
            recipe_len: recipe.len,
            decoded_bytes,
            toolchain,
            link_closure: ContentHash::default(),
            digest,
            recording: false,
            packed: true,
        };
        record.identity = Self::key(&record.encode());
        record
    }

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut bytes = [0; Self::LEN];
        bytes[..32].copy_from_slice(&self.recipe.0);
        bytes[32..64].copy_from_slice(&self.toolchain.0);
        bytes[64..96].copy_from_slice(&self.digest.0);
        bytes[96..128].copy_from_slice(&self.link_closure.0);
        bytes[128..136].copy_from_slice(&self.recipe_len.to_le_bytes());
        bytes[136..144].copy_from_slice(&self.decoded_bytes.to_le_bytes());
        bytes[144] = match (self.packed, self.recording) {
            (false, false) => 0,
            (false, true) => 1,
            (true, false) => 2,
            (true, true) => unreachable!("a packed assembly cannot be a recording build"),
        };
        bytes
    }

    pub fn decode(identity: ContentHash, bytes: &[u8; Self::LEN]) -> Option<Self> {
        let (packed, recording) = match bytes[144] {
            0 => (false, false),
            1 => (false, true),
            2 => (true, false),
            _ => return None,
        };
        let decoded_bytes = u64::from_le_bytes(bytes[136..144].try_into().unwrap());
        if decoded_bytes == 0 {
            return None;
        }
        (Self::key(bytes) == identity).then(|| Self {
            identity,
            recipe: ContentHash(bytes[..32].try_into().unwrap()),
            recipe_len: u64::from_le_bytes(bytes[128..136].try_into().unwrap()),
            decoded_bytes,
            toolchain: ContentHash(bytes[32..64].try_into().unwrap()),
            digest: ContentHash(bytes[64..96].try_into().unwrap()),
            link_closure: ContentHash(bytes[96..128].try_into().unwrap()),
            recording,
            packed,
        })
    }

    /// Read the recipe this record names, bounded by its admitted length and decode size.
    pub fn read_recipe(&self, code: &CodeStore) -> std::io::Result<Recipe> {
        crate::code_admission::read_listed_recipe(
            code,
            ObjectRef {
                hash: self.recipe,
                len: self.recipe_len,
            },
            self.decoded_bytes,
        )
    }

    fn key(bytes: &[u8; Self::LEN]) -> ContentHash {
        ContentHash::of_parts("hirsel.assembly-record.v6", [bytes.as_slice()])
    }
}

#[derive(Clone)]
pub(super) struct Unit {
    pub(super) code: BodyRef,
    module: UnitModule,
    /// The values the constant slots of `code` bind (PROG-10).
    values: crate::instances::Bindings,
    annex: Arc<Annex>,
    builtins: Vec<u32>,
    /// The unit's key in its store's unit index, when its publication keeps
    /// one ([`Memo`]).
    memo: Option<ContentHash>,
    /// In a coverage build, the decisions of the unit's bodies as their source
    /// gives them, which binding their anchors to the unit's sites loses
    /// ([`hirsel_core_ir::coverage::Rebound`]).
    pub(super) coverage: Option<hirsel_core_ir::coverage::UnitDecisions>,
}

#[derive(Clone)]
enum UnitModule {
    Decoded(Box<Module>),
    /// Keep the instance's compact body until this unit is decoded for assembly.
    Encoded(crate::instances::BodyCode, crate::instances::Bindings),
    /// Reopen the admitted body only when release lowering needs it.
    Admitted(Arc<crate::code_admission::AdmittedModule>),
}

/// What an earlier publication into the same stores made of a unit, under
/// the unit's memo key ([`CheckProduct::memo_key`]): its stored body and
/// annex, its builtins, the sites its binding reads and the items it adds,
/// and its object's key under one emitter. A unit found here is not prepared
/// again: its module is decoded from its stored body only if its object must
/// be emitted. The index is a cache; nothing it holds enters a key or a
/// recipe that the unit's preparation would not give.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Memo {
    /// The values the stored body's constant slots bind.
    values: Vec<(DefPath, hirsel_core_ir::StaticValue)>,
    body: (ContentHash, u64),
    annex: (ContentHash, u64),
    builtins: Vec<u32>,
    /// The distinct sites of the unit's annex.
    points: Vec<crate::source_delta::Point>,
    /// Each item binding added to the unit's module: its index and its site
    /// in `points`.
    anchored: Vec<(u32, u32)>,
    defines_view: bool,
    view_uses: hirsel_core_ir::extent::ViewUses,
    imports: hirsel_core_ir::extent::ViewImports,
    /// An emitter, and the key of the unit's bound object under it.
    object: (ContentHash, ContentHash),
}

impl Memo {
    fn code(&self) -> BodyRef {
        let object = |(hash, len)| ObjectRef { hash, len };
        BodyRef::loose(object(self.body), object(self.annex))
    }
}

/// The units a publication took from its memos: each one's memo key and memo.
type Hits = BTreeMap<Identity, (ContentHash, Arc<Memo>)>;

/// Each unit's preparation key and the address of its memo. A build writes
/// and releases each memo as it emits that unit.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct UnitIndex {
    schema: u32,
    units: BTreeMap<ContentHash, ContentHash>,
}
const UNIT_INDEX_SCHEMA: u32 = 7;

/// Where a publication's unit memos come from and go: its index's key, the
/// index as read, and the code store its bodies are in.
pub(super) struct Memos {
    key: ContentHash,
    read: UnitIndex,
    records: Store,
    code: CodeStore,
}

impl Unit {
    pub(super) fn module(&self) -> &Module {
        let UnitModule::Decoded(module) = &self.module else {
            unreachable!("this assembly prepares its modules together");
        };
        module
    }
}

pub struct Publication {
    pub(crate) root: ContentHash,
    /// The encoded length of the recipe `root` names.
    recipe_len: u64,
    /// The admitting envelope's stated decode size.
    decoded_bytes: u64,
    pub(crate) recipe: Recipe,
    pub(super) units: BTreeMap<Identity, Unit>,
    /// The units an earlier publication's memo gave, apart from `units`.
    memos: Hits,
    index: Option<Memos>,
    addresses: Arc<BTreeMap<Identity, ContentHash>>,
    link_archives: LinkArchives,
}

/// A checked recipe published for Place assembly. The admitted recipe supplies
/// the assembly units, so only the launch annex stays in memory here.
pub struct PlacePublication(Publication);

impl PlacePublication {
    pub fn root(&self) -> ContentHash {
        self.0.root()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UnitPreparation {
    Eager,
    Deferred,
    EntryOnly,
}

pub(super) enum RootAnnex<'a> {
    Serve(&'a [EntryParameter], Option<Vec<u8>>),
    Export(&'a ExportDeclaration),
}

impl CheckProduct {
    /// Publish the recipe and its objects for a caller that only needs the stored release.
    pub fn publish_recipe(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &NativeOptions,
        store: &CodeStore,
        n_place: u64,
    ) -> Result<(ContentHash, Recipe), NativeStop> {
        let publication = self.publish_release_for(
            entry,
            reached,
            options,
            store,
            n_place,
            UnitPreparation::EntryOnly,
        )?;
        Ok((publication.root, publication.recipe))
    }

    pub fn publish_release(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &NativeOptions,
        store: &CodeStore,
        n_place: u64,
    ) -> Result<Publication, NativeStop> {
        self.publish_release_for(
            entry,
            reached,
            options,
            store,
            n_place,
            UnitPreparation::Deferred,
        )
    }

    pub fn publish_place_release(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &NativeOptions,
        store: &CodeStore,
        n_place: u64,
    ) -> Result<PlacePublication, NativeStop> {
        self.publish_release_for(
            entry,
            reached,
            options,
            store,
            n_place,
            UnitPreparation::EntryOnly,
        )
        .map(PlacePublication)
    }

    fn publish_release_for(
        &self,
        entry: &DefPath,
        reached: &Reachable<'_>,
        options: &NativeOptions,
        store: &CodeStore,
        n_place: u64,
        preparation: UnitPreparation,
    ) -> Result<Publication, NativeStop> {
        let _keys = crate::meter::trace::span("reach/keys");
        let _phase = crate::meter::trace::span("recipe publication");
        if options.recording
            && let Some(stop) = reached.recording_stop(self, entry)?
        {
            return Err(stop);
        }
        let decl = self.entry_decl(entry)?;
        let entry = Identity::plain(entry.clone());
        let error = decl
            .error
            .as_ref()
            .map(crate::entry_show::ErrorShown::encode);
        let index = Memos::open(options, &entry, store)?;
        // Keep the canonical bytes through publication for deferred assembly.
        let Released {
            mut units,
            codes,
            mut memos,
            groups,
            inline_groups,
            mut raw_bodies,
            mut deferred_bodies,
            addresses,
            files,
        } = self.release_units(
            &entry,
            reached,
            store,
            Some(RootAnnex::Serve(&decl.parameters, error)),
            index.as_ref(),
            preparation,
            options.coverage.as_ref(),
        )?;
        let place = self.reaches_place(addresses.keys());
        let root_limit = options.launch_root(place);
        if place {
            hirsel_config_schema::launch::PLACE_BYTES
                .check(n_place)
                .map_err(NativeStop::Entry)?;
            use hirsel_config_schema::launch::{BUILD_ROOT, PLACE_BYTES, check_bounds};
            check_bounds(&[(PLACE_BYTES, n_place), (BUILD_ROOT, root_limit)])
                .map_err(NativeStop::Entry)?;
        }
        let mut bodies: BTreeMap<_, _> = codes
            .iter()
            .map(|&(_, code)| (code.body.hash, code))
            .chain(
                memos
                    .values()
                    .map(|(_, memo)| (memo.code().body.hash, memo.code())),
            )
            .collect();
        let mut groups: BTreeMap<_, _> = groups.into_iter().map(|row| (row.hash, row)).collect();
        let mut inline_groups: BTreeMap<_, _> = inline_groups
            .into_iter()
            .map(|row| (row.hash, row))
            .collect();
        // Identity order starts with the package name and version. Resolve
        // provenance and clone the package once per run of instances.
        let mut toolchain = BTreeSet::new();
        let mut include_packages = |addresses: &BTreeMap<Identity, ContentHash>| {
            let mut last = None;
            for id in addresses.keys() {
                let package = &id.definition.0.package;
                if last.replace(package) != Some(package)
                    && self.index.supplied_by_toolchain(package)
                {
                    toolchain.insert(package.clone());
                }
            }
        };
        include_packages(&addresses);
        let mut foreign_functions = reached.materialized.foreign.clone();
        let mut contained_imports = reached.materialized.contained_imports.clone();
        let mut files: BTreeMap<_, _> = files
            .into_iter()
            .map(|row| (row.path, row.digest))
            .collect();
        let exports_phase = crate::meter::trace::span("recipe values and exports");
        let mut values = BTreeMap::new();
        store_values(
            store,
            &mut values,
            &reached.materialized,
            codes.into_iter().map(|(id, _)| id).chain(memos.keys()),
        )?;
        let serve = if let Some(selection) = &self.serving_selection {
            let binding = self.placement_binding(selection, &addresses)?;
            wire::Serve::Place(Box::new(binding))
        } else {
            wire::Serve::Program
        };
        let mut exports = vec![Export::serve(
            entry.clone(),
            addresses[&entry],
            reached.materialized.meta(&entry).signatures.own,
            serve,
        )];
        self.walk_program_exports(
            &entry.definition,
            reached,
            options,
            |name, declared, reached| {
                let role = match declared.role {
                    crate::ProgramExportRole::Replay => Role::Replay,
                    crate::ProgramExportRole::Publish => Role::Publish,
                };
                let meta = &self.export_declarations[&declared.path];
                let identity = Identity::plain(declared.path.clone());
                let mut replay_instances;
                let replay_order;
                let materialized;
                let mut released = if role == Role::Replay {
                    let adapter =
                        hirsel_code_admission::placement::replay_adapter_identity(&identity);
                    let target = hirsel_core_layout::Target::from_triple(&options.target);
                    let retain = crate::working_sets::retaining();
                    let replay_slot = if retain {
                        let key = crate::native::key(
                            "hirsel.replay-walk.v1",
                            &(
                                self.environment,
                                self.image.as_ref().map(|i| i.identity),
                                &adapter,
                                options.instance_limit,
                                &options.target,
                            ),
                        )?;
                        Some(
                            crate::working_sets::REPLAY_WALKS
                                .get_or(Some(key), || Ok::<_, io::Error>(Arc::default()))?,
                        )
                    } else {
                        None
                    };
                    let prior_walk = replay_slot
                        .as_ref()
                        .and_then(|slot| slot.lock().unwrap().clone());
                    replay_instances =
                        crate::instances::InstanceSet::for_reach().for_target(target);
                    let (instances, next_walk) = self.instances_observed_recipe(
                        [adapter.clone()],
                        options.instances(),
                        &mut replay_instances,
                        None,
                        prior_walk.as_ref(),
                        retain,
                        false,
                        hirsel_guard::jobs(),
                        &|_, _| {},
                    );
                    replay_order = instances.map_err(|e| NativeStop::Entry(e.to_string()))?;
                    if !replay_instances.foreign.is_empty() || !replay_order.contains(&identity) {
                        return Err(NativeStop::Entry("invalid offline Replay closure".into()));
                    }
                    if let (Some(slot), Some(next_walk)) = (replay_slot, next_walk) {
                        *slot.lock().unwrap() = Some(next_walk);
                    }
                    let replay_index = Memos::open(options, &adapter, store)?;
                    materialized = &replay_instances;
                    self.release_instance_units(
                        &[identity.clone(), adapter],
                        &replay_order,
                        materialized,
                        store,
                        Some(RootAnnex::Export(meta)),
                        replay_index.as_ref(),
                        preparation,
                        options.coverage.as_ref(),
                    )?
                } else {
                    materialized = &reached.materialized;
                    self.release_units(
                        &identity,
                        reached,
                        store,
                        Some(RootAnnex::Export(meta)),
                        None,
                        preparation,
                        options.coverage.as_ref(),
                    )?
                };
                exports.push(Export {
                    name: name.into(),
                    role: role.clone(),
                    address: released.addresses[&identity],
                    signature: Export::signature(
                        reached.materialized.meta(&identity).signatures.own,
                        Some(meta),
                    ),
                    identity: identity.clone(),
                });
                if role == Role::Publish {
                    let (inline_group, adapter, adapter_body, adapter_annex) = publish_adapter(
                        &self.pack_exports[&crate::ExportSelection::plain(declared.path.clone())],
                        &released.addresses,
                    )?;
                    inline_groups.insert(inline_group.hash, inline_group);
                    bodies.insert(adapter.code.body.hash, adapter.code);
                    raw_bodies.insert(adapter.code.body.hash, (adapter_body.into(), adapter_annex));
                }
                include_packages(&released.addresses);
                for row in std::mem::take(&mut released.files) {
                    if *files.entry(row.path).or_insert(row.digest) != row.digest {
                        return Err(NativeStop::Entry(
                            "conflicting contents for a source file".into(),
                        ));
                    }
                }
                groups.extend(released.groups.into_iter().map(|row| (row.hash, row)));
                inline_groups.extend(
                    released
                        .inline_groups
                        .into_iter()
                        .map(|row| (row.hash, row)),
                );
                foreign_functions.extend(reached.materialized.foreign.iter().cloned());
                contained_imports.extend(
                    (reached.materialized.contained_imports.iter())
                        .map(|(module, table)| (module.clone(), table.clone())),
                );
                store_values(
                    store,
                    &mut values,
                    materialized,
                    released.codes.iter().map(|&(id, _)| id),
                )?;
                for (_, code) in released.codes {
                    bodies.entry(code.body.hash).or_insert(code);
                }
                for (hash, payload) in released.raw_bodies {
                    raw_bodies.entry(hash).or_insert(payload);
                }
                for (hash, entry) in released.deferred_bodies {
                    deferred_bodies.entry(hash).or_insert(entry);
                }
                let export = released.units.remove(&identity).expect("export has a body");
                let export_annex: Arc<[u8]> = export.annex.encode().into();
                if let Some((body_bytes, _)) = raw_bodies.get(&export.code.body.hash).cloned() {
                    raw_bodies.insert(export.code.body.hash, (body_bytes, export_annex));
                }
                bodies.insert(export.code.body.hash, export.code);
                if units.contains_key(&identity) || memos.remove(&identity).is_some() {
                    units.insert(identity, export);
                }
                Ok(())
            },
        )?;
        drop(exports_phase);
        exports.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let mut values = values.into_values().collect::<Vec<_>>();
        values.sort_unstable_by_key(|value| value.hash);
        let foreign = self.release_foreign(
            &entry.definition,
            &foreign_functions,
            &contained_imports,
            options,
            decl,
            store,
        )?;
        let launch = Launch {
            backend: match options.backend {
                Backend::Cranelift => wire::Backend::Cranelift,
                Backend::Llvm => wire::Backend::Llvm,
            },
            target: options.target.clone(),
            root_limit,
            n_place,
            exit_status: decl.exit,
            accepts_place_links: crate::native_entry::accepts_place_links(
                addresses.keys().map(|instance| &instance.definition),
            ),
            sizing: options
                .sizing
                .as_ref()
                .map(|sizing| {
                    self.sizing_evidence(sizing, &options.target, Some(root_limit))
                        .map_err(NativeStop::Entry)
                })
                .transpose()?,
            grants: foreign.grants,
        };
        let prepared_phase = crate::meter::trace::span("recipe prepared coverage");
        let installed =
            crate::installation::Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
        let mut prepared = Vec::new();
        let mut covered_by_prepared: rustc_hash::FxHashSet<ContentHash> = Default::default();
        if let Some(installed) = installed {
            let mut candidates = Vec::new();
            if let Some(image) = self.prepared_image
                && let Some(digest) = installed.prepared_digest(&launch.target, image)
            {
                candidates.push(digest);
            }
            for (_, digest) in installed.prepared_digests(&launch.target) {
                if !candidates.contains(&digest) {
                    candidates.push(digest);
                }
            }
            for digest in candidates {
                let library =
                    installed.prepared_coverage(options.compiler, &launch.target, digest)?;
                // Each selected digest has one index. Both recipe maps and
                // its directories are already in hash order.
                let [index] = library.libraries.as_slice() else {
                    unreachable!("one prepared digest")
                };
                let covered: rustc_hash::FxHashSet<_> =
                    index.covered_pairs(bodies.values()).collect();
                let before = covered_by_prepared.len();
                covered_by_prepared.extend(covered.iter().copied());
                if covered_by_prepared.len() != before {
                    let mut installed_groups = Vec::new();
                    let mut installed = index.group_hashes().peekable();
                    for (&hash, group) in &inline_groups {
                        while installed.next_if(|other| *other < hash).is_some() {}
                        if installed.peek() == Some(&hash) && covered.contains(&group.body) {
                            installed_groups.push(hash);
                        }
                    }
                    let existing = store.republish_groups_batch(&installed_groups)?;
                    for (hash, present_len) in installed_groups.into_iter().zip(existing) {
                        let group = inline_groups.remove(&hash).expect("selected group");
                        let object = match present_len {
                            Some(len) => ObjectRef { hash, len },
                            None => {
                                let bytes = group.to_group().encode();
                                store.put_addressed(ObjectKind::Group, hash, &bytes)?
                            }
                        };
                        groups.insert(hash, object);
                    }
                    prepared.push(digest);
                }
            }
            prepared.sort_unstable();
        }
        drop(prepared_phase);
        let pack_phase = crate::meter::trace::span("recipe pack inputs");
        use crate::code_admission::packed;
        let build_target = hirsel_core_layout::Target::from_triple(&options.target)
            .unwrap_or_else(crate::reachability::default_target)
            .into();
        let load_missing = |body: ObjectRef, annex: ObjectRef| -> io::Result<packed::Payload> {
            if let Some((row, prior)) = deferred_bodies.get(&body.hash) {
                let identity = &prior.entry(*row as usize).identity;
                let made = self
                    .materialize_from_walk(identity, prior, build_target, prior.store_teardown)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                debug_assert_eq!(made.body, body.hash);
                let anchored = made
                    .anchored_items()
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let map = self
                    .native_sources(&anchored)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let annex_bytes: Arc<[u8]> = made
                    .annex(&map.positions())
                    .map_err(|e| io::Error::other(e.to_string()))?
                    .encode()
                    .into();
                if ObjectKind::Annex.hash(&annex_bytes) == annex.hash {
                    return Ok((made.code, annex_bytes));
                }
            }
            Ok((
                Arc::<[u8]>::from(packed::read(store, ObjectKind::Body, body)?).into(),
                packed::read(store, ObjectKind::Annex, annex)?.into(),
            ))
        };
        let mut to_pack = Vec::new();
        let mut covered_list = Vec::with_capacity(covered_by_prepared.len());
        let mut covered_bodies = Vec::with_capacity(covered_by_prepared.len());
        let mut covered_annexes = Vec::with_capacity(covered_by_prepared.len());
        for (&hash, pair) in &bodies {
            let covered = covered_by_prepared.contains(&hash);
            let payload = raw_bodies.remove(&hash);
            if covered {
                covered_bodies.push(pair.body);
                covered_annexes.push(pair.annex);
                covered_list.push((hash, *pair, payload));
            } else {
                to_pack.push((pair.body, pair.annex, payload));
            }
        }
        let body_present = store.republish_batch(ObjectKind::Body, &covered_bodies)?;
        let annex_present = store.republish_batch(ObjectKind::Annex, &covered_annexes)?;
        for (((hash, pair, payload), body_ok), annex_ok) in covered_list
            .into_iter()
            .zip(body_present)
            .zip(annex_present)
        {
            if !body_ok || !annex_ok {
                let (body, annex) = match payload {
                    Some(payload) => payload,
                    None => load_missing(pair.body, pair.annex)?,
                };
                if !body_ok {
                    store.put_shared(ObjectKind::Body, hash, &body.shared())?;
                }
                if !annex_ok {
                    store.put(ObjectKind::Annex, &annex)?;
                }
            }
        }
        drop(pack_phase);
        let (packs, body_to_pack) = packed::pack_bodies_with(store, to_pack, load_missing)?;
        for (hash, pair) in &mut bodies {
            if let Some(&pack_idx) = body_to_pack.get(hash) {
                pair.pack = Some(pack_idx);
            }
        }
        let opacity = reached.unit_opacity(self, &entry.definition)?;
        let recipe = Recipe {
            exports,
            groups: groups.into_values().collect(),
            inline_groups: inline_groups.into_values().collect(),
            packs,
            bodies: bodies.into_values().collect(),
            sources: files
                .into_iter()
                .map(|(path, digest)| wire::SourceRow { path, digest })
                .collect(),
            values,
            foreign_modules: foreign.modules,
            foreign_archives: foreign.archives,
            root_reaches_native: opacity.root_reaches_native(),
            opaque_spawns: opacity.opaque_spawns,
            toolchain: toolchain.into_iter().collect(),
            prepared,
            launch,
        };
        let commit_phase = crate::meter::trace::span("recipe encode and commit");
        let stored = store.put(ObjectKind::Recipe, &recipe.encode())?;
        store.commit()?;
        drop(commit_phase);
        Ok(Publication {
            root: stored.hash,
            recipe_len: stored.len,
            decoded_bytes: crate::code_admission::limits::control_limits().decoded_bytes as u64,
            recipe,
            units,
            memos,
            index,
            addresses,
            link_archives: foreign.link_archives,
        })
    }

    /// The units of `entry`'s reached closure, each body and annex put in
    /// `store`, with its groups and each unit's address; `launch` is a program
    /// entry's checked parameters and error description. A unit
    /// other than the entry whose memo `index` holds, with its body and annex
    /// still in `store`, is taken from it and not prepared.
    pub(super) fn release_units<'a>(
        &self,
        entry: &Identity,
        reached: &'a Reachable<'_>,
        store: &CodeStore,
        root_annex: Option<RootAnnex<'_>>,
        index: Option<&Memos>,
        preparation: UnitPreparation,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released<'a>, NativeStop> {
        self.release_instance_units(
            std::slice::from_ref(entry),
            reached.require()?,
            &reached.materialized,
            store,
            root_annex,
            index,
            preparation,
            coverage,
        )
    }
}

fn publish_adapter(
    export: &crate::PackExportDecl,
    addresses: &BTreeMap<Identity, ContentHash>,
) -> Result<(wire::InlineGroup, Unit, Arc<[u8]>, Arc<[u8]>), NativeStop> {
    let module = &export.module;
    let root = export.adapter;
    let sources = hirsel_core_ir::source::SourceMap::default();
    let (body, annex) = normal::encode_with_annex(module, root, &sources.positions());
    let body_bytes: Arc<[u8]> = body.bytes.into();
    let annex_bytes = annex.encode();
    let code = BodyRef::loose(
        ObjectRef {
            hash: ObjectKind::Body.hash(&body_bytes),
            len: body_bytes.len() as u64,
        },
        ObjectRef {
            hash: ObjectKind::Annex.hash(&annex_bytes),
            len: annex_bytes.len() as u64,
        },
    );
    let slots = body
        .slots
        .iter()
        .map(|slot| match slot {
            normal::Slot::Builtin(definition) => builtin_semantics_number(definition)
                .map(Binding::Builtin)
                .ok_or_else(|| NativeStop::Entry(format!("unknown adapter builtin {definition}"))),
            normal::Slot::External(_) => {
                let identity = slot.identity(module);
                addresses
                    .get(&identity)
                    .copied()
                    .map(Binding::External)
                    .ok_or_else(|| {
                        NativeStop::Entry(format!(
                            "checked adapter missing {}",
                            identity.definition
                        ))
                    })
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let builtins = slots
        .iter()
        .filter_map(|binding| match binding {
            Binding::Builtin(number) => Some(*number),
            _ => None,
        })
        .collect();
    let group = Group {
        members: vec![Member {
            body: code.body.hash,
            slots,
        }],
    };
    let inline = wire::InlineGroup::from_group(Group::hash(&group.encode()), &group)
        .expect("Publish adapter is a 1-member non-recursive group");
    let unit = Unit {
        code,
        module: UnitModule::Encoded(Arc::clone(&body_bytes).into(), None),
        values: None,
        annex: Arc::new(annex),
        builtins,
        memo: None,
        coverage: None,
    };
    Ok((inline, unit, body_bytes, annex_bytes.into()))
}

fn store_values<'a>(
    store: &CodeStore,
    values: &mut BTreeMap<ContentHash, ObjectRef>,
    materialized: &crate::instances::InstanceSet,
    identities: impl Iterator<Item = &'a Identity>,
) -> io::Result<()> {
    for (i, identity) in identities.enumerate() {
        let instance = materialized.meta_at(i, identity);
        let bound = instance.values.as_deref().unwrap_or_default();
        for ((_, value), &hash) in bound.iter().zip(&instance.signatures.values) {
            if let std::collections::btree_map::Entry::Vacant(row) = values.entry(hash) {
                row.insert(store.put(
                    ObjectKind::Value,
                    &hirsel_core_ir::static_data::encode_value_object(hash, value),
                )?);
            }
        }
    }
    Ok(())
}

/// A closure's units ([`CheckProduct::release_units`]): those prepared now,
/// those an earlier publication's memo gave, its groups and each unit's
/// address.
pub(super) struct Released<'a> {
    pub(super) units: BTreeMap<Identity, Unit>,
    codes: Vec<(&'a Identity, BodyRef)>,
    memos: Hits,
    groups: Vec<ObjectRef>,
    inline_groups: Vec<wire::InlineGroup>,
    raw_bodies: BTreeMap<ContentHash, crate::code_admission::packed::Payload>,
    deferred_bodies: rustc_hash::FxHashMap<ContentHash, (u32, Arc<crate::instances::RecipeWalk>)>,
    addresses: Arc<BTreeMap<Identity, ContentHash>>,
    /// The source rows of the files the units' sites are in.
    pub(super) files: Vec<wire::SourceRow>,
}
