//! Publish a checked program's typed export directory and code closure.
use super::recipe_grants::{GRANT_NAMES, grant_name, kind, net_rule};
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
    normal::{self, Annex, ExportDeclaration, Slot},
    release_recipe::{
        self as wire, BodyRef, Export, ForeignFunction, ForeignLeaf, GrantBinding, GrantKind,
        Launch, ObjectRef, Recipe, Role,
    },
    source::{SourceMap, anchored_items},
};
use hirsel_core_resolve::{ForeignArchiveCapture, ForeignCode, ForeignModuleCapture};
#[path = "release_assembly.rs"]
mod assembly;
#[path = "publication_dispatch.rs"]
mod dispatch;
use assembly::launch_options;
pub(crate) use assembly::{LIBRARY_OBJECTS, parse_root};
pub(crate) use dispatch::run_publication_worker;
#[path = "release_recipe_foreign.rs"]
mod foreign;
pub(crate) use foreign::{display_grants, foreign_grant_lines, foreign_grant_refusal};
#[path = "recipe_binding.rs"]
mod binding;
pub(super) use binding::bind_annexes;
use binding::{Bindings, bind_module, source_bindings};
#[path = "recipe_unit.rs"]
mod unit;
pub(super) use unit::prepare_std_unit;
use unit::{instance_builtins, prepare_unit};
#[derive(Debug, Serialize)]
pub struct AssemblyRecord {
    pub identity: ContentHash,
    pub recipe: ContentHash,
    pub toolchain: ContentHash,
    pub digest: ContentHash,
    pub recording: bool,
}

impl AssemblyRecord {
    pub(crate) fn new(
        recipe: ContentHash,
        toolchain: ContentHash,
        bytes: &[u8],
        recording: bool,
    ) -> Self {
        let digest = crate::native_debug::ImageDigest::Assembly.hash(bytes);
        let mut record = Self {
            identity: ContentHash([0; 32]),
            recipe,
            toolchain,
            digest,
            recording,
        };
        record.identity = Self::key(&record.encode());
        record
    }

    pub(crate) fn encode(&self) -> [u8; 97] {
        let mut bytes = [0; 97];
        bytes[..32].copy_from_slice(&self.recipe.0);
        bytes[32..64].copy_from_slice(&self.toolchain.0);
        bytes[64..96].copy_from_slice(&self.digest.0);
        bytes[96] = u8::from(self.recording);
        bytes
    }

    pub(crate) fn decode(identity: ContentHash, bytes: &[u8; 97]) -> Option<Self> {
        let recording = match bytes[96] {
            0 => false,
            1 => true,
            _ => return None,
        };
        (Self::key(bytes) == identity).then(|| Self {
            identity,
            recipe: ContentHash(bytes[..32].try_into().unwrap()),
            toolchain: ContentHash(bytes[32..64].try_into().unwrap()),
            digest: ContentHash(bytes[64..96].try_into().unwrap()),
            recording,
        })
    }

    fn key(bytes: &[u8; 97]) -> ContentHash {
        ContentHash::of_parts("hirsel.assembly-record.v2", [bytes.as_slice()])
    }
}

#[derive(Clone)]
pub(super) struct Unit {
    code: BodyRef,
    module: UnitModule,
    /// The values the constant slots of `code` bind (PROG-10).
    values: crate::instances::Bindings,
    annex: Annex,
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
    points: Vec<(String, u32, u32)>,
    /// Each item binding added to the unit's module: its index and its site
    /// in `points`.
    anchored: Vec<(u32, u32)>,
    /// An emitter, and the key of the unit's bound object under it.
    object: (ContentHash, ContentHash),
}

impl Memo {
    fn code(&self) -> BodyRef {
        let object = |(hash, len)| ObjectRef { hash, len };
        BodyRef {
            body: object(self.body),
            annex: object(self.annex),
        }
    }
}

/// The units a publication took from its memos: each one's memo key and memo.
type Hits = BTreeMap<Identity, (ContentHash, Arc<Memo>)>;

/// A store's unit index for one entry: each unit memo by its key.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct UnitIndex {
    schema: u32,
    units: BTreeMap<ContentHash, Arc<Memo>>,
}
const UNIT_INDEX_SCHEMA: u32 = 3;

/// Where a publication's unit memos come from and go: its index's key, the
/// index as read, and the code store its bodies are in.
pub(super) struct Memos {
    key: ContentHash,
    read: UnitIndex,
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

/// Hash the current reached annexes in body order for a cached test pass.
pub(crate) fn test_site_digest(
    product: &CheckProduct,
    test: &DefPath,
    limit: usize,
) -> Result<ContentHash, NativeStop> {
    use sha2::{Digest, Sha256};

    let reached = product.reachable(test, limit)?;
    let instances = reached.require()?;
    let items = instances
        .iter()
        .map(|identity| reached.materialized.get(identity).ir().map(anchored_items))
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let sources = product.native_sources(&items)?;
    let positions = sources.positions();
    let mut hashes = BTreeSet::new();
    for identity in instances {
        let instance = reached.materialized.get(identity);
        let unit = prepare_unit(instance.ir()?, instance.function, &positions);
        hashes.insert((unit.code.body.hash, unit.code.annex.hash));
    }
    let mut hash = Sha256::new();
    for (_, annex) in hashes {
        hash.update(annex.0);
    }
    Ok(ContentHash(hash.finalize().into()))
}

pub struct Publication {
    pub(crate) root: ContentHash,
    pub(crate) recipe: Recipe,
    pub(super) units: BTreeMap<Identity, Unit>,
    /// The units an earlier publication's memo gave, apart from `units`.
    memos: Hits,
    index: Option<Memos>,
    addresses: Arc<BTreeMap<Identity, ContentHash>>,
    link_archives: LinkArchives,
    /// The entry's parameters the recipe leaves ungranted, in order (R3).
    pub(crate) ungranted: Vec<String>,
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
        let defer_modules = matches!(options.backend, Backend::Cranelift) || options.optimize;
        let Released {
            mut units,
            mut memos,
            groups,
            addresses,
        } = self.release_units(
            &entry,
            reached,
            store,
            Some(RootAnnex::Serve(&decl.parameters, error)),
            index.as_ref(),
            defer_modules,
            options.coverage.as_ref(),
        )?;
        if crate::native_entry::reaches_place(
            addresses.keys().map(|identity| &identity.definition),
            |package| self.index.supplied_by_toolchain(package),
        ) {
            crate::cli::launch_settings::PLACE_BYTES
                .check(n_place)
                .map_err(NativeStop::Entry)?;
            crate::cli::launch_settings::check_place_budget(n_place, options.root_limit)
                .map_err(NativeStop::Entry)?;
        }
        let mut bodies: BTreeMap<_, _> = units
            .iter()
            .map(|(_, unit)| (unit.code.body.hash, unit.code))
            .chain(
                memos
                    .values()
                    .map(|(_, memo)| (memo.code().body.hash, memo.code())),
            )
            .collect();
        let mut groups: BTreeMap<_, _> = groups.into_iter().map(|row| (row.hash, row)).collect();
        let mut toolchain: BTreeSet<_> = addresses
            .keys()
            .map(|identity| &identity.definition.0.package)
            .filter(|package| self.index.supplied_by_toolchain(package))
            .cloned()
            .collect();
        let mut foreign_functions = reached.materialized.foreign.clone();
        let mut values = BTreeMap::new();
        store_values(
            store,
            &mut values,
            reached,
            units.keys().chain(memos.keys()),
        )?;
        let mut exports = vec![Export::serve(
            entry.clone(),
            addresses[&entry],
            reached.materialized.get(&entry).signatures.own,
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
                let pack = &self.pack_exports[&declared.path];
                let meta = pack
                    .declaration
                    .as_ref()
                    .expect("the checked export has a source declaration");
                let identity = Identity::plain(declared.path.clone());
                let mut released = self.release_units(
                    &identity,
                    reached,
                    store,
                    Some(RootAnnex::Export(meta)),
                    None,
                    defer_modules,
                    options.coverage.as_ref(),
                )?;
                exports.push(Export {
                    name: name.into(),
                    role,
                    address: released.addresses[&identity],
                    signature: Export::signature(
                        reached.materialized.get(&identity).signatures.own,
                        Some(meta),
                    ),
                    identity: identity.clone(),
                });
                if role == Role::Publish {
                    let (group, body) = publish_adapter(pack, store, &released.addresses)?;
                    groups.insert(group.hash, group);
                    bodies.insert(body.body.hash, body);
                }
                toolchain.extend(
                    released
                        .addresses
                        .keys()
                        .map(|id| &id.definition.0.package)
                        .filter(|package| self.index.supplied_by_toolchain(package))
                        .cloned(),
                );
                groups.extend(released.groups.into_iter().map(|row| (row.hash, row)));
                foreign_functions.extend(reached.materialized.foreign.iter().cloned());
                store_values(store, &mut values, reached, released.units.keys())?;
                for unit in released.units.values() {
                    bodies.entry(unit.code.body.hash).or_insert(unit.code);
                }
                let export = released.units.remove(&identity).expect("export has a body");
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
        let ungranted = super::recipe_grants::ungranted(&foreign.grants, &decl.parameters);
        let launch = Launch {
            backend: match options.backend {
                Backend::Cranelift => wire::Backend::Cranelift,
                Backend::Llvm => wire::Backend::Llvm,
            },
            target: options.target.clone(),
            root_limit: options.root_limit,
            n_place,
            exit_status: decl.exit,
            grants: foreign.grants,
        };
        let recipe = Recipe {
            exports,
            groups: groups.into_values().collect(),
            bodies: bodies.into_values().collect(),
            values,
            foreign_modules: foreign.modules,
            foreign_archives: foreign.archives,
            toolchain: toolchain.into_iter().collect(),
            launch,
        };
        let root = store.put(ObjectKind::Recipe, &recipe.encode())?.hash;
        store.commit()?;
        Ok(Publication {
            root,
            recipe,
            units,
            memos,
            index,
            addresses,
            link_archives: foreign.link_archives,
            ungranted,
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
        defer_modules: bool,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released, NativeStop> {
        let _phase = crate::meter::trace::span("release units");
        let instances = reached.require()?;
        let anchored = instances
            .iter()
            .map(|i| reached.materialized.get(i).anchored_items())
            .collect::<io::Result<Vec<_>>>()?;
        let items = anchored.iter().flatten().cloned().collect::<Vec<_>>();
        let map = self.native_sources(&items)?;
        let sources = map.positions();
        let files = index.map(|_| file_digests(&map)).transpose()?;
        let local = index.filter(|_| store.is_cache() && crate::resident::serving());
        let mut units = BTreeMap::new();
        let mut memos = BTreeMap::new();
        for (identity, anchored) in instances.iter().zip(&anchored) {
            let instance = reached.materialized.get(identity);
            let memo = match (index, &files) {
                (Some(index), Some(files)) if identity != entry => {
                    let key = memo_key(identity, instance, anchored, &map, files)?;
                    if let Some(memo) = index.read.units.get(&key)
                        && store.contains(ObjectKind::Body, memo.code().body)?
                        && store.contains(ObjectKind::Annex, memo.code().annex)?
                    {
                        memos.insert(identity.clone(), (key, Arc::clone(memo)));
                        continue;
                    }
                    Some(key)
                }
                _ => None,
            };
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
            let (mut annex, module) = if defer_modules && identity != entry {
                (
                    instance.annex(&sources)?,
                    UnitModule::Encoded(Arc::clone(&instance.code), instance.values.clone()),
                )
            } else {
                let (annex, module) = instance.prepare_assembly(&sources)?;
                (annex, UnitModule::Decoded(Box::new(module)))
            };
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
            let code = BodyRef {
                body: store.put_shared(ObjectKind::Body, instance.body, &instance.code)?,
                annex: store.put(ObjectKind::Annex, &annex.encode())?,
            };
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
        let invalid = || NativeStop::Entry("incomplete or inconsistent recipe closure".into());
        let (mut groups, addresses) = if let Some(index) = local {
            let remembered = crate::resident::RECIPE_GROUPS
                .get_or(Some(index.key), || Ok::<_, io::Error>(Arc::default()))?;
            let mut remembered = remembered.lock().unwrap();
            if !remembered
                .as_mut()
                .is_some_and(|groups| groups.update(instances, &reached.materialized))
            {
                *remembered = Some(
                    super::recipe_groups::Groups::new(entry, instances, &reached.materialized)
                        .ok_or_else(invalid)?,
                );
            }
            let plan = &remembered.as_ref().unwrap().plan;
            let groups = plan
                .frames()
                .map(|(hash, bytes)| store.put_addressed(ObjectKind::Group, hash, bytes))
                .collect::<io::Result<Vec<_>>>()?;
            (groups, plan.addresses())
        } else {
            let mut pending = Vec::new();
            let addresses = reached
                .materialized
                .groups(
                    instances,
                    None,
                    [entry.clone()],
                    &reached.materialized.foreign_addresses,
                    |hash, bytes| pending.push((hash, bytes)),
                )
                .ok_or_else(invalid)?;
            let groups = pending
                .iter()
                .map(|(hash, bytes)| store.put_addressed(ObjectKind::Group, *hash, bytes))
                .collect::<io::Result<Vec<_>>>()?;
            (groups, Arc::new(addresses))
        };
        groups.sort_unstable_by_key(|group| group.hash);
        units.retain(|identity, _| addresses.contains_key(identity));
        memos.retain(|identity, _| addresses.contains_key(identity));
        Ok(Released {
            units,
            memos,
            groups,
            addresses,
        })
    }
}

fn publish_adapter(
    export: &crate::PackExportDecl,
    store: &CodeStore,
    addresses: &BTreeMap<Identity, ContentHash>,
) -> Result<(ObjectRef, BodyRef), NativeStop> {
    let module = &export.module;
    let root = module
        .functions
        .iter()
        .position(|function| function.pack_export)
        .expect("a checked PackExportDecl has an adapter");
    let sources = SourceMap::default();
    let (body, annex) =
        normal::encode_with_annex(module, FuncId(root as u32), &sources.positions());
    let code = BodyRef {
        body: store.put(ObjectKind::Body, &body.bytes)?,
        annex: store.put(ObjectKind::Annex, &annex.encode())?,
    };
    let slots = body
        .slots
        .iter()
        .map(|slot| {
            let identity = slot.identity(module);
            if let Some(number) = builtin_semantics_number(&identity.definition) {
                return Ok(Binding::Builtin(number));
            }
            addresses
                .get(&identity)
                .copied()
                .map(Binding::External)
                .ok_or_else(|| {
                    NativeStop::Entry(format!("Publish adapter missing {}", identity.definition))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let group = Group {
        members: vec![Member {
            body: code.body.hash,
            slots,
        }],
    };
    Ok((store.put(ObjectKind::Group, &group.encode())?, code))
}

fn store_values<'a>(
    store: &CodeStore,
    values: &mut BTreeMap<ContentHash, ObjectRef>,
    reached: &Reachable<'_>,
    identities: impl Iterator<Item = &'a Identity>,
) -> io::Result<()> {
    for identity in identities {
        let instance = reached.materialized.get(identity);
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
    memos: Hits,
    groups: Vec<ObjectRef>,
    addresses: Arc<BTreeMap<Identity, ContentHash>>,
}

/// Each source file's digest: its path, its text and its annex points, all
/// a site resolved in it reads.
fn file_digests(map: &SourceMap) -> io::Result<Vec<ContentHash>> {
    map.files
        .iter()
        .map(|file| {
            key(
                "hirsel.recipe-unit-file.v1",
                &(&file.path, &file.text, map.points.get(&file.path)),
            )
        })
        .collect()
}

/// A unit's memo key: every input of its preparation. The instance's
/// identity and its definition's record fix its module, as they key its
/// instance object; its body hash fixes the normal body; and its anchored
/// items' bindings, with the digests of their files, fix every site its
/// annex resolves. The entry, whose annex also takes the startup names, is
/// never memoized.
fn memo_key(
    identity: &Identity,
    instance: &crate::instances::InstanceBody,
    anchored: &[DefPath],
    map: &SourceMap,
    files: &[ContentHash],
) -> io::Result<ContentHash> {
    let positions = anchored
        .iter()
        .map(|item| {
            let binding = map.items.get(item);
            (
                item,
                binding.map(|binding| (files[binding.file as usize], binding.file_offset)),
            )
        })
        .collect::<Vec<_>>();
    key(
        "hirsel.recipe-unit.v1",
        &(
            identity,
            instance.product.as_ref().map(|product| product.record),
            instance.body,
            &instance.signatures.values,
            instance.function.0,
            positions,
        ),
    )
}

impl Memos {
    /// The bound module of the unit `identity` whose memo is `memo`, decoded
    /// from its stored body and annex as its preparation made it. Its items
    /// are bound in the source map as its memo's (`bind_annexes`).
    fn module(&self, identity: &Identity, memo: &Memo) -> Result<Module, NativeStop> {
        use std::io::Read;
        let read = |kind: ObjectKind, (hash, len): (ContentHash, u64)| {
            let mut bytes = Vec::new();
            self.code.open(kind, hash)?.read_to_end(&mut bytes)?;
            if bytes.len() as u64 != len || kind.hash(&bytes) != hash {
                return Err(NativeStop::Link(format!(
                    "a memoized unit's stored code changed: {}",
                    identity.definition
                )));
            }
            Ok(bytes)
        };
        let refused = |error| {
            NativeStop::Link(format!(
                "a memoized unit's stored code does not decode: {}: {error:?}",
                identity.definition
            ))
        };
        let body = read(ObjectKind::Body, memo.body)?;
        let mut module = normal::decode(&body, &Debit::unlimited())
            .map_err(refused)?
            .module;
        let annex = Annex::decode(
            &read(ObjectKind::Annex, memo.annex)?,
            &module,
            &Debit::unlimited(),
        )
        .map_err(refused)?;
        crate::instances::bind_values(&mut module, &memo.values);
        let symbol = hirsel_core_ir::symbol(identity.digest());
        bind_module(&mut module, &annex, Some(&symbol));
        Ok(module)
    }

    /// The unit index of `entry`'s publications under `options`, read from `options`' store:
    /// none for an optimised LLVM build, whose units a separately lowered std takes, or a coverage
    /// build. Its key names no code store: a memo is taken only while `code` holds its body and
    /// annex, and its module is read back under its hash.
    fn open(
        options: &NativeOptions,
        entry: &Identity,
        code: &CodeStore,
    ) -> Result<Option<Self>, NativeStop> {
        // A coverage build reads each unit's decisions off its body.
        if matches!(options.backend, Backend::Llvm) && options.optimize
            || options.coverage.is_some()
        {
            return Ok(None);
        }
        let key = key(
            "hirsel.recipe-unit-index.v2",
            &(crate::reuse::compiler_identity(), entry),
        )?;
        let read = cached(&Store::cas(&options.cas)?, key)?
            .and_then(|bytes| crate::decode::<UnitIndex>(&bytes))
            .filter(|index| index.schema == UNIT_INDEX_SCHEMA)
            .unwrap_or_default();
        Ok(Some(Self {
            key,
            read,
            code: code.clone(),
        }))
    }
}
