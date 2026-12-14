use crate::dev_build::Build as DevBuild;
use crate::product::ProductLibraries;
use crate::{
    CheckProduct, CheckRequest, ContentHash, CorpusManifest, DefinitionId, Meter, ModuleInput,
    Site, reachability, request_record,
};
use crate::{DefinitionProduct, NameIndex};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{ModuleId, SourceId};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

/// An item in one source file: the file's occurrence and the item's ordinal
/// in it. A site's anchor key; two files of one module never share one.
pub(crate) type ItemAt = (SourceId, u32);
pub(crate) fn item_at(site: &Site) -> Option<ItemAt> {
    site.source.map(|source| (source, site.item))
}
pub(crate) fn bind(site: &mut Site, anchor: (ModuleId, SourceId, u32)) {
    site.module = anchor.0;
    site.source = Some(anchor.1);
    site.item = anchor.2;
}

impl CheckProduct {
    pub fn authority_cards(&self) -> &reachability::authority::card::Cards {
        &self.authority_cards
    }
    pub fn authority_facts(&self) -> &reachability::authority::Facts {
        &self.authority
    }
    pub fn authority_refusal(&self) -> Option<&str> {
        self.authority_refusal.as_deref()
    }
    pub fn authority_violations(&self) -> &[reachability::authority::AuthorityViolation] {
        &self.authority_violations
    }
    pub(crate) fn own_authority(&self, inputs: &CorpusManifest) -> reachability::authority::Facts {
        self.authority
            .iter()
            .filter(|(package, _)| inputs.packages.iter().any(|p| &p.package == *package))
            .map(|(package, facts)| (package.clone(), facts.clone()))
            .collect()
    }
    pub(super) fn empty(
        compiler: hirsel_core_ids::CompilerIdentity,
        index: Arc<NameIndex>,
    ) -> Self {
        Self {
            compiler,
            index,
            authority: BTreeMap::new(),
            authority_cards: BTreeMap::new(),
            authority_refusal: None,
            authority_violations: Vec::new(),
            files: vec![],
            unparsed_sources: vec![],
            diagnostic_paths: Default::default(),
            diagnostic_files: BTreeMap::new(),
            definitions: BTreeMap::new(),
            columns: Default::default(),
            diagnostics: vec![],
            incomplete: vec![],
            resources: vec![],
            bytes: 0,
            rechecked: vec![],
            root: ContentHash::default(),
            snapshot: ContentHash::default(),
            check_store: None,
            authority_report: AuthorityReport::None,
            environment: ContentHash::default(),
            foreign_inputs: BTreeMap::new(),
            foreign_headers: BTreeMap::new(),
            contained_callbacks: BTreeMap::new(),
            image: None,
            prepared_image: None,
            library: None,
            native_entry: None,
            test_entries: BTreeMap::new(),
            tripwire_inventory: Default::default(),
            fail_calls: Default::default(),
            tripwires: Default::default(),
            pack_exports: BTreeMap::new(),
            replay_adapters: BTreeMap::new(),
            pack_schema: None,
            serving_selection: None,
            export_declarations: BTreeMap::new(),
            program_exports: None,
            headers: Arc::default(),
            constant_values: Arc::default(),
            comptime_resource_stop: false,
            validation: Vec::new(),
            manifest_file: None,
            shared: Arc::default(),
        }
    }
    pub fn accepted(&self) -> bool {
        self.diagnostics.is_empty() && self.incomplete.is_empty() && self.resources.is_empty()
    }
    /// Definitions in the request's sources, including those with reused check results.
    pub fn checked_definitions(&self) -> usize {
        self.index.definitions.len() - self.index.definitions.base_len()
    }
    /// The identities of the rechecked bodies, independent of traversal order.
    pub fn rechecked_paths(&self) -> BTreeSet<&DefPath> {
        self.rechecked.iter().collect()
    }
    pub fn demand_body(&self, definition: &DefPath) -> io::Result<Arc<DefinitionProduct>> {
        if let Some(body) = self.definitions.get(definition) {
            return Ok(Arc::clone(body));
        }
        if let Some(image) = &self.image {
            return image.demand(definition);
        }
        Err(io::Error::other(format!(
            "core body demand outside reached definitions: {definition}"
        )))
    }
    pub fn demand(&self, definition: &DefPath) -> io::Result<&DefinitionProduct> {
        self.definitions
            .get(definition)
            .map(Arc::as_ref)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "core demand outside reached definitions: {definition}"
                ))
            })
    }
}

impl CheckProduct {
    pub(super) fn collect_foreign_headers(&mut self, program: &hirsel_core_front::Program<'_>) {
        if !self.foreign_inputs.is_empty() {
            self.foreign_headers = program
                .fns
                .iter()
                .filter_map(|function| {
                    program
                        .foreign_function_header(function)
                        .map(|header| (function.path.clone(), header))
                })
                .collect();
            let bound: std::collections::BTreeSet<_> = (self.foreign_inputs.iter())
                .flat_map(|(package, modules)| {
                    let imports = modules.values().filter_map(|capture| capture.imports());
                    imports
                        .flat_map(move |imports| imports.values().map(move |path| (package, path)))
                })
                .collect();
            self.contained_callbacks = program
                .fns
                .iter()
                .filter(|function| {
                    bound.contains(&(&function.path.0.package, &function.path.0.modules))
                })
                .map(|function| (function.path.clone(), program.contained_callback(function)))
                .collect();
        }
    }

    pub fn definition_reads(&self, id: DefinitionId) -> impl Iterator<Item = DefinitionId> + '_ {
        self.headers
            .row(id)
            .into_iter()
            .flat_map(|row| row.reads.iter().chain(&row.body_reads).copied())
    }
}

pub(super) enum CheckReuse<'a, 'cache> {
    Ordinary,
    Probe {
        store: crate::Store,
        prepared: Option<ContentHash>,
        parse: Option<&'a crate::parse_cache::ParseCache>,
    },
    Publication(&'a mut crate::publication_proof::PinProofs),
    Sdk(&'a mut crate::sdk_place::Selection),
    Editor(
        &'a mut crate::editor_cache::Cache,
        &'a mut crate::editor_cache::Check,
    ),
    Dev(
        &'a mut DevBuild<'cache>,
        Option<&'a request_record::Request>,
    ),
}

/// A request's check: its product with the key of its request record, or
/// the record's answer.
pub enum Checked {
    Product(Arc<CheckProduct>, Option<ContentHash>),
    Hit(request_record::Hit),
    DevInputMatch(bool),
}
impl Checked {
    pub fn product(self) -> io::Result<Arc<CheckProduct>> {
        match self {
            Self::Product(product, _) => Ok(product),
            Self::Hit(_) | Self::DevInputMatch(_) => Err(io::Error::other(
                "internal error: this request did not produce a check product",
            )),
        }
    }
}

/// A check that refused after producing ordinary source diagnostics.
pub struct RejectedCheck {
    pub product: Arc<CheckProduct>,
    error: io::Error,
}

impl RejectedCheck {
    pub(crate) fn with_product(
        product: impl Into<Arc<CheckProduct>>,
        error: io::Error,
    ) -> io::Error {
        let product = product.into();
        if product.accepted() && product.authority_violations().is_empty() {
            error
        } else {
            io::Error::new(error.kind(), Self { product, error })
        }
    }
}

impl std::fmt::Debug for RejectedCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RejectedCheck")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Display for RejectedCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.error, f)
    }
}

impl std::error::Error for RejectedCheck {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

impl ProductLibraries {
    pub fn for_request(source_tree: bool, source_std: bool) -> Self {
        if source_tree {
            Self::SourceTree
        } else if source_std {
            Self::Core
        } else {
            Self::BundledStd
        }
    }
}

impl Driver {
    /// Check over the selected library product. Core and a std checked from
    /// source share one image so core templates see std's codec declarations.
    pub fn check_package_product(
        &mut self,
        request: CheckRequest,
        root: &std::path::Path,
        meter: &mut Meter,
        mode: (bool, ProductLibraries),
        record: Option<&crate::request_record::Request>,
    ) -> io::Result<crate::Checked> {
        let request = Self::prepare_package_product(self.compiler, request, root, meter, mode)?;
        self.check_recorded(request, meter, record)
    }

    pub fn check(
        &mut self,
        request: CheckRequest,
        meter: &mut Meter,
    ) -> io::Result<Arc<CheckProduct>> {
        self.check_recorded(request, meter, None)?.product()
    }
    /// Check `request` and seal PACK-14/15 export adapters for the named closed `exports`.
    pub fn check_pack_exports(
        &mut self,
        request: CheckRequest,
        exports: &[crate::ExportSelection],
        meter: &mut Meter,
    ) -> io::Result<Arc<CheckProduct>> {
        hirsel_core_ids::published::catch_io(|| {
            self.check_inner::<false>(
                request,
                meter,
                None,
                AuthorityReport::None,
                exports,
                None,
                CheckReuse::Ordinary,
            )?
            .product()
        })
    }
    /// Check `request`, answered from its request record when `record` names
    /// one that holds its answer.
    pub fn check_recorded(
        &mut self,
        request: CheckRequest,
        meter: &mut Meter,
        record: Option<&request_record::Request>,
    ) -> io::Result<Checked> {
        self.check_reusing(request, meter, record, CheckReuse::Ordinary)
    }

    pub fn check_for_dev(
        &mut self,
        request: CheckRequest,
        meter: &mut Meter,
        build: &mut DevBuild<'_>,
        key: Option<&request_record::Request>,
        record: Option<&request_record::Request>,
    ) -> io::Result<Checked> {
        let checked = self.check_reusing(request, meter, record, CheckReuse::Dev(build, key))?;
        if meter.trace_build
            && matches!(&checked, Checked::Product(product, _) if product.accepted())
        {
            crate::meter::trace::mark("checked candidate");
            eprintln!(
                "hirsel-build-work {}",
                serde_json::json!({
                    "parse_retained_bytes": build.session.parse.retained_bytes(),
                    "library_selection": meter.result.image_selection,
                })
            );
        }
        Ok(checked)
    }

    pub(super) fn check_reusing(
        &mut self,
        request: CheckRequest,
        meter: &mut Meter,
        record: Option<&request_record::Request>,
        reuse: CheckReuse<'_, '_>,
    ) -> io::Result<Checked> {
        if meter.enabled() {
            hirsel_core_ids::published::catch_io(|| {
                self.check_inner::<true>(
                    request,
                    meter,
                    record,
                    AuthorityReport::None,
                    &[],
                    None,
                    reuse,
                )
            })
        } else {
            hirsel_core_ids::published::catch_io(|| {
                self.check_inner::<false>(
                    request,
                    meter,
                    record,
                    AuthorityReport::None,
                    &[],
                    None,
                    reuse,
                )
            })
        }
    }
    pub fn check_for_authority(&mut self, request: CheckRequest) -> io::Result<Arc<CheckProduct>> {
        self.check_authority(request, AuthorityReport::Packages)
    }

    /// Check the toolchain libraries for the signed documentation index.
    pub fn check_for_library_docs(
        &mut self,
        request: CheckRequest,
    ) -> io::Result<Arc<CheckProduct>> {
        self.check_authority(request, AuthorityReport::LibraryDocs)
    }

    fn check_authority(
        &mut self,
        request: CheckRequest,
        report: AuthorityReport,
    ) -> io::Result<Arc<CheckProduct>> {
        hirsel_core_ids::published::catch_io(|| {
            self.check_inner::<false>(
                request,
                &mut Meter::new(false),
                None,
                report,
                &[],
                None,
                CheckReuse::Ordinary,
            )?
            .product()
        })
    }

    pub fn check_for_editor(
        &mut self,
        request: CheckRequest,
        cache: &mut crate::editor_cache::Cache,
        editor: &mut crate::editor_cache::Check,
    ) -> io::Result<Arc<CheckProduct>> {
        hirsel_core_ids::published::catch_io(|| {
            self.check_inner::<false>(
                request,
                &mut Meter::new(false),
                None,
                AuthorityReport::Packages,
                &[],
                None,
                CheckReuse::Editor(cache, editor),
            )?
            .product()
        })
    }
}

pub(super) fn snapshot(
    parts: &[u8],
    sources: &[CapturedSource],
    digest: impl Fn(&CapturedSource) -> ContentHash,
) -> io::Result<ContentHash> {
    let stamps: Vec<_> = sources
        .iter()
        .map(|s| (&s.0, s.1, digest(s), &s.4, s.5, &s.6))
        .collect();
    let stamps = crate::encode(&stamps)?;
    Ok(ContentHash::of_parts(
        "hirsel.request-snapshot.v1",
        [parts, &stamps[..]],
    ))
}

pub(super) type CapturedSource = (
    hirsel_core_resolve::ModulePath,
    hirsel_core_syntax::ParseMode,
    bytes::Bytes,
    ContentHash,
    Option<String>,
    bool,
    String,
);

pub(super) fn capture(
    request: &CheckRequest,
    meter: &mut Meter,
) -> io::Result<(Vec<CapturedSource>, usize)> {
    let _phase = crate::meter::trace::span("capture");
    let mut sources = Vec::new();
    let mut bytes_total = 0;
    for package in &request.inputs.packages {
        for source in &package.sources {
            let bytes = {
                hirsel_core_ids::cost_scope!("non-check", "source file reads");
                crate::meter::count(crate::meter::Count::FilesOpened, 1);
                source.read()?
            };
            let hash = {
                hirsel_core_ids::cost_scope!("non-check", "source byte hashing");
                crate::working_sets::source_hash(&source.file, &bytes)
            };
            bytes_total += bytes.len();
            let name = source.name(request.manifest.as_deref())?;
            let logical = package.source_identity(source, name.as_deref())?;
            sources.push((
                hirsel_core_resolve::ModulePath {
                    package: package.package.clone(),
                    modules: source.modules.clone(),
                },
                source.mode(),
                bytes,
                hash,
                name,
                source
                    .captured
                    .as_ref()
                    .is_some_and(|captured| captured.test),
                logical,
            ));
        }
    }
    meter.finish("load/source files and hashes");
    Ok((sources, bytes_total))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AuthorityReport {
    None,
    Packages,
    LibraryDocs,
}

pub(super) fn finish_authority(
    mut result: CheckProduct,
    resolution_inputs: &CorpusManifest,
    report_authority: AuthorityReport,
    tests: impl Iterator<Item = hirsel_core_resolve::SourceId>,
    cache: Option<(&crate::Store, ContentHash)>,
) -> io::Result<CheckProduct> {
    let mut cards = std::mem::take(&mut result.authority_cards);
    match reachability::authority::collect(
        &result,
        resolution_inputs,
        (report_authority != AuthorityReport::None).then_some(&mut cards),
        tests,
        cache,
    ) {
        Ok(facts) => result.authority = facts,
        Err(error) => return Err(RejectedCheck::with_product(result, error)),
    }
    result.authority_cards = cards;
    if let Err(error) = reachability::authority::enforce(&result.authority, resolution_inputs) {
        if let Some(violations) = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<reachability::authority::AuthorityViolations>())
        {
            result.authority_violations = violations.0.clone();
        }
        if report_authority == AuthorityReport::None {
            return Err(RejectedCheck::with_product(result, error));
        }
        result.authority_refusal = Some(error.to_string());
    }
    Ok(result)
}

/// Publish codec failures through the same declaration/arguments/operation/member path,
/// retaining the underlying type declaration that made a field lack `codec`.
pub(super) fn derived_sites(result: &mut CheckProduct, modules: &[ModuleInput]) {
    let context = |site: &Site| {
        let module = modules.iter().find(|m| Some(m.source) == site.source)?;
        hirsel_core_syntax::codec_context(&module.syntax, site.item as usize, site.span)
    };
    let generated = |site: &Site| {
        modules
            .iter()
            .find(|m| Some(m.source) == site.source)
            .and_then(|m| hirsel_core_syntax::declaration_of(&m.syntax, site.item as usize))
            .is_some()
    };
    let own: std::collections::HashSet<_> = result
        .diagnostics
        .iter()
        .filter(|r| !generated(&r.primary))
        .map(|r| (r.primary.source, r.primary.item))
        .collect();
    let project = |site: Site| {
        if generated(&site) {
            context(&site).map_or(site, |c| Site {
                item: c.item as u32,
                span: c.primary,
                ..site
            })
        } else {
            site
        }
    };
    let apply = |primary: &mut Site, ctx: &hirsel_core_syntax::DeriveContext| {
        primary.item = ctx.item as u32;
        primary.span = ctx.primary;
        let at = |span| Site { span, ..*primary };
        let owner = |span| Site {
            item: ctx.owner as u32,
            span,
            ..*primary
        };
        let mut path = vec![owner(ctx.declaration)];
        path.extend(ctx.arguments.iter().map(|&(item, span)| Site {
            item: item as u32,
            span,
            ..*primary
        }));
        path.push(owner(ctx.operation));
        path.extend(ctx.path.iter().copied().map(at));
        path
    };
    let mut seen = std::collections::HashSet::new();
    result.diagnostics.retain_mut(|r| {
        let is_generated = generated(&r.primary);
        if !is_generated
            && !(r.rule == "OWN-4"
                && !r.causal.is_empty()
                && r.required.as_deref().is_some_and(|b| b.contains("codec")))
        {
            return true;
        }
        let Some(ctx) = context(&r.primary) else {
            return true;
        };
        if is_generated && own.contains(&(r.primary.source, ctx.owner as u32)) {
            return false;
        }
        let path = apply(&mut r.primary, &ctx);
        let mut causal: Vec<_> = path
            .into_iter()
            .map(|site| hirsel_core_resolve::Cause {
                site,
                role: hirsel_core_resolve::CausalRole::DerivedHere,
            })
            .collect();
        for mut cause in std::mem::take(&mut r.causal) {
            cause.site = project(cause.site);
            if !causal.iter().any(|c| c.site == cause.site) {
                causal.push(cause);
            }
        }
        r.causal = causal;
        r.detail = None;
        r.unresolved = None;
        let keep = seen.insert((
            r.rule.clone(),
            r.primary.source,
            r.primary.item,
            r.primary.span,
            r.message.clone(),
        ));
        if is_generated {
            r.message = format!("{}: {}", ctx.description, r.message);
        }
        keep
    });
    let mut seen = std::collections::HashSet::new();
    result.incomplete.retain_mut(|g| {
        if !generated(&g.primary) {
            return true;
        }
        let Some(ctx) = context(&g.primary) else {
            return true;
        };
        if own.contains(&(g.primary.source, ctx.owner as u32)) {
            return false;
        }
        let mut path = apply(&mut g.primary, &ctx);
        for cause in g.causal.iter().copied().map(project) {
            if !path.contains(&cause) {
                path.push(cause);
            }
        }
        g.causal = path;
        let keep = seen.insert((
            g.primary.source,
            g.primary.item,
            g.primary.span,
            g.message.clone(),
        ));
        g.message = format!("{}: {}", ctx.description, g.message);
        keep
    });
}

impl Driver {
    pub(super) fn check_store(
        &self,
        path: &std::path::Path,
        product: bool,
    ) -> io::Result<crate::Store> {
        if self.package_check {
            Ok(crate::Store::for_package_check())
        } else if product {
            crate::Store::cas_artifact(path)
        } else {
            crate::Store::cas(path)
        }
    }
}

pub struct Driver {
    pub(crate) prepared_image: Option<ContentHash>,
    pub(crate) diagnostic_paths: crate::diagnostics::DiagnosticPaths,
    pub compiler: hirsel_core_ids::CompilerIdentity,
    pub schema_limits: hirsel_data::SchemaLimits,
    pub(crate) package_check: bool,
    /// When true (repair retry after hitting a damaged body record), verify
    /// each reused body's IR before accepting its cached head so every damaged
    /// body in the program is rechecked in one pass.
    pub verify_body_ir: bool,
    pub(crate) test_runtime_fixtures: BTreeMap<String, String>,
    pub(crate) test_runtime_env: bool,
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub(crate) layers: crate::layers::Probe,
}

impl Driver {
    pub fn with_diagnostic_paths(mut self, paths: crate::diagnostics::DiagnosticPaths) -> Self {
        self.diagnostic_paths = paths;
        self
    }

    pub fn set_test_runtime_grants(&mut self, fixtures: BTreeMap<String, String>, auto_env: bool) {
        self.test_runtime_fixtures = fixtures;
        self.test_runtime_env = auto_env;
    }

    pub fn for_package_check(compiler: hirsel_core_ids::CompilerIdentity) -> Self {
        Self {
            package_check: true,
            ..Self::new(compiler)
        }
    }
    pub fn new(compiler: hirsel_core_ids::CompilerIdentity) -> Self {
        Self {
            compiler,
            schema_limits: Default::default(),
            prepared_image: None,
            diagnostic_paths: Default::default(),
            package_check: false,
            verify_body_ir: false,
            test_runtime_fixtures: BTreeMap::new(),
            test_runtime_env: false,
            #[cfg(any(test, feature = "native-test-fixtures"))]
            layers: Default::default(),
        }
    }
}

pub(super) fn resolution_inputs(
    request: &CheckRequest,
    directory: Option<&crate::image::ImageDirectory>,
) -> io::Result<CorpusManifest> {
    let mut resolution_inputs = request.inputs.clone();
    if let Some(directory) = directory {
        for package in &directory.inputs.packages {
            if let Some(requested) = resolution_inputs
                .packages
                .iter()
                .find(|p| p.package == package.package)
            {
                let stamp = directory
                    .stamps
                    .get(&package.package)
                    .ok_or_else(|| io::Error::other("image package is missing its stamp"))?;
                if requested.comptime != package.comptime
                    || requested.toolchain != package.toolchain
                    || requested.dependencies != package.dependencies
                    || crate::encode(&requested.namespace)? != crate::encode(&stamp.namespace)?
                    || (!requested.sources.is_empty() && !stamp.matches(requested, request)?)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "incompatible inputs for image package {}@{}",
                            package.package.name, package.package.version
                        ),
                    ));
                }
            } else {
                let mut package = package.clone();
                package.sources.clear();
                package.namespace = directory
                    .stamps
                    .get(&package.package)
                    .ok_or_else(|| io::Error::other("image package is missing its stamp"))?
                    .namespace
                    .clone();
                resolution_inputs.packages.push(package);
            }
        }
    }
    Ok(resolution_inputs)
}

pub(super) fn resolve_modules(
    index: &crate::NameIndex,
    modules: &[ModuleInput],
    symbol_assignment: Option<ContentHash>,
    shape: ContentHash,
    parse_keys: &[ContentHash],
    threads: usize,
) -> io::Result<Vec<Vec<Arc<crate::Resolution>>>> {
    use crate::{ResolutionScratch, working_sets};
    use hirsel_core_ids::ice::{self, Phase};
    let resolve = |file: usize, m: &ModuleInput, scratch: &mut ResolutionScratch| {
        let key =
            symbol_assignment.map(|symbols| (shape, parse_keys[file], symbols, m.id, m.source));
        let make = || {
            let _ice = ice::enter(Phase::Resolve, None);
            let rows: Vec<_> = m
                .syntax
                .items()
                .enumerate()
                .map(|(i, item)| {
                    Arc::new(scratch.resolve_external(index, m.id, m.source, i as u32, item))
                })
                .collect();
            if key.is_some() && rows.iter().any(|row| !row.diagnostics.is_empty()) {
                Err(rows)
            } else {
                Ok(rows)
            }
        };
        working_sets::RESOLVED
            .get_or(key, make)
            .unwrap_or_else(|rows| rows)
    };
    if threads <= 1 || modules.len() <= 1 {
        let mut scratch = ResolutionScratch::default();
        return Ok(modules
            .iter()
            .enumerate()
            .map(|(file, m)| resolve(file, m, &mut scratch))
            .collect());
    }
    let width = modules.len().div_ceil(threads.saturating_mul(4));
    let parent = ice::Parent::capture();
    let groups = hirsel_guard::in_order_on(
        hirsel_guard::Pool {
            threads,
            stack: hirsel_guard::JOB_STACK,
        },
        modules.chunks(width).enumerate().collect(),
        |(group, modules)| {
            let _ice = parent.enter();
            hirsel_core_ids::published::catch_io(|| {
                let mut scratch = ResolutionScratch::default();
                Ok(modules
                    .iter()
                    .enumerate()
                    .map(|(offset, m)| resolve(group * width + offset, m, &mut scratch))
                    .collect::<Vec<_>>())
            })
        },
    )?;
    Ok(groups.into_iter().flatten().collect())
}

/// A check hook that proves an accepted product against its checked bodies
/// and the test sources it was checked with.
pub(crate) trait ProductProof {
    fn prove(
        &mut self,
        program: &hirsel_core_front::Program<'_>,
        product: &CheckProduct,
        tests: &BTreeSet<SourceId>,
    ) -> io::Result<()>;
}

/// Finish an accepted product's authority and prove it with `proof`.
pub(crate) fn admit_proved(
    proof: &mut dyn ProductProof,
    program: &hirsel_core_front::Program<'_>,
    product: CheckProduct,
    inputs: &CorpusManifest,
    tests: impl Iterator<Item = SourceId> + Clone,
) -> io::Result<CheckProduct> {
    if !product.accepted() {
        return Ok(product);
    }
    let product = finish_authority(
        product,
        inputs,
        crate::AuthorityReport::None,
        tests.clone(),
        None,
    )?;
    let mut tests: BTreeSet<_> = tests.collect();
    if let Some(image) = &product.image {
        tests.extend(&image.directory()?.test_sources);
    }
    proof.prove(program, &product, &tests)?;
    Ok(product)
}
