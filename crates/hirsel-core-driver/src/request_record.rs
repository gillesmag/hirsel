//! The request record (STEP-C 2.1, S3): one `hirsel` request's answer, stored
//! under one key, so that a request whose inputs are all unchanged is answered
//! without opening a check product.
//!
//! The key is the request's snapshot (compiler identity, sources by module,
//! signatures flag, digest and manifest-relative name, image roots, entry)
//! with this request's tuple: its command and check variant, every native
//! option that changes the answer, and the toolchain it observed (link
//! inputs, runtime, recipe and keyed environment). The value holds what the
//! request answers: check root, checked definition count, check and build acceptance kept apart,
//! diagnostics, incomplete and resource rows, the reach census, and the
//! executable's key. Paths are never stored: a site names its file by its
//! position in the normalised source order (R1) and a byte span, and a
//! request renders the name from its own manifest (D6). Work counters are
//! not answers and a hit reports none (D2).
//!
//! A value records the memory limits it succeeded under (D5): the soft data
//! limit and the host budget's cap. Exhausting either ends the process
//! (exit 71) and publishes nothing, so the lowest limits a request succeeded
//! under bound its peak; a request under lower limits re-runs. A refusal, an
//! interrupt or an I/O failure is never published; an executable the output
//! could not be written to is (D3), since the build itself succeeded.
use super::*;
use hirsel_core_resolve::CausalRole;
use hirsel_core_syntax::Span;

mod refusal_case;
pub use refusal_case::RefusalCaseRecord;

/// What one request adds to its snapshot to make the record's key.
pub struct Request {
    tuple: Vec<u8>,
    /// The content store the record lives in; a build's value is a hit only
    /// while its executable's link slot beside it passes its check.
    cas: PathBuf,
    native: bool,
    workers: Option<u32>,
    /// The build's remote session, which a recorded value's remote basis is
    /// checked against: none for a check, or a request with no remote.
    remote: Option<Arc<crate::remote::Remote>>,
}
/// The memory limits a request runs under.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Limits {
    data: u64,
    host: u64,
}
impl Limits {
    pub fn current() -> Self {
        Self {
            data: hirsel_guard::limit().unwrap_or(u64::MAX),
            host: hirsel_guard::admission::host_budget().1,
        }
    }
    /// A value recorded under `recorded` answers a request under these limits.
    fn cover(self, recorded: Self) -> bool {
        self.data >= recorded.data && self.host >= recorded.host
    }
}
impl Request {
    /// `command` with its check variant; `native`, the options of a build,
    /// whose toolchain this observes once for the whole request (the build
    /// links with what the key names).
    pub fn new(
        command: &str,
        variant: (bool, bool, bool),
        native: Option<&mut NativeOptions>,
    ) -> io::Result<Self> {
        let workers = native.as_ref().and_then(|options| options.workers);
        let native = match native {
            Some(options) => {
                let observed = if options.output_kind == OutputKind::Module {
                    crate::tool_inputs::module_toolchain(&options.target)
                } else {
                    crate::tool_inputs::toolchain(&options.link, &options.target, &options.runtime)?
                };
                options.observed = Some(Arc::new(observed));
                Some((
                    options.cas.clone(),
                    native_tuple(options)?,
                    options.remote.clone(),
                ))
            }
            None => None,
        };
        let (cas, tuple, remote) = match native {
            Some((cas, tuple, remote)) => (Some(cas), Some(tuple), remote),
            None => (None, None, None),
        };
        Ok(Self {
            tuple: encode(&(command, variant, tuple.as_ref()))?,
            native: cas.is_some(),
            workers,
            cas: cas.map_or_else(crate::store::collect::user, Ok)?,
            remote,
        })
    }
    /// The content store the record lives in.
    pub fn cas(&self) -> &Path {
        &self.cas
    }
    /// The remote session the request reads, whose basis a value records.
    pub fn remote(&self) -> Option<&crate::remote::Remote> {
        self.remote.as_deref()
    }
    pub(crate) fn key(&self, snapshot: ContentHash) -> ContentHash {
        ContentHash::of_parts("hirsel.request-record.v9", [&snapshot.0[..], &self.tuple])
    }
}
/// Every native option, by name: those that change the executable enter the
/// key, and those that do not say why.
fn native_tuple(options: &NativeOptions) -> io::Result<Vec<u8>> {
    let NativeOptions {
        compiler,
        recording,
        store_teardown,
        capture,
        law_timing,
        manifest_test_grants: _,
        // Whether the image is kept in a link slot does not change it.
        keep_image: _,
        coverage,
        replay,
        backend,
        optimize,
        debug_lines,
        target,
        // The runtime archive and the link enter by the toolchain's
        // identities, which name their bytes.
        runtime: _,
        link: _,
        // The output is rendered per request.
        output: _,
        output_kind,
        require_entry_grants,
        standalone,
        module_exports,
        // An object is a function of its key alone, so where the content
        // store is does not change the executable; the store holds the record.
        cas: _,
        root_limit,
        sizing,
        default_place_root,
        stack_reserve,
        workers,
        place_allowance,
        instance_limit,
        directories,
        grant_mask,
        net_rules,
        unix_roots,
        delegated_places,
        secret_grants,
        cred_grants,
        foreign_grants,
        exec_grants,
        loader_pools,
        env_patterns,
        sim_providers,
        // An observation build writes a report besides its answer; it is
        // never recorded (`Request` is not made for one).
        logical_charge_report: _,
        // Test requests never enter the request record.
        test_sweep: _,
        entry_providers: _,
        observed,
        // The link key incorporates any remote builders whose objects it
        // used, and the value records them: `lookup` serves it only while the
        // request's session still trusts each one.
        platform,
        remote: _,
        verdict_epochs: _,
    } = options;
    // The toolchain image holds the link recipe's identity and the runtime
    // archive's bytes, so it alone names what the link reads.
    let (toolchain, _) = observed.as_deref().expect("observed above");
    let mut tuple = encode(&(
        backend,
        optimize,
        debug_lines,
        (compiler.0, target, output_kind, module_exports),
        (root_limit, default_place_root),
        instance_limit,
        directories,
        grant_mask,
        (net_rules, unix_roots),
        (secret_grants, cred_grants),
        (foreign_grants, exec_grants, loader_pools),
        env_patterns,
        recording,
        replay,
        toolchain.image,
        toolchain.environment,
    ))?;
    if !delegated_places.is_empty() {
        tuple.extend(encode(&("hirsel.delegated-places.v1", delegated_places))?);
    }
    if let Some(entry) = sizing {
        tuple.extend(encode(&("hirsel.sizing-entry.v1", entry))?);
    }
    // Appended only when on, so a plain request's key is the key it had.
    if let Some(bytes) = place_allowance {
        tuple.extend(encode(&("hirsel.place-allowance.v1", bytes))?);
    }
    if *stack_reserve != hirsel_core_layout::stack::RESERVATION {
        tuple.extend(encode(&("hirsel.stack-reserve.v1", stack_reserve))?);
    }
    if let Some(workers) = workers {
        tuple.extend(encode(&("hirsel.build-workers.v1", workers))?);
    }
    if let Some(scope) = coverage {
        tuple.extend(encode(&(hirsel_core_ir::coverage::KEY_TAG, scope))?);
    }
    if *store_teardown {
        tuple.extend(encode(&"hirsel.store-teardown.v1")?);
    }
    if *capture {
        tuple.extend(encode(&hirsel_core_ir::capture::KEY_TAG)?);
    }
    if let Some(pack) = platform {
        tuple.extend(encode(&("hirsel.fixed-library.v1", pack.root))?);
    }
    if *law_timing {
        tuple.extend(encode(&"hirsel.law-timing.v1")?);
    }
    if *require_entry_grants {
        tuple.extend(encode(&"hirsel.require-entry-grants.v1")?);
    }
    if *standalone {
        tuple.extend(encode(&"hirsel.standalone.v1")?);
    }
    if !sim_providers.is_empty() {
        tuple.extend(encode(&("hirsel.sim-providers.v1", sim_providers))?);
    }
    Ok(tuple)
}

/// A source file a site is in: a request file by its position in the
/// normalised order, or a name fixed by the key (an image's file, or a
/// module named without a manifest).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) enum File {
    Request(u32),
    Named(String),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct StoredSite {
    file: File,
    span: Span,
    line: Option<usize>,
    column: Option<usize>,
    end_line: Option<usize>,
    end_column: Option<usize>,
    line_text: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct StoredCause {
    site: StoredSite,
    role: CausalRole,
    #[serde(default)]
    label: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct StoredEdit {
    file: File,
    span: Span,
    line: Option<usize>,
    column: Option<usize>,
    end_line: Option<usize>,
    end_column: Option<usize>,
    old: String,
    text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct StoredFix {
    applicability: Applicability,
    edits: Vec<StoredEdit>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Row {
    rule: String,
    shape: Option<String>,
    primary: StoredSite,
    causal: Vec<StoredCause>,
    declared: Option<String>,
    required: Option<String>,
    message: String,
    fixes: Vec<StoredFix>,
    missing_patterns: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct IncompleteRow {
    primary: StoredSite,
    causal: Vec<StoredCause>,
    message: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct ResourceRow {
    primary: StoredSite,
    message: String,
    budget: Option<hirsel_core_front::ResourceBudget>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Stop {
    definition: String,
    rule: String,
    construct: String,
    primary: StoredSite,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Reach {
    accepted: bool,
    bodies: usize,
    declarations: usize,
    census: BTreeMap<String, usize>,
    first_stops: Vec<Stop>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Native {
    private_variants: usize,
    identity: ContentHash,
    address: ContentHash,
    observation_mode: bool,
    debug_lines: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Value {
    pub(crate) authority: crate::reachability::authority::Facts,
    limits: Limits,
    root: ContentHash,
    /// The check's acceptance; a build's is the reach's.
    check_accepted: bool,
    files: usize,
    checked_definitions: usize,
    source_bytes: usize,
    diagnostics: Vec<Row>,
    incomplete: Vec<IncompleteRow>,
    resources: Vec<ResourceRow>,
    reach: Option<Reach>,
    native: Option<Native>,
    /// The remote builders and checkers the answer rests on.
    remote: crate::remote::Basis,
}
/// A request the record answers: its value, the current names of the
/// request's files, and a build's executable bytes, already checked.
pub struct Hit {
    pub(crate) value: Value,
    names: Vec<String>,
    executable: Option<crate::native_debug::detached::NativeImage>,
}

/// The value stored under `key`, when the current limits cover its own and a
/// build's executable is stored whole; anything else is a miss.
/// Why a request's record did not answer it, as the meter stage it ends.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Miss {
    /// No record, or one this compiler cannot read.
    Absent,
    /// Recorded under a higher memory limit than this request's.
    Limits,
    /// Its executable's link slot is evicted or damaged.
    Executable,
    /// It rests on a remote key this request does not trust: withdrawn, or
    /// skipped by an `--offline` or `--frozen` request.
    Withdrawn,
}
impl Miss {
    pub(crate) fn stage(self) -> &'static str {
        match self {
            Self::Absent => "request record/miss",
            Self::Limits => "request record/miss: limits",
            Self::Executable => "request record/miss: executable",
            Self::Withdrawn => "request record/miss: withdrawn remote",
        }
    }
}
pub(crate) fn lookup(
    key: ContentHash,
    request: &Request,
    names: impl FnOnce() -> Vec<String>,
) -> io::Result<Result<Hit, Miss>> {
    let store = Store::cas(&request.cas)?;
    let Some(value) = store.get(key)?.and_then(|bytes| decode::<Value>(&bytes)) else {
        return Ok(Err(Miss::Absent));
    };
    if !Limits::current().cover(value.limits) {
        return Ok(Err(Miss::Limits));
    }
    if !crate::remote::trusts(
        request.remote(),
        &value.remote,
        crate::remote::verdict::Tier::Local,
    ) {
        return Ok(Err(Miss::Withdrawn));
    }
    let executable = match &value.native {
        None => None,
        Some(native) if request.native => {
            let slot_key = crate::native::image_slot_key(native.identity, request.workers)?;
            match crate::native_debug::detached::slots::load(&request.cas, slot_key)? {
                Some(binary) => Some(binary),
                None => return Ok(Err(Miss::Executable)),
            }
        }
        Some(_) => return Ok(Err(Miss::Executable)),
    };
    Ok(Ok(Hit {
        value,
        names: names(),
        executable,
    }))
}
/// Publish `value` under `key` by one atomic rename, resting on every remote
/// key `remote`, the request's session, used.
pub fn publish(
    cas: &Path,
    remote: Option<&crate::remote::Remote>,
    key: ContentHash,
    mut value: Value,
) -> io::Result<()> {
    value.remote = remote.map(|remote| remote.basis()).unwrap_or_default();
    Store::cas(cas)?.put_keyed(key, &encode(&value)?)
}

/// The name a site's file is rendered with: its manifest-relative name, or
/// without a manifest its module.
pub(crate) fn file_name(name: Option<&str>, module: &ModulePath) -> String {
    diagnostics::source_name(name, module)
}

/// What a missed request answered, for its value.
pub struct Answer<'a> {
    pub product: &'a CheckProduct,
    pub diagnostics: &'a [Diagnostic],
    pub incomplete: &'a [Diagnostic],
    pub resources: &'a [Diagnostic],
    pub reach: Option<&'a Reachable<'a>>,
    pub native: Option<&'a BuildProduct>,
}
impl Value {
    pub fn of(answer: Answer<'_>) -> Option<Self> {
        let product = answer.product;
        // This shortcut has no index. Even a lookup that yielded no edit
        // needs to go through the render path.
        let has_lookup = if let Some(reach) = answer.reach {
            reach.diagnostics.iter().any(|d| d.unresolved.is_some())
        } else {
            product.diagnostics.iter().any(|d| d.unresolved.is_some())
        };
        if has_lookup {
            return None;
        }
        Some(Self::from_answer(answer))
    }

    fn from_answer(answer: Answer<'_>) -> Self {
        let product = answer.product;
        // A rendered name back to its file: the first request file of that
        // name, which renders as it under this key; else the name itself.
        let mut positions = BTreeMap::new();
        for (position, file) in product.files.iter().enumerate() {
            let module = product.index.module_path(file.module);
            positions
                .entry(file_name(file.name.as_deref(), &module))
                .or_insert(position as u32);
        }
        let file = |module: &str| {
            positions
                .get(module)
                .map_or_else(|| File::Named(module.to_owned()), |p| File::Request(*p))
        };
        let site = |site: &SourceSite| StoredSite {
            file: if site.line.is_some() {
                file(&site.module)
            } else {
                File::Named(site.module.clone())
            },
            span: crate::diagnostics::syntax_span(site.span),
            line: site.line,
            column: site.column,
            end_line: site.end_line,
            end_column: site.end_column,
            line_text: site.line_text.clone(),
        };
        let fallback_site = || StoredSite {
            file: File::Named(String::new()),
            span: Span { start: 0, end: 0 },
            line: None,
            column: None,
            end_line: None,
            end_column: None,
            line_text: None,
        };
        let value = Self {
            limits: Limits::current(),
            root: product.root,
            check_accepted: product.accepted(),
            files: product.files.len(),
            authority: product.authority.clone(),
            checked_definitions: product.checked_definitions(),
            source_bytes: product.bytes,
            diagnostics: answer
                .diagnostics
                .iter()
                .map(|d| Row {
                    rule: d.rule.clone().unwrap_or_default(),
                    shape: d.explain.as_ref().and_then(|explain| explain.shape.clone()),
                    primary: d.primary.as_ref().map(site).unwrap_or_else(fallback_site),
                    causal: d
                        .secondary
                        .iter()
                        .map(|cause| StoredCause {
                            site: site(&cause.site),
                            role: crate::diagnostics::secondary_to_causal(cause.role),
                            label: cause.label.clone(),
                        })
                        .collect(),
                    declared: d.declared.clone(),
                    required: d.required.clone(),
                    message: d.message.clone(),
                    fixes: d
                        .fixes
                        .iter()
                        .map(|fix| StoredFix {
                            applicability: fix.applicability,
                            edits: fix
                                .edits
                                .iter()
                                .map(|edit| StoredEdit {
                                    file: file(&edit.module),
                                    span: crate::diagnostics::syntax_span(edit.span),
                                    line: edit.line,
                                    column: edit.column,
                                    end_line: edit.end_line,
                                    end_column: edit.end_column,
                                    old: edit.old.clone(),
                                    text: edit.text.clone(),
                                })
                                .collect(),
                        })
                        .collect(),
                    missing_patterns: d.missing_patterns.clone(),
                })
                .collect(),
            incomplete: answer
                .incomplete
                .iter()
                .map(|g| IncompleteRow {
                    primary: g.primary.as_ref().map(site).unwrap_or_else(fallback_site),
                    causal: g
                        .secondary
                        .iter()
                        .map(|cause| StoredCause {
                            site: site(&cause.site),
                            role: crate::diagnostics::secondary_to_causal(cause.role),
                            label: cause.label.clone(),
                        })
                        .collect(),
                    message: g.message.clone(),
                })
                .collect(),
            resources: answer
                .resources
                .iter()
                .map(|r| ResourceRow {
                    budget: r.repair.as_ref().and_then(resource_budget),
                    primary: r.primary.as_ref().map(site).unwrap_or_else(fallback_site),
                    message: r.message.clone(),
                })
                .collect(),
            reach: answer.reach.map(|r| Reach {
                accepted: r.accepted(),
                bodies: r.bodies,
                declarations: r.declarations,
                census: r
                    .census()
                    .into_iter()
                    .map(|(name, n)| (name.to_owned(), n))
                    .collect(),
                first_stops: r
                    .first_stops
                    .iter()
                    .map(|s| Stop {
                        definition: s.definition.clone(),
                        rule: s.rule.clone(),
                        construct: s.construct.clone(),
                        primary: site(&s.primary),
                    })
                    .collect(),
            }),
            native: None,
            remote: Default::default(),
        };
        value.with_native(answer.native)
    }

    pub fn with_native(mut self, native: Option<&BuildProduct>) -> Self {
        self.native = native.map(|n| Native {
            private_variants: n.private_variants,
            identity: n.identity,
            address: n.address,
            observation_mode: n.observation_mode,
            debug_lines: n.debug_lines,
        });
        self
    }
}

/// A hit's answer, rendered for the current request.
pub struct Rendered<'a> {
    pub accepted: bool,
    pub root: ContentHash,
    pub files: usize,
    pub checked_definitions: usize,
    pub source_bytes: usize,
    pub diagnostics: Vec<Diagnostic>,
    pub incomplete: Vec<Diagnostic>,
    pub resources: Vec<Diagnostic>,
    pub reach: Option<(usize, usize, BTreeMap<&'a str, usize>, Vec<GapStop>)>,
}
impl Hit {
    fn name(&self, file: &File) -> String {
        match file {
            File::Request(position) => self.names[*position as usize].clone(),
            File::Named(name) => name.clone(),
        }
    }
    fn site(&self, site: &StoredSite) -> SourceSite {
        SourceSite {
            module: self.name(&site.file),
            span: crate::diagnostics::env_span(site.span),
            line: site.line,
            column: site.column,
            end_line: site.end_line,
            end_column: site.end_column,
            line_text: site.line_text.clone(),
        }
    }
    pub fn render(&self) -> Rendered<'_> {
        let value = &self.value;
        Rendered {
            accepted: value
                .reach
                .as_ref()
                .map_or(value.check_accepted, |r| r.accepted),
            root: value.root,
            files: value.files,
            checked_definitions: value.checked_definitions,
            source_bytes: value.source_bytes,
            diagnostics: value
                .diagnostics
                .iter()
                .map(|r| {
                    let mut diag = Diagnostic::error(
                        crate::DiagnosticKind::Refusal,
                        hirsel_envelope::RefusalCode::CheckRefused,
                        r.message.clone(),
                    );
                    diag.rule = (!r.rule.is_empty()).then(|| r.rule.clone());
                    hirsel_core_diag::enrich_shape(
                        &mut diag,
                        r.shape.clone(),
                        crate::installation::spec_url_or_main,
                    );
                    diag.primary = Some(self.site(&r.primary));
                    diag.secondary = r
                        .causal
                        .iter()
                        .map(|c| hirsel_envelope::SecondarySpan {
                            site: self.site(&c.site),
                            role: crate::diagnostics::causal_to_secondary(c.role),
                            label: c.label.clone(),
                        })
                        .collect();
                    diag.declared = r.declared.clone();
                    diag.required = r.required.clone();
                    diag.fixes = r
                        .fixes
                        .iter()
                        .map(|fix| Fix {
                            applicability: fix.applicability,
                            signature: None,
                            edits: fix
                                .edits
                                .iter()
                                .map(|edit| Edit {
                                    module: self.name(&edit.file),
                                    span: crate::diagnostics::env_span(edit.span),
                                    line: edit.line,
                                    column: edit.column,
                                    end_line: edit.end_line,
                                    end_column: edit.end_column,
                                    old: edit.old.clone(),
                                    text: edit.text.clone(),
                                })
                                .collect(),
                        })
                        .collect();
                    diag.missing_patterns = r.missing_patterns.clone();
                    diag
                })
                .collect(),
            incomplete: value
                .incomplete
                .iter()
                .map(|r| {
                    let mut diag = Diagnostic::error(
                        crate::DiagnosticKind::Gap,
                        hirsel_envelope::RefusalCode::CompilerGap,
                        r.message.clone(),
                    );
                    diag.primary = Some(self.site(&r.primary));
                    diag.secondary = r
                        .causal
                        .iter()
                        .map(|c| hirsel_envelope::SecondarySpan {
                            site: self.site(&c.site),
                            role: crate::diagnostics::causal_to_secondary(c.role),
                            label: c.label.clone(),
                        })
                        .collect();
                    diag
                })
                .collect(),
            resources: value
                .resources
                .iter()
                .map(|r| {
                    let mut diag = Diagnostic::error(
                        crate::DiagnosticKind::Resource,
                        hirsel_envelope::RefusalCode::CompilerResourceRefused,
                        r.message.clone(),
                    );
                    diag.primary = Some(self.site(&r.primary));
                    diag.repair = r.budget.as_ref().map(crate::diagnostics::resource_fact);
                    diag
                })
                .collect(),
            reach: value.reach.as_ref().map(|r| {
                (
                    r.bodies,
                    r.declarations,
                    r.census.iter().map(|(k, n)| (k.as_str(), *n)).collect(),
                    r.first_stops
                        .iter()
                        .map(|s| GapStop {
                            definition: s.definition.clone(),
                            rule: s.rule.clone(),
                            construct: s.construct.clone(),
                            primary: self.site(&s.primary),
                        })
                        .collect(),
                )
            }),
        }
    }
    pub fn deliver(&self, output: &Path) -> Option<io::Result<BuildProduct>> {
        let image = self.executable.as_ref()?;
        let mut build = self
            .build(output)
            .expect("a stored executable has its build");
        Some(image.deliver(output).map(|debug| {
            build.debug_file = debug;
            build
        }))
    }

    /// The build this hit answers, its executable at `output`.
    pub fn build(&self, output: &Path) -> Option<BuildProduct> {
        self.value.native.as_ref().map(|n| BuildProduct {
            debug_file: None,
            private_variants: n.private_variants,
            executable: output.to_owned(),
            identity: n.identity,
            address: n.address,
            recipe: None,
            assembly: None,
            placement: None,
            revision: hirsel_core_ir::code_revision(n.address),
            compiled: 0,
            linked: false,
            observation_mode: n.observation_mode,
            debug_lines: n.debug_lines,
            reach: Default::default(),
            coverage: None,
        })
    }
}

fn resource_budget(fact: &RepairFact) -> Option<hirsel_core_front::ResourceBudget> {
    use hirsel_envelope::BudgetAmount;
    let RepairFact::BudgetExceeded {
        amount: Some(amount),
        limit,
        unit,
        ..
    } = fact
    else {
        return None;
    };
    let amount = match amount {
        BudgetAmount::Number(value) => (*value).into(),
        BudgetAmount::Decimal(value) => value.parse().ok()?,
    };
    Some(hirsel_core_front::ResourceBudget::new(
        amount,
        *limit,
        unit.clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::request;

    #[test]
    fn entry_waits_policy_is_an_explicit_cached_request_input() {
        let dir = tempfile::tempdir().unwrap();
        let source = "\
pub fn main() { helper() }
fn helper() waits {
    let f = fn() -> u64 waits { 42 };
    let _ = f()
}
";
        let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
        let mut req = request(source, dir.path());
        req.entry = Some(DefPath::from_full("app@1/main/main").unwrap());
        let entry = driver.check(req, &mut Meter::new(false)).unwrap();
        // PROG-3 refuses unit main. Only the entry is allowed to call the
        // waiting signature without declaring waits.
        assert!(entry.diagnostics.iter().any(|d| d.rule == "PROG-3"));
        assert!(!entry.diagnostics.iter().any(|d| d.rule == "LANG-8"));
        let library = driver
            .check(request(source, dir.path()), &mut Meter::new(false))
            .unwrap();
        assert!(!library.accepted());
        assert_eq!(
            library.rechecked,
            [DefPath::from_full("app@1/main/main").unwrap()]
        );
        let [refusal] = library.diagnostics.as_slice() else {
            panic!("{:?}", library.diagnostics);
        };
        assert_eq!(refusal.rule, "LANG-8");
        assert_eq!(refusal.declared.as_deref(), Some("not waits"));
        assert_eq!(refusal.required.as_deref(), Some("waits"));
    }
    #[test]
    fn request_hit_preserves_diagnostic_edit_coordinates() {
        let dir = tempfile::tempdir().unwrap();
        let source = "// é\r\nfn f() -> u64 { let n = 7; n }\r\n";
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                crate::tests::request(source, dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        let rows = product.machine_diagnostics().unwrap();
        let value = Value::of(Answer {
            product: &product,
            diagnostics: &rows,
            incomplete: &[],
            resources: &[],
            reach: None,
            native: None,
        })
        .expect("a check with an untyped integer literal is recordable");
        let request = Request {
            tuple: Vec::new(),
            native: false,
            workers: None,
            cas: dir.path().join("store"),
            remote: None,
        };
        let key = request.key(product.root);
        publish(request.cas(), None, key, value).unwrap();
        let hit = lookup(key, &request, || {
            product
                .files
                .iter()
                .map(|file| {
                    file_name(
                        file.name.as_deref(),
                        &product.index.module_path(file.module),
                    )
                })
                .collect()
        })
        .unwrap()
        .unwrap();
        let rendered = hit.render();
        for diagnostics in [&rows, &rendered.diagnostics] {
            let edit = &diagnostics
                .iter()
                .find(|row| row.rule.as_deref() == Some("LANG-11"))
                .unwrap_or_else(|| panic!("expected an untyped literal refusal: {diagnostics:?}"))
                .fixes[0]
                .edits[0];
            assert!(edit.old.is_empty());
            assert_eq!(edit.text, ": u64");
            assert_eq!((edit.span.start, edit.span.end), (28, 28));
            assert_eq!((edit.line, edit.column), (Some(2), Some(22)));
            assert_eq!((edit.end_line, edit.end_column), (Some(2), Some(22)));
        }
    }
}
