//! The release std: plain library instances, and every instance they reach,
//! lowered apart from the program. Every root is an export; a
//! program calls it by its symbol and holds none of its bodies. Every
//! optimised LLVM build takes one, of two kinds:
//! - prebuilt: `std-product` lowers every plain function its image checked
//!   whole, less the held roots, in several modules with
//!   their dependencies. It runs the full optimizer on each and generates every
//!   part's machine code into the image's own store ([`PREBUILT`]), once per
//!   toolchain and target. A build over that image whose units agree with the
//!   side's takes it, and lowers and generates none of it.
//! - reached: any other build lowers the plain roots its own closure reaches
//!   into its side of the content store, keeping in the program the plain roots its
//!   helpers and specialised library instances call, so their call chains
//!   optimise together; scalar floating-point routines are lent instead.
//!
//! A program lowers every other library instance it reaches itself, so its
//! optimiser sees the closure and dictionary arguments it passes them, and
//! the held roots alone: those that take code a caller can bind
//! ([`callable_variants::takes_code`]) and those that make an owned network
//! wait, whose private and returnable variants a program builds.
//!
//! The unit and a program meet at five contracts:
//! - callable: each root is defined under its instance symbol, and one
//!   with a step-free body also under that body's code symbol;
//! - step: each root's [`Summary`] (step-free body, opens a bound,
//!   launches) stands in the program's step specialisation for the body it
//!   calls;
//! - width: neither side resolves a blob's `W` over the other's bodies;
//! - link: every other strong definition of the unit is renamed into its
//!   own namespace (`$std`), so no name the unit defines meets a program's;
//! - site: the unit's site references name source items, whose words the
//!   program's source map assigns over the unit's points and its own.
//!
//! The unit also lends its bodies of at most [`LEND_LIMIT`] instructions,
//! after its own optimiser, to each program's inliner
//! ([`hirsel_llvm_lazy::Lend`]) as `available_externally` definitions: a
//! call site LLVM's inline cost takes inlines the body, and every other call
//! reaches the unit's part, whose machine code is generated apart from the
//! program. A body copied into a program keeps the unit's site references
//! and step charges; each call it keeps reaches the unit's part under the
//! same five contracts.
use super::recipe_build::{StagedStdUnit, Unit};
use super::*;
use crate::native::{NativeOptions, NativeStop, ObjectProduct};
use crate::native_object::{self, Adjacency};
use crate::remote::{self, Remote};
use hirsel_core_ir::step_contexts::Summary;
use hirsel_core_ir::{FuncId, Identity, release_recipe::SourceRow, source::NativeObject};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
#[path = "std_release/deferred.rs"]
mod deferred;
#[path = "std_release/finish.rs"]
mod finish;
#[cfg(any(test, feature = "native-test-fixtures"))]
pub(super) use adjacency_laws::residual_roots;
use finish::finish;
#[path = "std_release/held.rs"]
mod held;
#[path = "std_release/image.rs"]
pub(crate) mod image;
#[path = "std_release/prebuild.rs"]
mod prebuild;
use prebuild::lower;
#[path = "std_release/select.rs"]
mod select;
#[path = "std_release/stored.rs"]
mod stored;
use stored::{
    code_name, load_record, named_rows, part_name, read_prebuilt_object, record_files, whole,
};

const STD_SCHEMA: u32 = 18;

/// The largest body, in LLVM instructions after the std's optimiser, the std
/// lends a program's inliner. LLVM's inline cost decides each call site; this
/// bounds what each program reads and links.
const LEND_LIMIT: usize = 2000;

/// The source law runner places program modules in the core and std packages.
fn library(definition: &DefPath) -> bool {
    (definition.package_is("std", "1") || definition.package_is("core", "1"))
        && definition
            .0
            .modules
            .first()
            .is_none_or(|name| name != "tests")
}

#[derive(Serialize, Deserialize)]
struct StdRecord {
    schema: u32,
    prebuilt: bool,
    requested: Vec<Identity>,
    roots: Vec<Identity>,
    units: Vec<(Identity, ContentHash)>,
    summaries: Vec<(ContentHash, Summary)>,
    points: crate::source_delta::FilePoints,
    exports: Vec<BTreeSet<String>>,
    parts: Vec<StdPart>,
    lent: Vec<Bare>,
    lends: Vec<bool>,
    shared: BTreeSet<String>,
    dependencies: Option<Vec<Vec<u32>>>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct StdPart {
    name: String,
    strong: bool,
    module: usize,
}

/// A separately lowered release std, as a program's assembly takes it.
pub struct StdSide {
    pub key: ContentHash,
    pub roots: BTreeSet<Identity>,
    pub summaries: BTreeMap<ContentHash, Summary>,
    pub points: crate::source_delta::FilePoints,
    pub(crate) parts: StdParts,
    pub(crate) lent: Vec<Bare>,
    pub lowered: u64,
}

#[derive(Clone)]
pub(crate) struct SideUnits<U> {
    roots: Vec<Identity>,
    units: BTreeMap<Identity, U>,
    files: Vec<SourceRow>,
    dependencies: Option<Vec<Vec<u32>>>,
}

trait LowerUnit: Clone {
    fn owner(&self) -> io::Result<ContentHash>;
    fn load(self) -> io::Result<Unit>;
}

impl LowerUnit for Unit {
    fn owner(&self) -> io::Result<ContentHash> {
        Unit::owner(self)
    }
    fn load(self) -> io::Result<Unit> {
        Ok(self)
    }
}

impl LowerUnit for StagedStdUnit {
    fn owner(&self) -> io::Result<ContentHash> {
        Ok(self.owner)
    }
    fn load(self) -> io::Result<Unit> {
        StagedStdUnit::load(self)
    }
}

#[derive(Clone, Default)]
pub(crate) struct ModuleRoots {
    roots: Vec<Identity>,
    shared: Vec<Identity>,
    reached: BTreeSet<Identity>,
    lends: bool,
}

const STD_NAMESPACE: &str = hirsel_llvm_lazy::LENT_NAMESPACE;
/// The suffix of internal helpers shared across non-lending packed modules.
/// Ends with [`STD_NAMESPACE`] so reach resolution treats it as std-owned.
const SHARED_NAMESPACE: &str = "$shared$std";

fn namespace(module: usize) -> Cow<'static, str> {
    if module == 0 {
        Cow::Borrowed(STD_NAMESPACE)
    } else {
        Cow::Owned(format!("$part{module}{STD_NAMESPACE}"))
    }
}

/// Whether a non-exported symbol defined in a deferred (`lends == false`)
/// packed library module is content-addressed and ABI-self-describing, so
/// every deferred module can share a single definition under
/// [`SHARED_NAMESPACE`]. Register-carrier `.words` twins stay module-private
/// because their split-carrier signature depends on per-module role facts.
fn is_shared_deferred_symbol(name: &[u8]) -> bool {
    if name.ends_with(b".words") {
        return false;
    }
    if name.starts_with(b"hirsel.g.") {
        return true;
    }
    name.len() >= 65
        && name[0] == b'h'
        && name[1..65]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        && (name.len() == 65 || name[65] == b'.')
}

fn symbol_suffix(
    name: &[u8],
    module: usize,
    lends: bool,
    is_shared_helper: bool,
    is_private_local: bool,
) -> Option<Cow<'static, str>> {
    if !lends && is_shared_helper {
        Some(Cow::Borrowed(SHARED_NAMESPACE))
    } else if is_private_local {
        if !lends && is_shared_deferred_symbol(name) {
            Some(Cow::Borrowed(SHARED_NAMESPACE))
        } else {
            Some(namespace(module))
        }
    } else {
        None
    }
}

fn part_final_name(
    part: &StdPart,
    exports: &BTreeSet<String>,
    lends: bool,
    shared: &BTreeSet<String>,
) -> Vec<u8> {
    let mut name = part.name.as_bytes().to_vec();
    if !part.name.is_empty() && !exports.contains(&part.name) {
        let is_shared_helper = !lends && shared.contains(&part.name);
        if let Some(suffix) =
            symbol_suffix(&name, part.module, lends, is_shared_helper, part.strong)
        {
            name.extend_from_slice(suffix.as_bytes());
        }
    }
    name
}

pub(crate) fn std_side(
    units: &BTreeMap<Identity, Unit>,
    entry: &Identity,
    library: Option<&Path>,
    options: &NativeOptions,
    rows: &[SourceRow],
) -> Result<StdSide, NativeStop> {
    let generator = Generator::of(options);
    let kin = generator.kin(crate::tool_inputs::llvm_library()?)?;
    let empty = |key| StdSide {
        key,
        roots: BTreeSet::new(),
        summaries: BTreeMap::new(),
        points: BTreeMap::new(),
        parts: StdParts::default(),
        lent: Vec::new(),
        lowered: 0,
    };
    // A coverage build of a library package flags its bodies in the
    // program's own module: a side lends its bodies, so it is cut per
    // definition and holds no records, and its key omits the switch.
    let covered = options.coverage.as_ref().is_some_and(|scope| {
        units
            .keys()
            .any(|i| self::library(&i.definition) && scope.contains(&i.definition.0.package))
    });
    if covered {
        return Ok(empty(side_key(kin, false, &[], &[], &[], None)?));
    }
    if let Some(side) = prebuilt_side(units, library, kin, rows, options)? {
        return Ok(side);
    }
    #[cfg(any(test, feature = "native-test-fixtures"))]
    adjacency_laws::before_fallback()?;
    let (roots, reached) = if options.output_kind == hirsel_core_layout::OutputKind::Module {
        select::module_side(units, entry)
    } else {
        select::program_side(units, entry)
    };
    if roots.is_empty() {
        return Ok(empty(side_key(kin, false, &[], &[], &[], None)?));
    }
    let units: BTreeMap<_, _> = reached
        .into_iter()
        .map(|identity| {
            let unit = units[&identity].clone();
            (identity, unit)
        })
        .collect();
    let side_units = SideUnits {
        roots,
        files: named_rows(
            units
                .values()
                .flat_map(|u| u.annex().sites().map(|s| &s.file)),
            rows,
        )?,
        units,
        dependencies: None,
    };
    let (shared, remote) = (Store::cas(&options.cas)?, remote::for_build(options));
    let (store, key, record, lowered) = lower(&generator, kin, side_units, &shared, remote)?;
    side(&store, key, record, lowered)
}

const MISSING_SIZE_STD: &str =
    "missing LLVM size std product: rebuild the toolchain with std-product";

impl NativeOptions {
    /// Resolve the installed size product before a cached executable can satisfy the request.
    /// Source-only builds construct the std side from their checked units.
    pub fn require_llvm_size_std(&self, image: Option<&crate::CoreImage>) -> io::Result<()> {
        if self.codegen != hirsel_core_ids::CodegenProfile::Size {
            return Ok(());
        }
        let Some(image) = image else {
            return Ok(());
        };
        let root = image.store_root().join(PREBUILT);
        if !root.is_dir() {
            return Err(io::Error::other(MISSING_SIZE_STD));
        }
        let store = Store::cas_artifact(&root)?;
        let kin = Generator::of(self).kin(crate::tool_inputs::llvm_library()?)?;
        installed_record(&store, kin)?.ok_or_else(|| io::Error::other(MISSING_SIZE_STD))?;
        Ok(())
    }
}

fn installed_record(
    store: &Store,
    kin: ContentHash,
) -> io::Result<Option<(ContentHash, StdRecord)>> {
    let Some(key) = store
        .get(prebuilt_name(kin)?)?
        .and_then(|bytes| decode::<ContentHash>(&bytes))
    else {
        return Ok(None);
    };
    Ok(load_record(store, key, kin)?.map(|record| (key, record)))
}

fn prebuilt_side(
    units: &BTreeMap<Identity, Unit>,
    library: Option<&Path>,
    kin: ContentHash,
    rows: &[SourceRow],
    options: &NativeOptions,
) -> Result<Option<StdSide>, NativeStop> {
    prebuilt_side_with(units, library, kin, rows, options, None)
}

pub(super) fn packed_library_side(
    units: &BTreeMap<Identity, Unit>,
    libraries: &[std::path::PathBuf],
    rows: &[SourceRow],
    options: &NativeOptions,
    entered: &[Identity],
) -> Result<Option<StdSide>, NativeStop> {
    #[cfg(any(test, feature = "native-test-fixtures"))]
    if adjacency_laws::std_only() {
        return Ok(None);
    }
    if libraries.is_empty() || options.coverage.is_some() || !options.foreign_grants.is_empty() {
        return Ok(None);
    }
    let kin = Generator::of(options).kin(crate::tool_inputs::llvm_library()?)?;
    for library in libraries {
        if let Some(side) =
            prebuilt_side_with(units, Some(library), kin, rows, options, Some(entered))?
        {
            return Ok(Some(side));
        }
    }
    Ok(None)
}

fn prebuilt_side_with(
    units: &BTreeMap<Identity, Unit>,
    library: Option<&Path>,
    kin: ContentHash,
    rows: &[SourceRow],
    options: &NativeOptions,
    entered: Option<&[Identity]>,
) -> Result<Option<StdSide>, NativeStop> {
    let Some(path) = library
        .map(|root| root.join(PREBUILT))
        .filter(|path| path.is_dir())
    else {
        return Ok(None);
    };
    let store = Store::cas_artifact(&path)?;
    let Some((key, mut record)) = installed_record(&store, kin)? else {
        if options.codegen == hirsel_core_ids::CodegenProfile::Size {
            return Err(NativeStop::Entry(MISSING_SIZE_STD.into()));
        }
        return Ok(None);
    };
    match (entered, &record.dependencies) {
        (Some(entered), Some(dependencies))
            if packed_closure_matches(&record, dependencies, units, entered) => {}
        (None, None) => {}
        _ => return Ok(None),
    }
    let mut matched = 0;
    let mut matched_specialized = 0;
    let specialized_library = |identity: &Identity| {
        self::library(&identity.definition)
            && !(identity.closures.is_empty() && identity.dictionaries.is_empty())
    };
    for (identity, owner) in &record.units {
        let Some(unit) = units.get(identity) else {
            continue;
        };
        #[cfg(not(any(test, feature = "native-test-fixtures")))]
        let candidate = unit.owner()?;
        #[cfg(any(test, feature = "native-test-fixtures"))]
        let candidate = adjacency_laws::observe_owner(identity, unit, *owner)?;
        if candidate != *owner {
            crate::meter::trace::count("std owner mismatch", 1);
            return Ok(None);
        }
        if options
            .coverage
            .as_ref()
            .is_some_and(|scope| scope.contains(&identity.definition.0.package))
        {
            return Ok(None);
        }
        matched += 1;
        matched_specialized += u64::from(specialized_library(identity));
    }
    for (file, digest) in record_files(&record) {
        if crate::source_delta::file_digest(rows, file).is_some_and(|row| row != digest) {
            return Ok(None);
        }
    }
    // A program imports bodies only from modules defining a root in its
    // checked closure. Calls left uninlined resolve to the shipped objects.
    let symbols: BTreeSet<_> = units.keys().map(Identity::symbol).collect();
    // Keep the new fixed partitions out of the optimizer's lending module.
    // Their calls resolve through the same exported symbols as outlined std calls.
    let std_exports = record.dependencies.is_some().then(|| {
        record
            .roots
            .iter()
            .filter(|root| self::library(&root.definition))
            .map(Identity::symbol)
            .collect::<BTreeSet<_>>()
    });
    record.lent = record
        .lent
        .into_iter()
        .zip(&record.exports)
        .filter_map(|(blob, exports)| {
            let lends_std = std_exports
                .as_ref()
                .is_none_or(|std| !exports.is_disjoint(std));
            (lends_std && !exports.is_disjoint(&symbols)).then_some(blob)
        })
        .collect();
    if record.dependencies.is_some() {
        let selected = record.roots.iter().filter(|root| units.contains_key(*root));
        #[cfg(any(test, feature = "native-test-fixtures"))]
        adjacency_laws::packed_roots(selected.clone());
        crate::meter::trace::count(
            "installed packed library roots selected",
            selected.count() as u64,
        );
    }
    crate::meter::trace::count("installed std owners matched", matched);
    crate::meter::trace::count(
        "specialized library owners outside installed std",
        units.keys().filter(|id| specialized_library(id)).count() as u64 - matched_specialized,
    );
    side(&store, key, record, 0).map(Some)
}

/// Any emitted or lent definition selected by the Place must use the exact
/// installed owner of every callee, including private bodies and imports
/// supplied by another partition in this same record.
fn packed_closure_matches(
    record: &StdRecord,
    dependencies: &[Vec<u32>],
    units: &BTreeMap<Identity, Unit>,
    entered: &[Identity],
) -> bool {
    let mut pending = Vec::new();
    for root in record.roots.iter().filter(|root| units.contains_key(*root)) {
        if entered.binary_search(root).is_ok() {
            return false;
        }
        let Ok(at) = record.units.binary_search_by(|(id, _)| id.cmp(root)) else {
            return false;
        };
        pending.push(at);
    }
    if pending.is_empty() {
        return false;
    }
    let mut seen = vec![false; record.units.len()];
    while let Some(at) = pending.pop() {
        if std::mem::replace(&mut seen[at], true) {
            continue;
        }
        let (identity, _) = &record.units[at];
        if !units.contains_key(identity) || entered.binary_search(identity).is_ok() {
            return false;
        }
        pending.extend(dependencies[at].iter().map(|&child| child as usize));
    }
    true
}

pub use stored::PREBUILT;
use stored::prebuilt_name;

pub(crate) trait StdReleaseProduct {
    /// Prepare an installed std for `target`. The caller can drop the checked
    /// image before [`PrebuiltStd::lower`] optimizes and publishes the parts.
    fn prebuilt_std(&self, target: &str) -> Result<PrebuiltStd, NativeStop>;

    fn prebuilt_std_into(
        &self,
        target: &str,
        store: Store,
        roots: Vec<Identity>,
    ) -> Result<PrebuiltStd, NativeStop>;

    fn prebuilt_packed_library(
        &self,
        target: hirsel_core_layout::Target,
        directory: &Path,
    ) -> Result<PrebuiltStd, NativeStop>;
}

impl StdReleaseProduct for CheckProduct {
    fn prebuilt_std(&self, target: &str) -> Result<PrebuiltStd, NativeStop> {
        let image = self
            .image
            .as_ref()
            .ok_or_else(|| NativeStop::Entry("the release std is an image's".into()))?;
        self.prebuilt_std_into(
            target,
            Store::cas_artifact(&image.store_root().join(PREBUILT))?,
            self.fixed_library_roots(|_| true)?,
        )
    }

    fn prebuilt_std_into(
        &self,
        target: &str,
        store: Store,
        roots: Vec<Identity>,
    ) -> Result<PrebuiltStd, NativeStop> {
        let build = hirsel_core_layout::Target::from_triple(target)
            .ok_or_else(|| NativeStop::Entry(format!("`target` names no target {target}")))?;
        let (units, modules) = self.image_side(build, roots, &store, false)?;
        Ok(PrebuiltStd {
            compiler: self.compiler,
            target: target.to_owned(),
            store,
            units,
            modules,
        })
    }

    fn prebuilt_packed_library(
        &self,
        target: hirsel_core_layout::Target,
        directory: &Path,
    ) -> Result<PrebuiltStd, NativeStop> {
        let roots = self.fixed_library_roots(|id| {
            matches!(id.name.as_str(), "core" | "std" | "runner" | "store") && id.version == "1"
        })?;
        let store = Store::cas_artifact(&directory.join(PREBUILT))?;
        let (units, modules) = self.image_side(target, roots, &store, true)?;
        Ok(PrebuiltStd {
            compiler: self.compiler,
            target: target.triple().to_owned(),
            store,
            units,
            modules,
        })
    }
}

/// A library image's release std, prepared to lower and generate for one
/// target.
pub struct PrebuiltStd {
    compiler: hirsel_core_ids::CompilerIdentity,
    target: String,
    store: Store,
    units: SideUnits<StagedStdUnit>,
    modules: Vec<ModuleRoots>,
}

/// The instance limit every release std is walked and lowered under: the
/// side is a function of the std's content, never of the program it serves.
const SIDE_INSTANCE_LIMIT: usize = crate::instance_walk::DEFAULT_INSTANCE_LIMIT;

use stored::{Generator, side_key};

fn side(
    store: &Store,
    key: ContentHash,
    record: StdRecord,
    lowered: u64,
) -> Result<StdSide, NativeStop> {
    let instance = record
        .roots
        .first()
        .cloned()
        .ok_or_else(|| NativeStop::Entry("the release std has no root".into()))?;
    Ok(StdSide {
        key,
        lent: record.lent,
        lowered,
        roots: record.roots.into_iter().collect(),
        summaries: record.summaries.into_iter().collect(),
        points: record.points,
        parts: StdParts {
            key,
            prebuilt: record.prebuilt,
            packed_library: record.dependencies.is_some(),
            instance: Some(instance),
            store: Some(store.clone()),
            exports: record.exports,
            lends: record.lends,
            shared: record.shared,
            parts: record.parts,
        },
    })
}

#[derive(Default)]
pub(crate) struct StdParts {
    key: ContentHash,
    prebuilt: bool,
    packed_library: bool,
    instance: Option<Identity>,
    store: Option<Store>,
    exports: Vec<BTreeSet<String>>,
    lends: Vec<bool>,
    shared: BTreeSet<String>,
    parts: Vec<StdPart>,
}

fn private_names<'a>(
    parts: &'a [StdPart],
    exports: &[BTreeSet<String>],
    lends: &[bool],
    shared: &BTreeSet<String>,
) -> Vec<BTreeSet<&'a [u8]>> {
    let mut names = vec![BTreeSet::new(); exports.len()];
    for part in parts {
        if part.strong
            && !exports[part.module].contains(&part.name)
            && (lends[part.module] || !shared.contains(&part.name))
        {
            names[part.module].insert(part.name.as_bytes());
        }
    }
    names
}

impl StdSide {
    /// The std's objects a link of `program` takes, in part order: each part
    /// defining a symbol `program`'s objects name and do not define, and
    /// each part defining one those parts name, in turn. A unit generated
    /// whole is its one part. The shared cache holds each part's object, or
    /// gets it, generated from the part's bitcode alone, as its program
    /// would have generated it, under the link contract.
    pub(super) fn objects(
        &self,
        program: &[ObjectProduct],
        options: &NativeOptions,
        (scratch, spool): (&Store, &super::object_product::Spool),
    ) -> Result<Vec<ObjectProduct>, NativeStop> {
        let parts = &self.parts;
        let (Some(instance), Some(store)) = (&parts.instance, &parts.store) else {
            return Ok(Vec::new());
        };
        let emit = |message: String| NativeStop::Emit {
            definition: instance.definition.clone(),
            message,
        };
        let by_name: BTreeMap<Vec<u8>, usize> = parts
            .parts
            .iter()
            .enumerate()
            .filter(|(_, part)| !part.name.is_empty())
            .map(|(i, part)| {
                let name = part_final_name(
                    part,
                    &parts.exports[part.module],
                    parts.lends[part.module],
                    &parts.shared,
                );
                (name, i)
            })
            .collect();
        let mut taken = vec![false; parts.parts.len()];
        let mut reach = |names: Vec<Vec<u8>>| -> Result<Vec<usize>, NativeStop> {
            let mut next = Vec::new();
            for name in names {
                match by_name.get(&name) {
                    Some(&i) => {
                        if !std::mem::replace(&mut taken[i], true) {
                            next.push(i);
                        }
                    }
                    None if name.ends_with(STD_NAMESPACE.as_bytes()) => {
                        return Err(emit(format!(
                            "no part of the release std defines {}",
                            String::from_utf8_lossy(&name)
                        )));
                    }
                    None => {}
                }
            }
            Ok(next)
        };
        let mut next = if by_name.is_empty() {
            (0..parts.parts.len()).collect()
        } else {
            let mut named = Vec::new();
            for object in program {
                let bytes = object.link_bytes()?.expect("a verified release object");
                named.extend(
                    hirsel_llvm_lazy::core::undefined_symbols(bytes.as_ref()).map_err(emit)?,
                );
            }
            reach(named)?
        };
        let product = |key, bare: Bare, object: NativeObject| {
            let frame = spool.put(&object.bytes, bare.check)?;
            io::Result::Ok(ObjectProduct::staged(
                (instance.clone(), key),
                store,
                bare,
                frame,
                object
                    .debug
                    .map(|debug| spool.put_debug(debug))
                    .transpose()?,
                false,
            ))
        };
        let mut linked = BTreeMap::new();
        let mut installed_reads = 0;
        let mut private_names = None;
        while !next.is_empty() {
            let mut named = Vec::new();
            let mut missed = Vec::new();
            for i in next {
                let key = part_name(self.key, i)?;
                let object = if parts.prebuilt {
                    read_prebuilt_object(store, key)?
                } else {
                    native_object::load_std(store, key)?
                };
                match object {
                    Some((bare, object, adjacency)) => {
                        installed_reads += u64::from(parts.prebuilt);
                        let referenced = match adjacency {
                            Some(adjacency) => adjacency.referenced,
                            None => {
                                #[cfg(any(test, feature = "native-test-fixtures"))]
                                adjacency_laws::scanned();
                                hirsel_llvm_lazy::core::undefined_symbols(&object.bytes)
                                    .map_err(emit)?
                            }
                        };
                        named.extend(referenced);
                        linked.insert(i, product(key, bare, object)?);
                    }
                    None => missed.push(i),
                }
            }
            if !missed.is_empty() {
                let bitcode_spool = super::object_product::Spool::new(scratch);
                let bitcode = missed
                    .iter()
                    .map(|&i| {
                        let (_, code) =
                            store
                                .get_keyed_blob(code_name(self.key, i)?)?
                                .ok_or_else(|| {
                                    NativeStop::Entry(
                                        "a release std part's bitcode is missing".into(),
                                    )
                                })?;
                        Ok(deferred::Code::stage(&bitcode_spool, &code)?)
                    })
                    .collect::<Result<Vec<_>, NativeStop>>()?;
                let target = hirsel_core_layout::Target::from_triple(&options.target)
                    .expect("supported native target");
                let private_names = private_names.get_or_insert_with(|| {
                    self::private_names(&parts.parts, &parts.exports, &parts.lends, &parts.shared)
                });
                let empty_shared = BTreeSet::new();
                let shared_bytes: BTreeSet<&[u8]> =
                    parts.shared.iter().map(String::as_bytes).collect();
                deferred::generate(
                    options.codegen,
                    bitcode.iter(),
                    scratch.root(),
                    target,
                    &emit,
                    |n, object| {
                        let i = missed[n];
                        let part = &parts.parts[i];
                        let module_shared = if parts.lends[part.module] {
                            &empty_shared
                        } else {
                            &shared_bytes
                        };
                        let (object, adjacency) = finish(
                            bitcode[n].alias,
                            part,
                            object,
                            &parts.exports[part.module],
                            &private_names[part.module],
                            parts.lends[part.module],
                            module_shared,
                        )
                        .map_err(emit)?;
                        let key = part_name(self.key, i)?;
                        let bare = native_object::publish_std(store, key, &object, &adjacency)?;
                        named.extend(adjacency.referenced);
                        linked.insert(i, product(key, bare, object)?);
                        Ok(())
                    },
                )?;
            }
            next = if by_name.is_empty() {
                Vec::new()
            } else {
                reach(named)?
            };
        }
        let products: Vec<_> = linked.into_values().collect();
        #[cfg(any(test, feature = "native-test-fixtures"))]
        adjacency_laws::selected(&products, installed_reads);
        crate::meter::trace::count("installed std object reads", installed_reads);
        if parts.packed_library {
            crate::meter::trace::count("installed packed library object reads", installed_reads);
        }
        Ok(products)
    }

    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub fn codes(&self) -> Vec<Vec<u8>> {
        let parts = &self.parts;
        let store = parts.store.as_ref().expect("a std with parts");
        (0..parts.parts.len())
            .map(|i| {
                let code = store.get_keyed_blob(code_name(self.key, i).unwrap());
                code.unwrap().expect("a part's bitcode").1.to_vec()
            })
            .collect()
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
#[path = "std_release/adjacency_laws.rs"]
pub mod adjacency_laws;

#[cfg(feature = "native-test-fixtures")]
pub(crate) use stored::without_lent;
