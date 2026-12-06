//! Publish a checked program's typed export directory and code closure.
use super::recipe_grants::{directory_grant, grant_name, net_rule};
use super::std_release::{StdSide, std_side};
use super::*;
use crate::code_admission::{
    AdmissionError, AdmissionLimits, NativeSemantics, VerifiedRelease, admit_local,
};
use crate::code_store::{CodeStore, ObjectKind};
use crate::foreign_archive::{LinkArchives, archive_ref, contained, recipe_code, select};
use hirsel_core_ir::{
    FuncId,
    address::{Binding, Group, Member, builtin_semantics_number},
    decode::Debit,
    normal::{self, Annex, ExportDeclaration},
    release_recipe::{
        self as wire, BodyRef, Export, ForeignFunction, ForeignLeaf, GrantBinding, GrantKind,
        Launch, ObjectRef, Recipe, Role,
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
pub use foreign::{display_grants, foreign_grant_lines, foreign_grant_refusal};
#[path = "recipe_binding.rs"]
mod binding;
use binding::{Bindings, bind_module, source_bindings};
pub(super) use binding::{Sources, bind_annexes, source_rows, std_sources};
#[path = "recipe_unit.rs"]
mod unit;
pub(super) use unit::prepare_std_unit;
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
    EvaluatorPlace, ServingExecutor, packed_module, read_packed_launch, read_serve_bindings,
    read_serve_services,
};
pub use place_members::PlaceLink;
#[path = "release_placement.rs"]
mod placement;
/// The launcher's record of one assembly (launch.md "Recording and replay"). It lists
/// the admitted recipe's encoded length, so a later re-read of the recipe is bounded by
/// what was admitted rather than by the process allowance.
#[derive(Debug, Serialize)]
pub struct AssemblyRecord {
    pub identity: ContentHash,
    pub recipe: ContentHash,
    pub recipe_len: u64,
    pub toolchain: ContentHash,
    pub link_closure: ContentHash,
    pub digest: ContentHash,
    pub recording: bool,
    pub packed: bool,
}

impl AssemblyRecord {
    pub const LEN: usize = 137;

    pub fn new(
        recipe: ObjectRef,
        toolchain: ContentHash,
        link_closure: ContentHash,
        bytes: &[u8],
        recording: bool,
    ) -> Self {
        let digest = hirsel_native_link::native_debug::ImageDigest::Assembly.hash(bytes);
        let mut record = Self {
            identity: ContentHash([0; 32]),
            recipe: recipe.hash,
            recipe_len: recipe.len,
            toolchain,
            link_closure,
            digest,
            recording,
            packed: false,
        };
        record.identity = Self::key(&record.encode());
        record
    }

    pub fn new_packed(recipe: ObjectRef, toolchain: ContentHash, module_bytes: &[u8]) -> Self {
        let digest = hirsel_mod::digest(module_bytes);
        let mut record = Self {
            identity: ContentHash([0; 32]),
            recipe: recipe.hash,
            recipe_len: recipe.len,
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
        bytes[136] = match (self.packed, self.recording) {
            (false, false) => 0,
            (false, true) => 1,
            (true, false) => 2,
            (true, true) => unreachable!("a packed assembly cannot be a recording build"),
        };
        bytes
    }

    pub fn decode(identity: ContentHash, bytes: &[u8; Self::LEN]) -> Option<Self> {
        let (packed, recording) = match bytes[136] {
            0 => (false, false),
            1 => (false, true),
            2 => (true, false),
            _ => return None,
        };
        (Self::key(bytes) == identity).then(|| Self {
            identity,
            recipe: ContentHash(bytes[..32].try_into().unwrap()),
            recipe_len: u64::from_le_bytes(bytes[128..136].try_into().unwrap()),
            toolchain: ContentHash(bytes[32..64].try_into().unwrap()),
            digest: ContentHash(bytes[64..96].try_into().unwrap()),
            link_closure: ContentHash(bytes[96..128].try_into().unwrap()),
            recording,
            packed,
        })
    }

    /// Read the recipe this record names, bounded by its admitted length.
    pub fn read_recipe(&self, code: &CodeStore) -> std::io::Result<Recipe> {
        crate::code_admission::read_listed_recipe(
            code,
            ObjectRef {
                hash: self.recipe,
                len: self.recipe_len,
            },
        )
    }

    fn key(bytes: &[u8; Self::LEN]) -> ContentHash {
        ContentHash::of_parts("hirsel.assembly-record.v5", [bytes.as_slice()])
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
    /// Shares the normal body already held by the materialized instance, with
    /// the values its constant slots bind.
    Encoded(Arc<[u8]>, crate::instances::Bindings),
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
    Place,
}

pub(super) enum RootAnnex<'a> {
    Serve(&'a [EntryParameter], Option<Vec<u8>>),
    Export(&'a ExportDeclaration),
}

impl CheckProduct {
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
            UnitPreparation::Place,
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
            hirsel_config_schema::launch::check_place_budget(n_place, root_limit)
                .map_err(NativeStop::Entry)?;
        }
        let mut bodies: BTreeMap<_, _> = codes
            .values()
            .map(|&code| (code.body.hash, code))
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
        let mut toolchain: BTreeSet<_> = addresses
            .keys()
            .map(|identity| &identity.definition.0.package)
            .filter(|package| self.index.supplied_by_toolchain(package))
            .cloned()
            .collect();
        let mut foreign_functions = reached.materialized.foreign.clone();
        let mut files: BTreeMap<_, _> = files
            .into_iter()
            .map(|row| (row.path, row.digest))
            .collect();
        let mut values = BTreeMap::new();
        store_values(
            store,
            &mut values,
            &reached.materialized,
            codes.keys().chain(memos.keys()),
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
            reached.materialized.get(&entry).signatures.own,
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
                let mut released = self.release_units(
                    &identity,
                    reached,
                    store,
                    Some(RootAnnex::Export(meta)),
                    None,
                    preparation,
                    options.coverage.as_ref(),
                )?;
                exports.push(Export {
                    name: name.into(),
                    role: role.clone(),
                    address: released.addresses[&identity],
                    signature: Export::signature(
                        reached.materialized.get(&identity).signatures.own,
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
                    raw_bodies.insert(adapter.code.body.hash, (adapter_body, adapter_annex));
                }
                toolchain.extend(
                    released
                        .addresses
                        .keys()
                        .map(|id| &id.definition.0.package)
                        .filter(|package| self.index.supplied_by_toolchain(package))
                        .cloned(),
                );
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
                store_values(
                    store,
                    &mut values,
                    &reached.materialized,
                    released.codes.keys(),
                )?;
                for code in released.codes.into_values() {
                    bodies.entry(code.body.hash).or_insert(code);
                }
                for (hash, payload) in released.raw_bodies {
                    raw_bodies.entry(hash).or_insert(payload);
                }
                let export = released.units.remove(&identity).expect("export has a body");
                let export_annex = export.annex.encode();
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
        exports.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        let mut values = values.into_values().collect::<Vec<_>>();
        values.sort_unstable_by_key(|value| value.hash);
        let foreign =
            self.release_foreign(&entry.definition, &foreign_functions, options, decl, store)?;
        let launch = Launch {
            backend: match options.backend {
                Backend::Cranelift => wire::Backend::Cranelift,
                Backend::Llvm => wire::Backend::Llvm,
            },
            target: options.target.clone(),
            root_limit,
            n_place,
            exit_status: decl.exit,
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
        let installed =
            crate::installation::Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
        let mut prepared = Vec::new();
        let mut covered_by_prepared = BTreeSet::new();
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
                let library = installed.prepared_objects(
                    options.compiler,
                    &launch.target,
                    digest,
                    &Debit::unlimited(),
                )?;
                let mut added = false;
                for (&hash, body) in &bodies {
                    if !covered_by_prepared.contains(&hash) && library.covers(body) {
                        covered_by_prepared.insert(hash);
                        added = true;
                    }
                }
                if added {
                    prepared.push(digest);
                }
            }
            prepared.sort_unstable();
        }
        let mut to_pack = Vec::new();
        for (&hash, pair) in &bodies {
            let (body_bytes, annex_bytes) = if let Some(payload) = raw_bodies.remove(&hash) {
                payload
            } else {
                use std::io::Read;
                let mut body = Vec::new();
                store
                    .open(ObjectKind::Body, pair.body.hash)?
                    .read_to_end(&mut body)?;
                let mut annex = Vec::new();
                store
                    .open(ObjectKind::Annex, pair.annex.hash)?
                    .read_to_end(&mut annex)?;
                (Arc::from(body), annex)
            };
            if covered_by_prepared.contains(&hash) {
                if !store.contains(ObjectKind::Body, pair.body)? {
                    store.put_shared(ObjectKind::Body, hash, &body_bytes)?;
                }
                if !store.contains(ObjectKind::Annex, pair.annex)? {
                    store.put(ObjectKind::Annex, &annex_bytes)?;
                }
            } else {
                to_pack.push((pair.body, pair.annex, body_bytes, annex_bytes));
            }
        }
        let (packs, body_to_pack) = crate::code_admission::packed::pack_bodies(store, to_pack)?;
        for (hash, pair) in &mut bodies {
            if let Some(&pack_idx) = body_to_pack.get(hash) {
                pair.pack = Some(pack_idx);
            }
        }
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
            toolchain: toolchain.into_iter().collect(),
            prepared,
            launch,
        };
        let stored = store.put(ObjectKind::Recipe, &recipe.encode())?;
        store.commit()?;
        Ok(Publication {
            root: stored.hash,
            recipe_len: stored.len,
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
    pub(super) fn release_units(
        &self,
        entry: &Identity,
        reached: &Reachable<'_>,
        store: &CodeStore,
        root_annex: Option<RootAnnex<'_>>,
        index: Option<&Memos>,
        preparation: UnitPreparation,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released, NativeStop> {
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

    #[allow(clippy::too_many_arguments)]
    fn release_instance_units(
        &self,
        roots: &[Identity],
        instances: &[Identity],
        materialized: &crate::instances::InstanceSet,
        store: &CodeStore,
        root_annex: Option<RootAnnex<'_>>,
        index: Option<&Memos>,
        preparation: UnitPreparation,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released, NativeStop> {
        let _phase = crate::meter::trace::span("release units");
        let entry = &roots[0];
        let phase = crate::meter::trace::span("release unit sources");
        let anchored = instances
            .iter()
            .map(|i| materialized.get(i).anchored_items())
            .collect::<io::Result<Vec<_>>>()?;
        let items = anchored.iter().flatten().cloned().collect::<Vec<_>>();
        let map = self.native_sources(&items)?;
        drop(items);
        let sources = map.positions();
        let rows = source_rows(&map)?;
        let files = index.map(|_| file_digests(&map)).transpose()?;
        drop(phase);
        let local = index.filter(|_| store.is_cache() && crate::working_sets::retaining());
        let write_loose = store.is_cache();
        let mut units = BTreeMap::new();
        let mut codes = BTreeMap::new();
        let mut memos = BTreeMap::new();
        let mut raw_bodies = BTreeMap::new();
        for (identity, anchored) in instances.iter().zip(&anchored) {
            let instance = materialized.get(identity);
            let keep_unit = preparation != UnitPreparation::Place || identity == entry;
            let factory = self
                .serving_selection
                .as_ref()
                .filter(|place| identity.definition == place.factory.definition)
                .map(|place| &self.export_declarations[&place.factory.definition]);
            let memo = match (index, &files) {
                (Some(index), Some(files)) if identity != entry && factory.is_none() => {
                    let key = memo_key(identity, instance, anchored, &map, files)?;
                    if let Some(address) = index.read.units.get(&key)
                        && let Some(bytes) = index.records.get_shared(*address)?
                        && let Some(memo) = crate::decode::<Memo>(bytes.as_ref())
                        && store.contains(ObjectKind::Body, memo.code().body)?
                        && store.contains(ObjectKind::Annex, memo.code().annex)?
                    {
                        memos.insert(identity.clone(), (key, Arc::new(memo)));
                        continue;
                    }
                    Some(key)
                }
                _ => None,
            };
            // A public dev Place builds its image from the admitted recipe. Its
            // previous publication can still supply this unit's exact source
            // annex, even though executable assembly never wrote a unit index.
            let cached_key = memo.filter(|_| {
                local.is_some() && preparation != UnitPreparation::Eager && coverage.is_none()
            });
            if let Some((code, annex)) =
                cached_key.and_then(|key| crate::working_sets::PUBLISHED_ANNEXES.get(&key))
                && store.contains(ObjectKind::Body, code.body)?
                && store.contains(ObjectKind::Annex, code.annex)?
            {
                raw_bodies.insert(code.body.hash, (Arc::clone(&instance.code), annex.encode()));
                codes.insert(identity.clone(), code);
                if keep_unit {
                    units.insert(
                        identity.clone(),
                        Unit {
                            code,
                            module: UnitModule::Encoded(
                                Arc::clone(&instance.code),
                                instance.values.clone(),
                            ),
                            values: instance.values.clone(),
                            annex,
                            builtins: instance_builtins(instance),
                            memo,
                            coverage: None,
                        },
                    );
                }
                continue;
            }
            // The materialised body is the unit's, before binding: it still
            // has its anchors.
            let coverage = match coverage {
                Some(scope) => {
                    let module = instance.transient_ir()?;
                    Some(
                        hirsel_core_ir::coverage::unit_decisions(&module, scope)
                            .map_err(NativeStop::Coverage)?,
                    )
                }
                None => None,
            };
            // The materialised module is `retain`'s canonical decoding of
            // `instance.code`, so its annex is read off without encoding again.
            let (mut annex, module) = if !keep_unit {
                (instance.annex(&sources)?, None)
            } else if preparation != UnitPreparation::Eager && identity != entry {
                (
                    instance.annex(&sources)?,
                    Some(UnitModule::Encoded(
                        Arc::clone(&instance.code),
                        instance.values.clone(),
                    )),
                )
            } else {
                let (annex, module) = instance.prepare_assembly(&sources)?;
                (annex, Some(UnitModule::Decoded(Box::new(module))))
            };
            if let Some(declaration) = factory {
                annex.3 = Some(declaration.clone());
            }
            if identity == entry {
                match &root_annex {
                    Some(RootAnnex::Serve(parameters, error)) => {
                        annex.1 = Some(parameters.to_vec());
                        annex.2.clone_from(error);
                    }
                    Some(RootAnnex::Export(declaration)) => annex.3 = Some((*declaration).clone()),
                    None => (),
                }
            }
            let annex_bytes = annex.encode();
            let code = if write_loose {
                BodyRef::loose(
                    store.put_shared(ObjectKind::Body, instance.body, &instance.code)?,
                    store.put(ObjectKind::Annex, &annex_bytes)?,
                )
            } else {
                BodyRef::loose(
                    ObjectRef {
                        hash: instance.body,
                        len: instance.code.len() as u64,
                    },
                    ObjectRef {
                        hash: ObjectKind::Annex.hash(&annex_bytes),
                        len: annex_bytes.len() as u64,
                    },
                )
            };
            raw_bodies.insert(code.body.hash, (Arc::clone(&instance.code), annex_bytes));
            codes.insert(identity.clone(), code);
            // A Place keeps only its entry's unit, but every unit's annex
            // stays memoized so the next edit's publication reuses it.
            let annex = Arc::new(annex);
            if let Some(key) = cached_key {
                crate::working_sets::PUBLISHED_ANNEXES.insert(key, (code, annex.clone()));
            }
            if let Some(module) = module {
                units.insert(
                    identity.clone(),
                    Unit {
                        code,
                        module,
                        values: instance.values.clone(),
                        annex,
                        builtins: instance_builtins(instance),
                        memo,
                        coverage,
                    },
                );
            }
        }
        let invalid = || NativeStop::Entry("incomplete or inconsistent recipe closure".into());
        let _phase = crate::meter::trace::span("release unit groups");
        let mut groups = Vec::new();
        let mut inline_groups = Vec::new();
        let mut classify_group = |hash: ContentHash, bytes: &[u8]| -> io::Result<()> {
            let decoded = Group::decode(bytes, &Debit::unlimited())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if let Some(inline) = wire::InlineGroup::from_group(hash, &decoded) {
                inline_groups.push(inline);
            } else {
                groups.push(store.put_addressed(ObjectKind::Group, hash, bytes)?);
            }
            Ok(())
        };
        let addresses = if let Some(index) = local {
            let remembered = crate::working_sets::RECIPE_GROUPS
                .get_or(Some(index.key), || Ok::<_, io::Error>(Arc::default()))?;
            let mut remembered = remembered.lock().unwrap();
            if !remembered
                .as_mut()
                .is_some_and(|groups| groups.update(instances, materialized))
            {
                *remembered = Some(
                    super::recipe_groups::Groups::new(entry, instances, materialized)
                        .ok_or_else(invalid)?,
                );
            }
            let plan = &remembered.as_ref().unwrap().plan;
            for (hash, bytes) in plan.frames() {
                classify_group(hash, bytes)?;
            }
            plan.addresses()
        } else {
            let mut pending = Vec::new();
            let addresses = materialized
                .groups(
                    instances,
                    None,
                    roots.iter().cloned(),
                    &materialized.foreign_addresses,
                    |hash, bytes| pending.push((hash, bytes)),
                )
                .ok_or_else(invalid)?;
            for (hash, bytes) in &pending {
                classify_group(*hash, bytes)?;
            }
            Arc::new(addresses)
        };
        groups.sort_unstable_by_key(|group| group.hash);
        inline_groups.sort_unstable_by_key(|group| group.hash);
        units.retain(|identity, _| addresses.contains_key(identity));
        codes.retain(|identity, _| addresses.contains_key(identity));
        memos.retain(|identity, _| addresses.contains_key(identity));
        Ok(Released {
            units,
            codes,
            memos,
            groups,
            inline_groups,
            raw_bodies,
            addresses,
            files: rows,
        })
    }
}

fn publish_adapter(
    export: &crate::PackExportDecl,
    addresses: &BTreeMap<Identity, ContentHash>,
) -> Result<(wire::InlineGroup, Unit, Arc<[u8]>, Vec<u8>), NativeStop> {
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
        module: UnitModule::Encoded(Arc::clone(&body_bytes), None),
        values: None,
        annex: Arc::new(annex),
        builtins,
        memo: None,
        coverage: None,
    };
    Ok((inline, unit, body_bytes, annex_bytes))
}

fn store_values<'a>(
    store: &CodeStore,
    values: &mut BTreeMap<ContentHash, ObjectRef>,
    materialized: &crate::instances::InstanceSet,
    identities: impl Iterator<Item = &'a Identity>,
) -> io::Result<()> {
    for identity in identities {
        let instance = materialized.get(identity);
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
pub(super) struct Released {
    pub(super) units: BTreeMap<Identity, Unit>,
    codes: BTreeMap<Identity, BodyRef>,
    memos: Hits,
    groups: Vec<ObjectRef>,
    inline_groups: Vec<wire::InlineGroup>,
    raw_bodies: BTreeMap<ContentHash, (Arc<[u8]>, Vec<u8>)>,
    addresses: Arc<BTreeMap<Identity, ContentHash>>,
    /// The source rows of the files the units' sites are in.
    pub(super) files: Vec<wire::SourceRow>,
}
