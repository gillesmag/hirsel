//! Compile explicit source and signature snapshots into published products.
#[macro_use]
mod prints;
pub mod checked;
pub use checked::Driver;
pub use hirsel_core_ids::module_build::ExportSelection;
/// Dev Cranelift allocator totals of this process (`hirsel-build-work`).
pub use hirsel_cranelift::core::allocator_counts as cranelift_allocator_counts;
pub mod code_admission;
pub mod code_store;
#[cfg(any(test, feature = "native-test-fixtures"))]
#[path = "../tests/support/mod.rs"]
pub mod test_fixtures;
use checked::{Checked, RejectedCheck};
pub mod diagnostics;
mod entry_show;
pub mod exec_launch;
pub mod foreign_archive;
pub mod foreign_header;
pub mod image;
mod image_index;
mod image_unit;
pub mod installation;
#[cfg(test)]
use hirsel_test_platform::loopback;
pub mod product;
mod resident_link;
#[cfg(test)]
mod secret_prompt_fixture;
pub mod store_retain;
#[cfg(test)]
mod terminal_fixture;
pub use product::PackageProduct;
mod callable_variants;
#[cfg(test)]
mod carried_law;
mod check_index;
mod check_request;
mod columns_check;
pub use check_request::CheckRequest;
mod comptime;
pub mod executable;
mod flow;
pub mod host;
mod instance_walk;
mod instances;
pub mod native;
pub mod native_debug;
pub mod native_entry;
mod native_facts;
mod native_object;
pub mod native_sources;
pub mod parse_cache;
mod prebuild;
mod unsupported_reach;
pub mod validation;
pub use prebuild::Prebuilt;
mod core_inventory;
mod layers;
pub mod reach;
pub mod reachability;
pub mod request_record;
pub mod test_eval;
pub mod test_inputs;
mod tool_inputs;
pub use core_inventory::{allowlist, core_declarations, core_inventory};
pub use hirsel_core_layout::OutputKind;
pub use native::recipe_build::{AssemblyRecord, Publication};
pub use native::{
    Backend, BuildProduct, Link, NativeOptions, NativeStop, ObjectProduct, ReplayPlan,
};
pub use reach::ReachCounters;
pub use reachability::{GapStop, Reachable, default_target};
pub mod meter;
pub use diagnostics::{
    Applicability, AvailableMember, Diagnostic, DiagnosticCause, Edit, Fix, Incomplete,
    IncompleteDiagnostic, ResourceDiagnostic, ResourceRefusal, SourceFiles, SourceSite,
    line_column,
};
pub use image::{CoreImage, LibraryInput};
pub use instances::{InstanceStop, Units, collect_instances};
mod reuse;
mod source_delta;
pub mod store;
use hirsel_core_front::{CoreCheck, DataDeclarations, Emitter, ModuleInput, Program};
use hirsel_core_ids::{ContentHash, DefPath, PackageId, encoding};
use hirsel_core_ir::Module;
use hirsel_core_resolve::{
    CorpusManifest, Definition, DefinitionId, ModuleId, ModulePath, NameIndex, PackageManifest,
    Refusal, Resolution, ResolutionScratch, Site, SourceId,
};
use hirsel_core_syntax::{Symbols, SyntaxFile};
pub use meter::{Measurements, Meter, Stage};
use reuse::Keys;
pub use reuse::{DefinitionKey, Header};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::{io, path::Path, path::PathBuf, sync::Arc};
pub use store::Store;
pub use tool_inputs::link_driver;
#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod closure_laws;
#[cfg(test)]
mod tests;
pub fn package(name: &str) -> PackageId {
    PackageId::v1(name)
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileProduct {
    pub(crate) test_source: bool,
    pub module: ModuleId,
    /// This file's occurrence in the index: sites in it name it.
    pub file: SourceId,
    /// Its path relative to the request's manifest, when it has one.
    pub name: Option<String>,
    pub(crate) logical: String,
    pub source: ContentHash,
    pub syntax: Arc<SyntaxFile>,
    type_bindings: BTreeMap<hirsel_core_syntax::NodeId, hirsel_core_resolve::Target>,
    pub names: Vec<Definition>,
}
pub use body::DefinitionProduct;
mod body;
mod body_pool;
pub mod compute;
mod placement;
mod program_exports;
pub use program_exports::PackExportDecl;
use program_exports::{ProgramExport, ProgramExportRole};
#[derive(Clone)]
pub struct CheckProduct {
    pub compiler: hirsel_core_ids::CompilerIdentity,
    authority: reachability::authority::Facts,
    authority_cards: reachability::authority::Cards,
    authority_refusal: Option<String>,
    pub index: Arc<NameIndex>,
    pub files: Vec<Arc<FileProduct>>,
    unparsed_sources: Vec<(SourceId, bytes::Bytes)>,
    diagnostic_paths: diagnostics::DiagnosticPaths,
    diagnostic_files: BTreeMap<SourceId, PathBuf>,
    pub definitions: BTreeMap<DefPath, Arc<DefinitionProduct>>,
    columns_refused: BTreeMap<DefPath, String>,
    pub diagnostics: Vec<Refusal>,
    pub incomplete: Vec<Incomplete>,
    pub resources: Vec<ResourceRefusal>,
    pub bytes: usize,
    /// Definition paths whose body products were recomputed by this request.
    pub rechecked: Vec<DefPath>,
    pub root: ContentHash,
    pub snapshot: ContentHash,
    pub(crate) environment: ContentHash,
    pub(crate) foreign_inputs:
        BTreeMap<PackageId, BTreeMap<Vec<String>, hirsel_core_resolve::ForeignModuleCapture>>,
    pub(crate) foreign_headers: BTreeMap<DefPath, (DefPath, String)>,
    pub image: Option<Arc<CoreImage>>,
    prepared_image: Option<ContentHash>,
    pub(crate) library: Option<Arc<hirsel_core_front::Library>>,
    native_entry: Option<native::EntryBinding>,
    test_entries: BTreeMap<DefPath, Result<native::EntryDecl, String>>,
    /// Every tripwire of the checked program's own functions, lowered or not
    /// (`hirsel_core_front::Program::tripwires`).
    pub tripwires: Arc<hirsel_core_ir::law::Tripwires>,
    /// Closed `pub fn` and entry PACK-14/15 exports captured during check.
    pub pack_exports: BTreeMap<ExportSelection, PackExportDecl>,
    serving_selection: Option<crate::program_exports::PlaceSelection>,
    pack_schema: Option<(hirsel_core_materialize::Child, Vec<u8>)>,
    export_declarations: BTreeMap<DefPath, hirsel_core_ir::normal::ExportDeclaration>,
    pub(crate) program_exports: Option<BTreeMap<String, ProgramExport>>,
    headers: Arc<reuse::Headers>,
    /// Each computed constant's evaluation, by path and target (LANG-20).
    constant_values: Arc<comptime::Values>,
    /// HCFG-VALIDATE-1: each own validation hook's artifact identity and source map.
    pub validation: Vec<validation::Artifact>,
    shared: Arc<instances::Shared>,
}
/// An item in one source file: the file's occurrence and the item's ordinal
/// in it. A site's anchor key; two files of one module never share one.
pub(crate) type ItemAt = (SourceId, u32);
pub(crate) fn item_at(site: &Site) -> Option<ItemAt> {
    site.source.map(|source| (source, site.item))
}
/// Point `site` at the item `anchor` (module, file, ordinal) names.
pub(crate) fn bind(site: &mut Site, anchor: (ModuleId, SourceId, u32)) {
    site.module = anchor.0;
    site.source = Some(anchor.1);
    site.item = anchor.2;
}
/// The module and file of a canonical record site: its item is an index into
/// the record's anchor list, so a record does not depend on module or file
/// numbering or item order at the time it was checked.
const ANCHORED_MODULE: ModuleId = ModuleId(u32::MAX);
const ANCHORED: SourceId = SourceId(u32::MAX);

impl Driver {
    fn check_inner<const MEASURE: bool>(
        &mut self,
        mut request: CheckRequest,
        meter: &mut Meter,
        record: Option<&request_record::Request>,
        report_authority: bool,
        pack: &[ExportSelection],
        mut compute: Option<&mut compute::Selection<'_>>,
        reuse: checked::CheckReuse<'_, '_>,
    ) -> io::Result<Checked> {
        use checked::CheckReuse;
        let (mut editor, mut dev) = match reuse {
            CheckReuse::Ordinary => (None, None),
            CheckReuse::Editor(cache, check) => (Some((cache, check)), None),
            CheckReuse::Dev(build, key) => (None, Some((build, key))),
        };
        let trace_work = meter.trace_build;
        request.inputs.normalise(request.manifest.as_deref());
        #[cfg(test)]
        {
            self.layers.shape = None;
            self.layers.tables.clear();
        }
        let (sources, bytes_total) = checked::capture(&request, meter)?;
        let compiler = self.compiler.0;
        meter.finish("load/compiler identity");
        let image = request.library.image();
        let prepared_image = self.take_prepared_library(image.as_deref());
        let image_directory = image.as_ref().map(|i| i.directory()).transpose()?;

        let resolution_inputs =
            checked::resolution_inputs(&request.inputs, image_directory.as_deref())?;
        let environment = reuse::environment(&resolution_inputs, compiler, self.schema_limits)?;
        let produce = request.library.produces();
        let reachable_only = matches!(request.library, LibraryInput::ReachableImage(_));
        let program_exports = program_exports::declared(&request);
        let parts = encode(&(
            environment,
            image.as_ref().map(|i| i.identity),
            prepared_image,
            produce,
            reachable_only,
            &request.entry,
            &program_exports,
        ))?;
        let snapshot = checked::snapshot(&parts, &sources, |s| s.3)?;
        // Dev's Unchanged key reads each source's tokens and their positions.
        if let Some((build, Some(key))) = &mut dev
            && let layout = checked::snapshot(&parts, &sources, |s| {
                dev_build::source_layout(s.1, &s.2, s.3)
            })?
            && build.matches_active(key, layout, &resolution_inputs)?
        {
            return Ok(Checked::Unchanged);
        }
        let store = self.check_store(&request.store)?;
        meter.finish("load/request identity and store");
        let record = record.map(|record| (record, record.key(snapshot)));
        if let Some((record, key)) = record {
            let names = || {
                sources
                    .iter()
                    .map(|s| request_record::file_name(s.4.as_deref(), &s.0))
                    .collect()
            };
            match request_record::lookup(key, record, names)? {
                Ok(hit)
                    if reachability::authority::enforce(
                        &hit.value.authority,
                        &resolution_inputs,
                    )? =>
                {
                    if trace_work && dev.is_some() {
                        // The exact record bypassed both parsing and the dev parse cache.
                        meter::trace::parse_work(0, 0, 0);
                    }
                    meter.finish("request record/hit");
                    return Ok(Checked::Hit(hit));
                }
                Ok(_) => meter.finish("request record/miss: package authority"),
                Err(miss) => meter.finish(miss.stage()),
            }
        }
        if dev.is_some() && working_sets::retaining() {
            // Exact request hits do not advance the age of the last checked work.
            working_sets::sets().begin(working_sets::Input::Dev);
        }
        let prior = check_index::ProgramIndex::open(&store)?;
        let mut publication = check_index::Publication::new();
        meter.finish("load/program index");
        meter.finish("package index demand");
        let mut symbols = image_directory
            .as_ref()
            .map_or_else(Symbols::default, |i| i.index.symbols.as_ref().clone());
        let base_symbols = symbols.len();
        for p in &request.inputs.packages {
            p.intern(&mut symbols);
        }
        let resident_parse = working_sets::serving() && editor.is_none() && dev.is_none();
        let revision = dev
            .as_ref()
            .map(|(build, _)| build.session.parse.revision());
        let parse = meter::trace::span("parse");
        let mut parse_keys = Vec::new();
        let mut parsed_files = Vec::new();
        let mut modules = Vec::with_capacity(sources.len());
        let mut syntax_diagnostics = vec![];
        let mut syntax_resources = vec![];
        let has_std = resolution_inputs.has_std();
        for (file, (path, mode, bytes, hash, ..)) in sources.iter().enumerate() {
            let derive = hirsel_core_resolve::codec_derive(&path.package, &path.modules, has_std);
            let (output, parsed) = if let Some((cache, check)) = &mut editor {
                check.parse(cache, &mut symbols, *hash, bytes, *mode, derive.as_ref())?
            } else if let Some((build, _)) = &mut dev {
                parse_keys.push(parse_cache::key(*hash, *mode, derive.as_ref())?);
                build
                    .session
                    .parse
                    .parse(&mut symbols, *hash, bytes, *mode, derive.as_ref())?
            } else if resident_parse {
                let (key, output, parsed) =
                    working_sets::parse_file(&mut symbols, *hash, bytes, *mode, derive.as_ref())?;
                parse_keys.push(key);
                (output, parsed)
            } else {
                (
                    hirsel_core_resolve::parse_module(bytes, *mode, &mut symbols, derive.as_ref())
                        .into(),
                    true,
                )
            };
            if (MEASURE || trace_work) && parsed {
                parsed_files.push((file, bytes.len()));
            }
            syntax_diagnostics.extend(output.diagnostics.into_iter().map(|d| (file, d)));
            if let Some(r) = output.resource_refusal {
                syntax_resources.push((file, r.site(), format!("parser resource refusal: {r}")));
            }
            modules.push(output.syntax);
        }
        if let (Some(start), Some((build, _))) = (revision, &mut dev) {
            build.session.parse.finish_revision(start);
        }
        meter.finish_parse::<MEASURE>(trace_work, sources.len(), &parsed_files, &modules);
        drop(parse);
        let _check = meter::trace::span("check");
        // Resolutions contain session-wide symbol IDs. Bind their cache to the
        // final interner, independently of the file-local parse identities.
        let symbol_assignment = (resident_parse || dev.is_some())
            .then(|| {
                native::key(
                    "hirsel.resident-symbols.v2",
                    &(
                        image.as_ref().map(|i| i.identity),
                        (base_symbols..symbols.len())
                            .map(|i| symbols.text(hirsel_core_syntax::Symbol(i as u32)))
                            .collect::<Vec<_>>(),
                    ),
                )
            })
            .transpose()?;
        let symbols = Arc::new(symbols);
        let mut index = image_directory.as_ref().map_or_else(
            || NameIndex::new(Arc::clone(&symbols)),
            |i| i.index.as_ref().clone(),
        );
        index.symbols = symbols;
        // Both traversals follow the request's package and source order.
        // Manifests retained from the image have no sources in this request.
        let module_ids = index.add_manifests(&resolution_inputs.packages)?;
        let modules: Vec<_> = modules
            .into_iter()
            .zip(module_ids)
            .map(|(syntax, id)| ModuleInput {
                id,
                source: index.add_source(),
                syntax,
            })
            .collect();
        for m in &modules {
            for (i, item) in m.syntax.items().enumerate() {
                index.index_item(m.id, m.source, i as u32, item);
            }
        }
        if let Some(core) = index
            .symbols
            .find(&request.inputs.core.name)
            .zip(index.symbols.find(&request.inputs.core.version))
            .and_then(|(n, v)| index.package(n, v))
        {
            index.configure_core(core);
        }
        let index = Arc::new(index);
        let mut result = CheckProduct::empty(self.compiler, Arc::clone(&index));
        if self.diagnostic_paths.absolute() {
            result.diagnostic_paths = self.diagnostic_paths.clone();
            result.diagnostic_files = request
                .inputs
                .packages
                .iter()
                .flat_map(|package| &package.sources)
                .zip(&modules)
                .filter_map(|(input, module)| Some((module.source, input.disk_path()?.to_owned())))
                .collect();
        }
        result.bytes = bytes_total;
        result.image = image.clone();
        result.prepared_image = prepared_image;
        if let Some(directory) = &image_directory {
            result
                .diagnostics
                .extend(directory.diagnostics.iter().cloned());
            result
                .incomplete
                .extend(directory.incomplete.iter().cloned());
            result.resources.extend(directory.resources.iter().cloned());
        }
        result.snapshot = snapshot;
        result.environment = environment;
        result.foreign_inputs = request
            .inputs
            .packages
            .iter()
            .filter_map(|package| {
                let namespace = package.namespace.as_ref()?;
                (!namespace.foreign_inputs.is_empty())
                    .then(|| (package.package.clone(), namespace.foreign_inputs.clone()))
            })
            .collect();
        // Modules are the sources in order, one file each.
        for (file, d) in syntax_diagnostics {
            let m = &modules[file];
            result.diagnostics.push(Refusal::syntax(m.id, m.source, &d));
        }
        for (file, span, message) in syntax_resources {
            result.resources.push(ResourceRefusal {
                primary: Site {
                    module: modules[file].id,
                    source: Some(modules[file].source),
                    item: u32::MAX,
                    span,
                },
                message,
            });
        }
        meter.finish("index");
        // The gate (OPTION-L L2): the shape reads the environment and every
        // item header, never a resolution, so it is decided before resolve.
        // The store selects this shape's record of declared tables, or not.
        let shape = reuse::Shape::new(
            &index,
            &modules,
            environment,
            dev.as_mut()
                .map(|(build, _)| (&mut build.session.headers, parse_keys.as_slice())),
        )?;
        let request_shape = encode(&(
            &request.entry,
            image.as_ref().map(|i| i.identity),
            produce,
            reachable_only,
            sources.iter().map(|s| s.1).collect::<Vec<_>>(),
        ))?;
        let signatures_context = shape.signatures_context.map(|key| {
            ContentHash::of_parts(
                "hirsel.dev-signature-request.v1",
                [&key.0[..], &request_shape[..]],
            )
        });
        publication.shape = shape.key(&request_shape);
        let layer = layers::Layer::read(&store, publication.shape)?;
        layer.measure(&mut meter.result, reachable_only);
        meter.finish("gate");
        let resolutions = checked::resolve_modules(
            &index,
            &modules,
            symbol_assignment,
            publication.shape,
            &parse_keys,
        );
        for rows in &resolutions {
            for row in rows {
                if let Some((site, depth)) = &row.resource_refusal {
                    result.resources.push(ResourceRefusal {
                        primary: *site,
                        message: format!(
                            "resolver resource refusal: expression nesting reaches depth {} past the limit of {depth}",
                            depth + 1
                        ),
                    });
                }
            }
        }
        meter.finish("resolve");
        // Declaration stands on the image's declarations whenever an image is
        // given, read or not, so the gate's shape holds every declaration
        // input (OPTION-L L2): a body edit cannot move the library base.
        let rows = image.as_ref().map(|i| i.declarations()).transpose()?;
        let library = rows
            .as_deref()
            .zip(image.as_deref().map(|i| i as &dyn DataDeclarations));
        meter.finish("package declarations demand");
        let prepare_keys = || {
            Keys::new(
                &index,
                &modules,
                &resolutions,
                shape,
                dev.as_mut().map(|(build, _)| {
                    (
                        &mut build.session.rows,
                        signatures_context.unwrap(),
                        parse_keys.as_slice(),
                    )
                }),
                image_directory.as_ref().map(|i| &*i.headers),
                image_directory.as_ref().map(|i| &i.anchors),
            )
        };
        let mut keys = if MEASURE {
            meter.measure("body keys/new", prepare_keys)?
        } else {
            prepare_keys()?
        };
        // A body whose own source is unchanged under the prior shape keeps the
        // key its record holds: no closure walk and no lookup rows.
        let same_shape = prior.shape == Some(publication.shape);
        // The fast path: the store's record of this shape's declared tables
        // stands in for declaration. A missing, damaged or unbinding record
        // is damage, and the request declares as if no record were selected.
        let mut layer_record = None;
        let mut body_set = None;
        {
            let retained = dev
                .as_ref()
                .and_then(|(build, _)| build.session.declared.as_ref())
                .filter(|(key, _)| *key == publication.shape);
            let record = if let Some((_, declared)) = retained {
                Some(declared.clone())
            } else if layer.selected
                && dev.as_ref().is_none_or(|(build, _)| {
                    build
                        .session
                        .signatures
                        .has_data(signatures_context.unwrap())
                })
            {
                store.get(layer.key)?.and_then(|bytes| decode(&bytes))
            } else {
                None
            };
            let installed = record.and_then(|declared| {
                Program::install_tables(
                    &index,
                    &modules,
                    resolutions.clone(),
                    library,
                    declared,
                    dev.is_none(),
                )
            });
            if installed.is_some() {
                meter::count(meter::Count::DeclaredInstalls, 1);
            }
            #[cfg(test)]
            {
                self.layers.shape = Some(publication.shape);
            }
            let retain_declarations = dev.is_some() && (retained.is_none() || installed.is_none());
            let mut p = installed.unwrap_or_else(|| {
                Program::declare_cached(
                    &index,
                    &modules,
                    resolutions.clone(),
                    library,
                    dev.as_mut().map(|(b, _)| {
                        (
                            &mut b.session.signatures,
                            signatures_context.unwrap(),
                            parse_keys.as_slice(),
                        )
                    }),
                )
            });
            if retain_declarations && let Some((build, _)) = &mut dev {
                build.session.declared = p.declared().map(|d| (publication.shape, d));
            }
            p.schema_limits = self.schema_limits;
            p.entry = request.entry.clone();
            if report_authority {
                let test_sources = modules
                    .iter()
                    .zip(&sources)
                    .filter_map(|(m, s)| s.5.then_some(m.source))
                    .collect();
                result.authority_cards =
                    reachability::authority::carried(&p, &resolution_inputs, &test_sources);
            }
            #[cfg(test)]
            if self.fresh_rows {
                p.build_rows_fresh();
            }
            if !result.foreign_inputs.is_empty() {
                result.foreign_headers = p
                    .fns
                    .iter()
                    .filter_map(|function| {
                        p.foreign_function_header(function)
                            .map(|header| (function.path.clone(), header))
                    })
                    .collect();
            }
            #[cfg(test)]
            if self.layers.law {
                self.layers.tables = p.tables();
            }
            result.diagnostics.extend(p.refusals.iter().cloned());
            result.incomplete.extend(p.gaps.iter().map(|g| Incomplete {
                primary: g.site,
                causal: vec![],
                message: g.what.into(),
            }));
            result
                .resources
                .extend(p.resource_refusals.iter().map(|r| ResourceRefusal {
                    primary: r.site,
                    message: r.message.clone(),
                }));
            meter.finish("declarations/layout");
            let declarations_accepted = result.accepted();
            if layer.wanted() && declarations_accepted && !reachable_only {
                layer_record = match dev.as_ref().and_then(|(b, _)| b.session.declared.as_ref()) {
                    Some((_, declared)) => Some(encode(declared)?),
                    None => p.declared().map(|d| encode(&d)).transpose()?,
                };
            }
            let mut fresh: Vec<(DefPath, ContentHash)> = Vec::new();
            if let Some((build, _)) = &mut dev {
                let previous = build.session.bodies.take();
                if declarations_accepted {
                    body_set = Some(previous.unwrap_or_default());
                }
            }
            let (mut body_hits, selected) = if let Some(bodies) = &mut body_set {
                let (hits, selected) = bodies.select(
                    store.root(),
                    signatures_context,
                    &prior,
                    &parse_keys,
                    &p,
                    &keys,
                    &resolutions,
                    &mut result,
                    &mut publication,
                );
                (hits, Some(selected))
            } else {
                (0, None)
            };
            let all = if selected.is_none() {
                p.checked_bodies()
            } else {
                0..0
            };
            let scheduled = selected.iter().flatten().copied().chain(all);
            if dev.is_some() {
                for f in scheduled.clone() {
                    p.decide_body_branches(f);
                }
            }
            // A duplicate definition is a refusal of the declarations.
            let duplicated: BTreeSet<&DefPath> = if declarations_accepted {
                BTreeSet::new()
            } else {
                let mut seen = BTreeSet::new();
                (p.fns.base_len()..p.fns.len())
                    .map(|f| &p.fns[f].path)
                    .filter(|path| !seen.insert(*path))
                    .collect()
            };
            let retained_bodies = body_hits;
            let mut body_checks = 0;
            // Each body in schedule order, with its product when the store or
            // this request holds it; every other body is checked below.
            let mut order: Vec<(usize, Option<(Arc<DefinitionProduct>, ContentHash)>)> = vec![];
            let mut misses = vec![];
            for f in scheduled {
                let fd = &p.fns[f];
                if fd.body.is_none() {
                    continue;
                }
                let resolution =
                    Arc::clone(&resolutions[fd.at.module as usize][fd.at.item as usize]);
                let item = modules[fd.at.module as usize]
                    .syntax
                    .item(fd.at.item as usize);
                let module = &modules[fd.at.module as usize];
                let recorded = if same_shape && !duplicated.contains(&fd.path) {
                    let source = keys.body_source(&index, &fd.path, module, fd.at.item, item)?;
                    let retained = result
                        .definitions
                        .get(&fd.path)
                        .zip(publication.rows.get(&fd.path));
                    body::recorded_definition(&store, &prior, &fd.path, source, retained)?
                } else {
                    None
                };
                let (key, key_hash) = match &recorded {
                    Some((product, hash)) => (product.key.clone(), *hash),
                    None => {
                        let mut key = if MEASURE {
                            meter.measure("body keys/for_body", || {
                                keys.for_body(
                                    &index,
                                    &fd.path,
                                    module,
                                    fd.at.item,
                                    item,
                                    &resolution,
                                )
                            })?
                        } else {
                            keys.for_body(&index, &fd.path, module, fd.at.item, item, &resolution)?
                        };
                        // Entry policy is a read of the selected body only. Keep it
                        // out of the shared environment key so another program does
                        // not recheck the library closure, while separating the
                        // entry body when its waits rule changes.
                        if request.entry.as_ref() == Some(&fd.path) {
                            key.environment = ContentHash::of_parts(
                                "hirsel.entry-policy.v1",
                                [&encode(&request.entry)?[..], &key.environment.0],
                            );
                        }
                        let hash = check_index::key_hash(&key)?;
                        (key, hash)
                    }
                };
                // The copies of a duplicate definition (LANG-7) share one
                // name, whose key hashes one copy's text: each is checked on
                // every request.
                // The key pointer, once a lookup has hashed it; publication
                // reuses it.
                let mut pointer = None;
                let cached = if duplicated.contains(&fd.path) {
                    None
                } else if let Some((product, _)) = recorded {
                    Some(product)
                } else if let Some(product) =
                    result.definitions.get(&fd.path).filter(|p| p.key == key)
                {
                    Some(Arc::clone(product))
                } else {
                    body::prior_definition(&store, &prior, &fd.path, &key, key_hash, &mut pointer)?
                        .map(Arc::new)
                };
                let cached = cached.filter(|_| match &mut editor {
                    Some((cache, check)) => {
                        check.body(cache, &fd.path, key_hash, module, fd.at.item, item)
                    }
                    None => true,
                });
                match cached {
                    Some(product) => {
                        body_hits += 1;
                        order.push((f, Some((product, key_hash))));
                    }
                    None => {
                        let refused = resolution.resource_refusal.is_some();
                        body_checks += usize::from(!refused);
                        order.push((f, None));
                        misses.push(body_pool::BodyCheck {
                            f,
                            key,
                            key_hash,
                            pointer,
                            refused,
                            duplicated: duplicated.contains(&fd.path),
                        });
                    }
                }
            }
            let checked = body_pool::check(&p, &store, editor.is_some(), keys.anchors(), misses)?;
            let mut checked = checked.into_iter();
            for (f, held) in order {
                let fd = &p.fns[f];
                let mut checked_copy = None;
                let product = match held {
                    Some((product, key_hash)) => {
                        publication.rows.insert(
                            fd.path.clone(),
                            check_index::Row {
                                key: key_hash,
                                body: product.record,
                            },
                        );
                        product
                    }
                    None => {
                        let body = checked.next().expect("each body not held is checked once");
                        if let (Some((cache, editor)), Some(types)) = (&mut editor, body.types) {
                            editor.checked(
                                cache,
                                &fd.path,
                                body.key_hash,
                                &modules[fd.at.module as usize],
                                fd.at.item,
                                types,
                                body.pointer.is_some(),
                            );
                        }
                        result.rechecked.push(fd.path.clone());
                        match body.pointer {
                            Some(at) => publication.enter(&body.product, body.key_hash, Some(at)),
                            None => checked_copy = Some(body.key_hash),
                        }
                        Arc::new(body.product)
                    }
                };
                if let Some(bodies) = &mut body_set {
                    bodies.checked(f, &product);
                }
                for r in &product.check.refusals {
                    let mut r = r.clone();
                    keys.bind_body_refusal(&product.anchors, &mut r);
                    result.diagnostics.push(r);
                }
                if let Some(r) = &product.check.resource_refusal {
                    let mut primary = r.site;
                    keys.bind_site(&product.anchors, &mut primary);
                    result.resources.push(ResourceRefusal {
                        primary,
                        message: r.message.clone(),
                    });
                }
                for g in &product.incomplete {
                    let mut g = g.clone();
                    keys.bind_site(&product.anchors, &mut g.primary);
                    for site in &mut g.causal {
                        keys.bind_site(&product.anchors, site);
                    }
                    result.incomplete.push(g);
                }
                // A duplicate definition's copies (LANG-7) share the path,
                // whose product is the last copy's.
                if result
                    .definitions
                    .insert(fd.path.clone(), product)
                    .is_some()
                {
                    fresh.retain(|(path, _)| *path != fd.path);
                }
                // The copies of a duplicate definition are published below,
                // once the last copy is known.
                if let Some(key_hash) = checked_copy {
                    fresh.push((fd.path.clone(), key_hash));
                }
            }
            meter.finish("check/lower");
            meter::trace::body_work(trace_work, body_hits, body_checks, retained_bodies);
            if MEASURE {
                meter.finish_front();
            }
            for (path, key_hash) in fresh {
                let product = result
                    .definitions
                    .get_mut(&path)
                    .and_then(Arc::get_mut)
                    .ok_or_else(|| {
                        io::Error::other(format!(
                            "internal error: the checked body `{path}` is shared before its record is framed"
                        ))
                    })?;
                // The copies of a duplicate definition share a key; none is
                // found by it.
                publication.body(&store, product, key_hash, None)?;
            }
            meter.finish("publish/body records");
            result.check_body_constraints(|definition, site| {
                keys.bind_site(&definition.anchors, site);
            })?;
            result.admit_checked_code(&p.computed_constants(), &p.validation_hooks());
            let test_sources = modules
                .iter()
                .zip(&sources)
                .filter_map(|(module, source)| source.5.then_some(module.source));
            if let Err(error) = program_exports::check(
                program_exports.as_ref(),
                &mut p,
                &mut result,
                request.entry.as_ref(),
                pack,
                test_sources.clone(),
            ) {
                return Err(checked::RejectedCheck::with_product(result, error));
            }
            result.program_exports = program_exports;
            if let Some(selection) = compute.as_deref_mut() {
                result = selection.admit(&p, result, &resolution_inputs, test_sources)?;
            }
            diagnostics::resolve_method_edits(&p, &mut result.diagnostics);
            if let Some((_, editor)) = &mut editor {
                editor.declarations(&p);
            }
            if produce && declarations_accepted {
                result.library = Some(Arc::new(match &image {
                    Some(image) => p.into_own_library(&*image.toolchain().declarations()?),
                    None => p.into_library(),
                }));
            } else {
                drop(p);
            }
        }
        meter.finish("check/lower");
        checked::derived_sites(&mut result, &modules);
        let mut names: BTreeMap<Option<SourceId>, Vec<(DefinitionId, Definition)>> =
            BTreeMap::new();
        let base = index.definitions.base_len();
        for (i, d) in index.definitions.own_iter().enumerate() {
            names
                .entry(d.site.source)
                .or_default()
                .push((DefinitionId((base + i) as u32), *d));
        }
        for ((m, (_, _, bytes, source, name, test_source, logical)), bindings) in
            modules.into_iter().zip(sources).zip(&resolutions)
        {
            let rows = names.remove(&Some(m.source)).unwrap_or_default();
            publication
                .files
                .push(check_index::file_record(&index, &m, &bytes, source, &rows));
            let file_names = rows.into_iter().map(|(_, d)| d).collect();
            if m.syntax.source.is_empty() && !bytes.is_empty() {
                result.unparsed_sources.push((m.source, bytes));
            }
            result.files.push(Arc::new(FileProduct {
                test_source,
                module: m.id,
                file: m.source,
                name,
                logical,
                source,
                type_bindings: if produce {
                    image::type_bindings(&m.syntax, bindings)
                } else {
                    BTreeMap::new()
                },
                syntax: m.syntax,
                names: file_names,
            }));
        }
        meter.finish("publish/assemble products");
        result.headers =
            keys.finish_headers(dev.as_mut().map(|(build, _)| &mut build.session.rows));
        let authority_shape = publication.shape;
        if let Some(bodies) = &mut body_set {
            bodies.retain(&result, &publication.rows);
        }
        result.root = publication.publish(&store, &prior)?;
        if let (Some(mut bodies), Some((build, _))) = (body_set, &mut dev) {
            bodies.published(result.root);
            build.session.bodies = Some(bodies);
        }
        meter.finish("publish/program index");
        if result.accepted() && !reachable_only {
            layer.finish(&store, layer_record.as_deref())?;
        }
        meter.finish("publish/declared layer");
        if compute.is_none() {
            result = checked::finish_authority(
                result,
                &resolution_inputs,
                report_authority,
                std::iter::empty(),
                dev.as_mut()
                    .map(|(build, _)| (&mut build.session.authority, authority_shape)),
            )?;
        }
        let result = Arc::new(result);
        meter.finish("publish/commit and Arc move");
        drop(index);
        if let Some((_, editor)) = editor {
            editor.resolutions(resolutions);
        } else {
            drop(resolutions);
        }
        drop(keys);
        drop(prior);
        drop(request);
        meter.finish("publish/scratch cleanup");
        Ok(Checked::Product(result, record.map(|(_, key)| key)))
    }
}
pub fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    hirsel_core_front::cost_scope!("encoding", "canonical key encoding");
    let mut bytes = Vec::with_capacity(64);
    encoding::write_fixed(&mut bytes, value)?;
    Ok(bytes)
}
pub fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    encoding::read_fixed(bytes).ok()
}
#[cfg(test)]
use hirsel_test_platform::openat2_required;
pub mod dev_build;
pub mod editor_cache;
pub mod working_sets;
