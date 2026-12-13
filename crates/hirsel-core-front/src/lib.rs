#[cfg(test)]
hirsel_guard::install!();

mod body;
mod callable;
pub mod codec_decls;
mod columns_check;
mod constructor_fields;
pub use columns_check::{ColumnsArgument, ColumnsCall, ColumnsChecks, columns_message};
mod constants;
mod recursion_decls;
pub use constants::{ConstData, ConstValue, Constant};
mod data_descriptor;
pub use data_descriptor::DataDeclarations;
mod decls;
mod defaults;
mod element;
mod fn_flags;
pub(crate) use fn_flags::*;
mod foreign;
pub use foreign::{AbiParameter, AbiResult, AbiSignature, CallbackLanes};
mod identity;
mod layer;
pub use layer::Declared;
mod layout;
mod library;
pub use library::{Library, Rows};
mod own;
mod test_functions;
mod tripwires;
mod type_limits;
pub use type_limits::{LAYOUT_BYTES, TYPE_DEPTH, TYPE_NODES};
mod types;

pub use body::authority_dependencies;
pub use body::flow::Facts as FlowFacts;
pub use body::key_glue::{GLUE_OPERATIONS, is_glue};
pub use body::pack_export::PackActivation;
pub use body::pack_witness::{PackWitnessError, PackWitnessReason};
pub use body::{
    CoreCheck, Counts, Emitter, GenericTemplate, NamePart, import_instance, materialize,
    materialize_glue,
};
pub use decls::*;
pub use types::*;

use hirsel_core_ids::DefPath;
use hirsel_core_layout::BuildTarget;
use hirsel_core_resolve::{
    DefinitionId, ModuleId, NameIndex, Refusal, Resolution, ResolutionScratch, ResolvedUse, Site,
    Target,
};
use hirsel_core_syntax::{Item, NodeId, Span, Symbol, SyntaxFile};
use std::collections::HashMap;
use std::hash::BuildHasher;

pub struct ModuleInput {
    pub id: ModuleId,
    pub source: hirsel_core_resolve::SourceId,
    pub syntax: std::sync::Arc<SyntaxFile>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ItemRef {
    #[serde(with = "hirsel_core_ids::relocate::file")]
    pub module: u32,
    pub item: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gap {
    pub site: Site,
    pub what: &'static str,
}
impl Gap {
    pub fn new(site: Site, what: &'static str) -> Self {
        Self { site, what }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceRefusal {
    pub site: Site,
    pub message: String,
    pub budget: ResourceBudget,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceBudget {
    pub amount: u128,
    pub limit: u64,
    pub unit: String,
}

impl ResourceBudget {
    pub fn new(amount: u128, limit: u64, unit: impl Into<String>) -> Self {
        Self {
            amount,
            limit,
            unit: unit.into(),
        }
    }
}

pub(crate) fn refusal(rule: &str, primary: Site, message: impl Into<String>) -> Refusal {
    Refusal {
        rule: rule.into(),
        primary,
        causal: vec![],
        declared: None,
        required: None,
        message: message.into(),
        unresolved: None,
        detail: None,
        callee: None,
        comparison: None,
    }
}

pub(crate) struct ItemInfo {
    pub resolution: std::sync::Arc<Resolution>,
    pub uses: std::sync::OnceLock<Vec<u32>>,
}

struct TupleCodecProtocol {
    of: DefPath,
    bytes: TyId,
    output: TyId,
    codec: TyId,
    decoded: TyId,
    written: TyId,
    schema: TyId,
}

pub struct Program<'a> {
    pub schema_limits: hirsel_data::SchemaLimits,
    pub index: &'a NameIndex,
    pub modules: &'a [ModuleInput],
    library_data: Option<&'a dyn DataDeclarations>,
    pub(crate) items: Vec<Vec<ItemInfo>>,
    pub types: Types,
    pub decls: Rows<TypeDecl>,
    pub fns: Rows<FnDecl>,
    pub constants: Rows<Constant>,
    pub constant_parts: Rows<ConstValue>,
    pub(crate) constant_strings: Rows<Vec<u8>>,
    pub(crate) constant_ids: Rows<Option<u32>>,
    branch_base: Option<layer::BranchBase>,
    pub(crate) constant_branches: HashMap<(ItemRef, NodeId), [ConstValue; BuildTarget::ALL.len()]>,
    pub(crate) length_constants:
        HashMap<DefinitionId, Option<Result<ConstValue, constants::LengthWhy>>>,
    by_path: hashbrown::HashTable<Def>,
    pub by_definition: Rows<Option<Def>>,
    pub(crate) core_operations: Rows<Option<u16>>,
    pub(crate) library_paths: Option<std::sync::Arc<hirsel_core_ids::published::Map<DefPath, Def>>>,
    core_never: Option<DefinitionId>,
    pub refusals: Vec<Refusal>,
    pub gaps: Vec<Gap>,
    pub resource_refusals: Vec<ResourceRefusal>,
    pub entry: Option<DefPath>,
    pub(crate) library_modules: usize,
    pub(crate) has_test_functions: bool,
    pub(crate) pending: Vec<decls::Pending>,
    pub(crate) alias_state: Vec<u8>,
    pub(crate) alias_stack: Vec<(DeclId, Option<Site>)>,
    core_declarations: [std::sync::OnceLock<Option<DeclId>>; PRELUDE.len()],
    structural_codecs: std::sync::OnceLock<StructuralCodecs>,
    tuple_codec_protocol: std::sync::OnceLock<Option<TupleCodecProtocol>>,
    ordered_codec_protocol: std::sync::OnceLock<Option<TupleCodecProtocol>>,
    layout_type_names: std::sync::OnceLock<Vec<std::sync::OnceLock<String>>>,
    recipe_layouts: std::sync::Mutex<layout::RecipeLayouts>,
    layout_rows: layout::RowRecipes,
    signature_rows: body::SignatureRecipes,
    flow_holds: std::sync::OnceLock<Vec<std::sync::OnceLock<(u8, ParamSet)>>>,
    closed_type_facts: std::sync::OnceLock<Vec<body::ClosedTypeFacts>>,
    fn_flags: std::sync::OnceLock<Vec<std::sync::atomic::AtomicU32>>,
    foreign_headers: std::sync::OnceLock<foreign::CheckedHeaders>,
}

pub const PRELUDE: [&str; 15] = [
    "String",
    "Result",
    "Capacity",
    "List",
    "Region",
    "Map",
    "Text",
    "Cause",
    "BuildError",
    "Child",
    "FloatError",
    "Bytes",
    "Option",
    "OutOfTime",
    "Arc",
];
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoreHelper {
    ListGrow,
    ListGrowBy,
}
impl CoreHelper {
    pub const fn path(self) -> (&'static str, &'static str) {
        match self {
            Self::ListGrow => ("list", "grow"),
            Self::ListGrowBy => ("list", "grow_by"),
        }
    }
}
pub enum SiblingReads {
    Core(&'static [CoreHelper]),
    Named(&'static str, &'static [&'static str]),
}
impl SiblingReads {
    pub fn paths(&self) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
        let (core, named) = match *self {
            Self::Core(helpers) => (helpers, None),
            Self::Named(module, names) => (&[][..], Some((module, names))),
        };
        core.iter().map(|h| h.path()).chain(
            named
                .into_iter()
                .flat_map(|(module, names)| names.iter().map(move |&name| (module, name))),
        )
    }
}
pub const SIBLING_READS: [(&str, &str, &str, SiblingReads); 8] = {
    use CoreHelper::*;
    use SiblingReads::*;
    [
        ("core", "list", "push", Core(&[ListGrow])),
        (
            "std",
            "codec",
            "of",
            Named("codec", &body::BUILTIN_CODEC_MAKERS),
        ),
        (
            "std",
            "codec",
            "key_of",
            Named("codec", &body::ordered_codec::MAKERS),
        ),
        ("core", "list", "reserve", Core(&[ListGrow, ListGrowBy])),
        ("core", "list", "append", Core(&[ListGrowBy])),
        ("core", "list", "fill", Core(&[ListGrowBy])),
        ("core", "string", "push", Core(&[ListGrowBy])),
        ("core", "string", "reserve", Core(&[ListGrow, ListGrowBy])),
    ]
};
pub const TUPLE_CODEC_READS: [&str; 7] = [
    "take_with",
    "emit_with",
    "emit_key_with",
    "schema_of",
    "take_key_with",
    "schema_key",
    "encode_octets",
];
pub const STRUCTURAL_CODECS: [(&str, &str); 4] = [
    ("List", "of_list"),
    ("Map", "of_map"),
    ("Option", "of_option"),
    ("Result", "of_result"),
];
pub const BYTES_CODEC: &str = "of_bytes";
pub struct StructuralCodecs {
    rows: Vec<(DeclId, u32)>,
    bytes: Option<(DeclId, u32)>,
}
impl StructuralCodecs {
    pub const NONE: Self = Self {
        rows: Vec::new(),
        bytes: None,
    };
    pub fn rows_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn has(&self, d: DeclId) -> bool {
        self.rows.iter().any(|&(x, _)| x == d)
    }
    pub fn maker(&self, types: &impl TyRead, d: DeclId, args: &[TyId]) -> Option<(u32, Vec<TyId>)> {
        if let Some((list, bytes)) = self.bytes
            && d == list
            && let [element] = args
            && matches!(
                types.kind(*element),
                TyKind::Scalar(hirsel_core_layout::Scalar::U8)
            )
        {
            return Some((bytes, vec![]));
        }
        let &(_, maker) = self.rows.iter().find(|&&(x, _)| x == d)?;
        Some((maker, args.to_vec()))
    }
}
fn prelude_path(index: &NameIndex, name: &str) -> Option<DefPath> {
    let package = &index.packages[index.core?.0 as usize];
    Some(DefPath::from(hirsel_core_ids::ItemPath {
        package: hirsel_core_ids::PackageId {
            name: index.symbols.text(package.name).into(),
            version: index.symbols.text(package.version).into(),
        },
        modules: vec!["core".into()],
        name: name.into(),
    }))
}

impl<'a> Program<'a> {
    fn select_constructor(
        &self,
        from: ModuleId,
        name: Symbol,
        module: Option<ModuleId>,
        arity: usize,
        tests: bool,
    ) -> Result<(DeclId, Option<u32>), String> {
        let text = self.index.symbols.text(name);
        let mut best: Option<(_, Vec<(DeclId, Option<u32>, bool)>)> = None;
        let mut elsewhere = None;
        for id in self.index.constructor_candidates(from, name, module, tests) {
            let Some(Def::Type(d)) = self.by_definition[id.0 as usize] else {
                continue;
            };
            let decl = &self.decls[d.index()];
            let (case, payloads) = match &decl.body {
                DeclBody::Record(fields) => (None, fields.len()),
                DeclBody::Variant(cases) => {
                    let Some(i) = cases.iter().position(|c| c.name == text) else {
                        continue;
                    };
                    (Some(i as u32), cases[i].fields.len())
                }
                DeclBody::Alias(_) => continue,
            };
            let outside = decl.site.module != from;
            if module.is_none() && outside && (decl.opaque || !self.index.is_prelude(id)) {
                if case.is_some() && !decl.opaque {
                    elsewhere.get_or_insert(d);
                }
                continue;
            }
            let rank = (module.is_none() && outside, case.is_some());
            let found = (d, case, payloads == arity);
            match &mut best {
                Some((first, same)) if *first == rank => {
                    if same.iter().all(|other| other.0 != d) {
                        same.push(found);
                    }
                }
                Some((first, _)) if *first < rank => {}
                _ => best = Some((rank, vec![found])),
            }
        }
        if let Some((_, same)) = best {
            if let [(d, case, _)] = same[..] {
                return Ok((d, case));
            }
            let mut fitting = same.iter().filter(|found| found.2);
            if let (Some(&(d, case, _)), None) = (fitting.next(), fitting.next()) {
                return Ok((d, case));
            }
            return Err(format!(
                "two visible types declare the variant `{text}` at the same level"
            ));
        }
        if let Some(d) = elsewhere {
            let spelling = self.qualified_type_name(from, d);
            return Err(format!(
                "variant `{text}` is outside the current module and prelude. Use `{spelling}` as its expected type"
            ));
        }
        Err(format!("no visible type declares `{text}`"))
    }

    fn qualified_type_name(&self, from: ModuleId, d: DeclId) -> String {
        let decl = &self.decls[d.index()];
        let path = &decl.path.0;
        let head = self.index.package_head(from, decl.site.module);
        let mut modules: &[String] = &path.modules;
        if head.is_some() {
            let package = self.index.module_package(decl.site.module);
            let short = self
                .index
                .symbols
                .text(self.index.packages[package.0 as usize].short);
            if modules.first().is_some_and(|module| module == short) {
                modules = &modules[1..];
            }
        }
        head.into_iter()
            .chain(modules.iter().map(String::as_str))
            .chain(std::iter::once(path.name.as_str()))
            .collect::<Vec<_>>()
            .join(".")
    }

    fn resource_constructor(
        &self,
        from: ModuleId,
        name: Symbol,
        tests: bool,
    ) -> Option<(DeclId, &[FieldDecl])> {
        self.index
            .constructor_candidates(from, name, None, tests)
            .find_map(|id| {
                let Some(Def::Type(d)) = self.by_definition[id.0 as usize] else {
                    return None;
                };
                let decl = &self.decls[d.index()];
                match &decl.body {
                    DeclBody::Record(fields) if decl.repr == Repr::Resource => {
                        Some((d, fields.as_slice()))
                    }
                    _ => None,
                }
            })
    }

    pub(crate) fn core_decl(&self, name: &str) -> Option<DeclId> {
        let slot = match name {
            "String" => 0,
            "Result" => 1,
            "Capacity" => 2,
            "List" => 3,
            "Region" => 4,
            "Map" => 5,
            "Text" => 6,
            "Cause" => 7,
            "BuildError" => 8,
            "Child" => 9,
            "FloatError" => 10,
            "Bytes" => 11,
            "Option" => 12,
            "OutOfTime" => 13,
            "Arc" => 14,
            _ => panic!("`{name}` is not a core prelude type"),
        };
        debug_assert_eq!(PRELUDE[slot], name);
        *self.core_declarations[slot].get_or_init(|| self.core_decl_uncached(name))
    }
    pub(crate) fn core_helper(&self, helper: CoreHelper) -> Option<usize> {
        let (module, name) = helper.path();
        self.core_function(module, name)
    }
    pub(crate) fn core_function(&self, module: &str, name: &str) -> Option<usize> {
        let key = self.index.core?;
        let package = &self.index.packages[key.0 as usize];
        let path = DefPath::from(hirsel_core_ids::ItemPath {
            package: hirsel_core_ids::PackageId {
                name: self.index.symbols.text(package.name).into(),
                version: self.index.symbols.text(package.version).into(),
            },
            modules: vec![module.into()],
            name: name.into(),
        });
        match self.def(&path)? {
            Def::Fn(f) => Some(f as usize),
            Def::Type(_) => None,
        }
    }
    pub(crate) fn structural_codecs(&self) -> &StructuralCodecs {
        self.structural_codecs.get_or_init(|| {
            let Some(package) = self
                .index
                .packages
                .iter()
                .find(|p| self.index.symbols.text(p.name) == "std")
            else {
                return StructuralCodecs::NONE;
            };
            let package = hirsel_core_ids::PackageId {
                name: "std".into(),
                version: self.index.symbols.text(package.version).into(),
            };
            let maker = |name: &str| {
                let path = DefPath::from(hirsel_core_ids::ItemPath {
                    package: package.clone(),
                    modules: vec!["codec".into()],
                    name: name.into(),
                });
                Some(self.function_id(&path)? as u32)
            };
            StructuralCodecs {
                rows: STRUCTURAL_CODECS
                    .into_iter()
                    .filter_map(|(ty, name)| Some((self.core_decl(ty)?, maker(name)?)))
                    .collect(),
                bytes: self.core_decl("List").zip(maker(BYTES_CODEC)),
            }
        })
    }
    fn core_decl_uncached(&self, name: &str) -> Option<DeclId> {
        let path = prelude_path(self.index, name)?;
        match self.def(&path)? {
            Def::Type(d) => Some(d),
            Def::Fn(_) => None,
        }
    }
    pub(crate) fn def_path(&self, def: Def) -> &DefPath {
        def_path(&self.decls, &self.fns, def)
    }
    pub(crate) fn def(&self, path: &DefPath) -> Option<Def> {
        let hash = rustc_hash::FxBuildHasher.hash_one(path);
        self.by_path
            .find(hash, |&d| self.def_path(d) == path)
            .copied()
            .or_else(|| self.library_paths.as_ref()?.get(path).copied())
    }
    pub(crate) fn add_path(&mut self, def: Def) {
        let (decls, fns) = (&self.decls, &self.fns);
        let path = def_path(decls, fns, def);
        let hash = rustc_hash::FxBuildHasher.hash_one(path);
        if let hashbrown::hash_table::Entry::Vacant(entry) = self.by_path.entry(
            hash,
            |&d| def_path(decls, fns, d) == path,
            |&d| rustc_hash::FxBuildHasher.hash_one(def_path(decls, fns, d)),
        ) {
            entry.insert(def);
        }
    }
    pub(crate) fn own_paths(&self) -> impl Iterator<Item = (&DefPath, Def)> {
        self.by_path.iter().map(|&d| (self.def_path(d), d))
    }

    pub fn declare(index: &'a NameIndex, modules: &'a [ModuleInput]) -> Self {
        let mut resolution_scratch = ResolutionScratch::default();
        let resolutions = modules
            .iter()
            .map(|m| {
                m.syntax
                    .items()
                    .enumerate()
                    .map(|(i, item)| {
                        std::sync::Arc::new(
                            resolution_scratch
                                .resolve_external(index, m.id, m.source, i as u32, item),
                        )
                    })
                    .collect()
            })
            .collect();
        Self::declare_resolved(index, modules, resolutions)
    }

    pub fn declare_resolved(
        index: &'a NameIndex,
        modules: &'a [ModuleInput],
        resolutions: Vec<Vec<std::sync::Arc<Resolution>>>,
    ) -> Self {
        Self::declare_with_library(index, modules, resolutions, None)
    }

    pub fn declare_with_library(
        index: &'a NameIndex,
        modules: &'a [ModuleInput],
        resolutions: Vec<Vec<std::sync::Arc<Resolution>>>,
        library: Option<(&Library, &'a dyn DataDeclarations)>,
    ) -> Self {
        Self::declare_cached_branches(index, modules, resolutions, library, None, true)
    }

    pub fn declare_cached(
        index: &'a NameIndex,
        modules: &'a [ModuleInput],
        resolutions: Vec<Vec<std::sync::Arc<Resolution>>>,
        library: Option<(&Library, &'a dyn DataDeclarations)>,
        cache: Option<(
            &mut SignatureCache,
            hirsel_core_ids::ContentHash,
            &[hirsel_core_ids::ContentHash],
        )>,
    ) -> Self {
        let all_branches = cache.is_none();
        Self::declare_cached_branches(index, modules, resolutions, library, cache, all_branches)
    }

    pub fn declare_cached_branches(
        index: &'a NameIndex,
        modules: &'a [ModuleInput],
        resolutions: Vec<Vec<std::sync::Arc<Resolution>>>,
        library: Option<(&Library, &'a dyn DataDeclarations)>,
        cache: Option<(
            &mut SignatureCache,
            hirsel_core_ids::ContentHash,
            &[hirsel_core_ids::ContentHash],
        )>,
        all_branches: bool,
    ) -> Self {
        crate::cost_scope!("phase", "declaration summaries");
        let mut cache = cache;
        let restored = cache
            .as_ref()
            .filter(|_| index.diagnostics.is_empty())
            .and_then(|(cache, context, _)| {
                let (_, data) = cache.data.as_ref().filter(|(key, _)| key == context)?;
                let mut program = Self::open(index, modules, resolutions.clone(), library);
                program.restore_data(data.clone())?;
                Some(program)
            });
        let (mut p, within_limits) = if let Some(program) = restored {
            (program, true)
        } else {
            let mut p = Self::open(index, modules, resolutions, library);
            p.register(false);
            p.lower_data_headers();
            p.check_foreign_signatures();
            p.check_recursive_instances();
            p.register_constants();
            let within_limits = !p.type_expansion_limits();
            if within_limits {
                p.summarize_data();
                let pending = p.pending.len();
                p.evaluate_constants();
                p.pending.truncate(pending);
            }
            if let Some((cache, context, _)) = cache.as_mut() {
                cache.data = (within_limits && index.diagnostics.is_empty())
                    .then(|| p.data_layer())
                    .flatten()
                    .map(|data| (*context, data));
            }
            (p, within_limits)
        };
        let first = p.fns.len();
        p.register(true);
        p.lower_headers(first, cache);
        p.bind_codec_makers();
        p.compute_key_of_uses();
        if within_limits {
            p.validate_headers();
            p.prepare_constant_branches(all_branches);
            test_functions::check(&mut p);
        }

        for f in p.fns.base_len()..p.fns.len() {
            let module_id = p.modules[p.fns[f].at.module as usize].id;
            let toolchain =
                p.index.packages[p.index.module_package(module_id).0 as usize].toolchain;
            p.core_operations
                .push(body::core_ops::binding(&p.fns[f], toolchain));
        }
        p
    }

    fn open(
        index: &'a NameIndex,
        modules: &'a [ModuleInput],
        resolutions: Vec<Vec<std::sync::Arc<Resolution>>>,
        library: Option<(&Library, &'a dyn DataDeclarations)>,
    ) -> Self {
        let (library, library_data) = library.unzip();
        let mut refusals = index.diagnostics.clone();
        let items = resolutions
            .into_iter()
            .map(|rows| {
                rows.into_iter()
                    .map(|resolution| {
                        refusals.extend(resolution.diagnostics.iter().cloned());
                        ItemInfo {
                            resolution,
                            uses: std::sync::OnceLock::new(),
                        }
                    })
                    .collect()
            })
            .collect();
        Program {
            schema_limits: Default::default(),
            index,
            modules,
            library_data,
            items,
            types: library.map_or_else(Types::new, |l| {
                Types::overlay(std::sync::Arc::clone(&l.types))
            }),
            decls: library.map_or_else(Rows::default, |l| {
                Rows::overlay(std::sync::Arc::clone(&l.decls))
            }),
            fns: library.map_or_else(Rows::default, |l| {
                Rows::overlay(std::sync::Arc::clone(&l.fns))
            }),
            constants: library.map_or_else(Rows::default, |l| {
                Rows::overlay(std::sync::Arc::clone(&l.constants))
            }),
            constant_parts: library.map_or_else(Rows::default, |l| {
                Rows::overlay(std::sync::Arc::clone(&l.constant_parts))
            }),
            constant_strings: library.map_or_else(Rows::default, |l| {
                Rows::overlay(std::sync::Arc::clone(&l.constant_strings))
            }),
            constant_ids: {
                let mut ids = library.map_or_else(Rows::default, |l| {
                    Rows::overlay(std::sync::Arc::clone(&l.constant_ids))
                });
                ids.resize(index.definitions.len(), None);
                ids
            },
            branch_base: None,
            constant_branches: HashMap::new(),
            length_constants: HashMap::new(),
            by_path: hashbrown::HashTable::new(),
            library_paths: library.map(|l| std::sync::Arc::new(l.paths.clone())),
            core_never: index
                .symbols
                .find("Never")
                .zip(
                    index
                        .symbols
                        .find("core")
                        .and_then(|name| index.core_module(name)),
                )
                .and_then(|(name, module)| index.definition(module, name)),
            by_definition: {
                let mut rows = library.map_or_else(Rows::default, |l| {
                    Rows::overlay(std::sync::Arc::clone(&l.definitions))
                });
                rows.resize(index.definitions.len(), None);
                rows
            },
            core_operations: library.map_or_else(Rows::default, |l| {
                Rows::overlay(std::sync::Arc::clone(&l.core_operations))
            }),
            refusals,
            gaps: vec![],
            resource_refusals: vec![],
            entry: None,
            library_modules: 0,
            has_test_functions: library.is_some_and(|l| l.has_test_functions),
            pending: vec![],
            alias_state: vec![],
            alias_stack: vec![],
            core_declarations: std::array::from_fn(|_| std::sync::OnceLock::new()),
            structural_codecs: std::sync::OnceLock::new(),
            tuple_codec_protocol: std::sync::OnceLock::new(),
            ordered_codec_protocol: std::sync::OnceLock::new(),
            layout_type_names: std::sync::OnceLock::new(),
            recipe_layouts: Default::default(),
            layout_rows: Default::default(),
            signature_rows: Default::default(),
            flow_holds: std::sync::OnceLock::new(),
            closed_type_facts: std::sync::OnceLock::new(),
            fn_flags: std::sync::OnceLock::new(),
            foreign_headers: std::sync::OnceLock::new(),
        }
    }

    pub(crate) fn item(&self, at: ItemRef) -> Item<'a> {
        let modules: &'a [ModuleInput] = self.modules;
        modules[at.module as usize].syntax.item(at.item as usize)
    }
    pub(crate) fn site(&self, at: ItemRef, n: NodeId) -> Site {
        self.site_span(at, self.item(at).tree.node(n).origin.span)
    }
    pub(crate) fn site_span(&self, at: ItemRef, span: Span) -> Site {
        Site {
            module: self.modules[at.module as usize].id,
            source: Some(self.modules[at.module as usize].source),
            item: at.item,
            span,
        }
    }
    pub(crate) fn target(&self, at: ItemRef, n: NodeId) -> Option<&Target> {
        Some(&self.resolved(at, n)?.target)
    }
    pub(crate) fn prepare_item_uses(&self, at: ItemRef) {
        let info = &self.items[at.module as usize][at.item as usize];
        info.uses.get_or_init(|| {
            let range = &self.item(at).range.nodes;
            let mut uses = vec![u32::MAX; (range.end - range.start) as usize];
            for (k, u) in info.resolution.names.iter().enumerate() {
                uses[(u.node.0 - range.start) as usize] = k as u32;
            }
            uses
        });
    }
    #[inline]
    pub(crate) fn resolved(&self, at: ItemRef, n: NodeId) -> Option<&ResolvedUse> {
        let info = &self.items[at.module as usize][at.item as usize];
        if let Some(uses) = info.uses.get() {
            let range = &self.item(at).range.nodes;
            let k = *uses.get((n.0 - range.start) as usize)?;
            return (k != u32::MAX).then(|| &info.resolution.names[k as usize]);
        }
        info.resolution.names.iter().find(|u| u.node == n)
    }

    pub(crate) fn is_core_never(&self, id: DefinitionId) -> bool {
        self.core_never == Some(id)
    }
    pub fn decl(&self, path: &DefPath) -> Option<&TypeDecl> {
        match self.def(path)? {
            Def::Type(d) => Some(&self.decls[d.index()]),
            Def::Fn(_) => None,
        }
    }
    pub fn function_id(&self, path: &DefPath) -> Option<usize> {
        match self.def(path)? {
            Def::Fn(f) => Some(f as usize),
            Def::Type(_) => None,
        }
    }
    pub fn function(&self, path: &DefPath) -> Option<&FnDecl> {
        match self.def(path)? {
            Def::Fn(f) => Some(&self.fns[f as usize]),
            Def::Type(_) => None,
        }
    }
    pub fn kind(&self, ty: TyId) -> Kind {
        decls::kind(&self.decls, &self.types, ty, &[])
    }
}

fn def_path<'r>(decls: &'r Rows<TypeDecl>, fns: &'r Rows<FnDecl>, def: Def) -> &'r DefPath {
    match def {
        Def::Type(d) => &decls[d.index()].path,
        Def::Fn(f) => &fns[f as usize].path,
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_keyword_names;
#[cfg(test)]
mod tests_match_switch;
#[cfg(test)]
mod tests_pattern_loans;
#[cfg(test)]
mod tests_remade_join;

pub use hirsel_core_ids::cost_scope;
