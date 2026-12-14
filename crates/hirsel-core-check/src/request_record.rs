//! The request record: one `hirsel` request's answer, stored under one key,
//! so that a request whose inputs are all unchanged is answered without
//! opening a check product.
//!
//! The key is the request's snapshot (compiler identity, sources by module,
//! signatures flag, digest and manifest-relative name, image roots, entry)
//! with this request's tuple: its command and check variant, every native
//! option that changes the answer, and the toolchain it observed (link
//! inputs, runtime, recipe and keyed environment). The value holds what the
//! request answers: check root, checked definition count, check and build
//! acceptance kept apart, diagnostics, incomplete and resource rows, the
//! reach census, and the executable's key. Paths are never stored: a site
//! names its file by its position in the normalised source order and a byte
//! span, and a request renders the name from its own manifest. Work counters
//! are not answers and a hit reports none.
//!
//! A value records the memory limits it succeeded under: the soft data limit
//! and the host budget's cap. Exhausting either ends the process (exit 71)
//! and publishes nothing, so the lowest limits a request succeeded under
//! bound its peak; a request under lower limits re-runs. A refusal, an
//! interrupt or an I/O failure is never published; an executable the output
//! could not be written to is, since the build itself succeeded.
use super::*;
use crate::remote_access::{Basis, RecordRemote, RecordedImage};
use hirsel_core_resolve::CausalRole;
use hirsel_core_syntax::Span;

mod refusal_case;
pub use refusal_case::RefusalCaseRecord;

/// What one request adds to its snapshot to make the record's key.
pub struct Request {
    pub(crate) tuple: Vec<u8>,
    /// The content store the record lives in; a build's value is a hit only
    /// while its executable's link slot beside it passes its check.
    pub(crate) cas: PathBuf,
    pub(crate) native: Option<LoadExecutable>,
    pub(crate) workers: Option<u32>,
    pub(crate) remote: Option<Arc<dyn RecordRemote>>,
}
/// Reads the executable a recorded build keeps in its link slot, by the
/// content store, the build's identity and its worker count.
pub type LoadExecutable =
    fn(&Path, ContentHash, Option<u32>) -> io::Result<Option<Box<dyn RecordedImage>>>;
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
    fn cover(self, recorded: Self) -> bool {
        self.data >= recorded.data && self.host >= recorded.host
    }
}
pub struct NativeRequest {
    pub tuple: Vec<u8>,
    pub cas: PathBuf,
    pub workers: Option<u32>,
    pub load: LoadExecutable,
    pub remote: Option<Arc<dyn RecordRemote>>,
}

impl Request {
    pub fn new(
        command: &str,
        variant: (bool, bool, bool),
        native: Option<NativeRequest>,
    ) -> io::Result<Self> {
        let Some(native) = native else {
            return Ok(Self {
                tuple: encode(&(command, variant, None::<&Vec<u8>>))?,
                native: None,
                workers: None,
                cas: crate::store::collect::user()?,
                remote: None,
            });
        };
        Ok(Self {
            tuple: encode(&(command, variant, Some(&native.tuple)))?,
            native: Some(native.load),
            workers: native.workers,
            cas: native.cas,
            remote: native.remote,
        })
    }

    /// The content store the record lives in.
    pub fn cas(&self) -> &Path {
        &self.cas
    }
    pub fn remote(&self) -> Option<&dyn RecordRemote> {
        self.remote.as_deref()
    }
    pub(crate) fn key(&self, snapshot: ContentHash) -> ContentHash {
        ContentHash::of_parts("hirsel.request-record.v11", [&snapshot.0[..], &self.tuple])
    }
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
    signature: Option<String>,
    applicability: Applicability,
    edits: Vec<StoredEdit>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Row {
    // The envelope uses tagged JSON and optional keys. Store those fields
    // together as bytes rather than applying a positional codec to them.
    evidence_v2: Vec<u8>,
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
    budget: Option<crate::RefusalBudget>,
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
    check_accepted: bool,
    files: usize,
    checked_definitions: usize,
    source_bytes: usize,
    diagnostics: Vec<Row>,
    incomplete: Vec<IncompleteRow>,
    resources: Vec<ResourceRow>,
    reach: Option<Reach>,
    native: Option<Native>,
    remote: Basis,
}
/// A request the record answers: its value, the current names of the
/// request's files, and a build's executable bytes, already checked.
pub struct Hit {
    pub(crate) value: Value,
    names: Vec<String>,
    executable: Option<Box<dyn RecordedImage>>,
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
    for row in &value.diagnostics {
        let Ok((comparison, _, _)) = serde_json::from_slice::<(
            Option<hirsel_envelope::Comparison>,
            Option<hirsel_envelope::RepairFact>,
            Vec<hirsel_envelope::AvailableMember>,
        )>(&row.evidence_v2) else {
            return Ok(Err(Miss::Absent));
        };
        if comparison.is_some_and(|c| !c.valid_sites(true, row.causal.len())) {
            return Ok(Err(Miss::Absent));
        }
    }
    if !Limits::current().cover(value.limits) {
        return Ok(Err(Miss::Limits));
    }
    let trusted = value.remote.is_empty()
        || (request.remote.as_ref()).is_some_and(|remote| remote.trusts_local(&value.remote));
    if !trusted {
        return Ok(Err(Miss::Withdrawn));
    }
    let executable = match &value.native {
        None => None,
        Some(native) if let Some(load) = request.native => {
            match load(&request.cas, native.identity, request.workers)? {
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
pub fn publish<R: RecordRemote + ?Sized>(
    cas: &Path,
    remote: Option<&R>,
    key: ContentHash,
    mut value: Value,
) -> io::Result<()> {
    value.remote = remote.map(|remote| remote.basis()).unwrap_or_default();
    Store::cas(cas)?.put_keyed(key, &encode(&value)?)
}

pub(crate) fn file_name(name: Option<&str>, module: &ModulePath) -> String {
    diagnostics::source_name(name, module)
}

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
        // A host stop is transient, in an initializer or in the build's walk.
        let host_stop = answer.reach.is_some_and(|reach| {
            matches!(
                reach.instances,
                Err(crate::InstanceStop::EvaluatorResource { .. })
            )
        });
        if has_lookup || product.comptime_resource_stop || host_stop {
            return None;
        }
        Some(Self::from_answer(answer))
    }

    fn from_answer(answer: Answer<'_>) -> Self {
        let product = answer.product;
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
                    evidence_v2: serde_json::to_vec(&(
                        &d.comparison,
                        &d.repair,
                        &d.available_members,
                    ))
                    .expect("diagnostic evidence"),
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
                            signature: fix.signature.clone(),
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
                        crate::install_info::spec_url_or_main,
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
                    (diag.comparison, diag.repair, diag.available_members) =
                        serde_json::from_slice(&r.evidence_v2)
                            .expect("validated diagnostic evidence");
                    diag.declared = r.declared.clone();
                    diag.required = r.required.clone();
                    diag.fixes = r
                        .fixes
                        .iter()
                        .map(|fix| Fix {
                            verified: None,
                            applicability: fix.applicability,
                            signature: fix.signature.clone(),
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

fn resource_budget(fact: &RepairFact) -> Option<crate::RefusalBudget> {
    use hirsel_envelope::BudgetAmount;
    let RepairFact::BudgetExceeded {
        knob,
        amount: Some(amount),
        limit,
        unit,
    } = fact
    else {
        return None;
    };
    let amount = match amount {
        BudgetAmount::Number(value) => (*value).into(),
        BudgetAmount::Decimal(value) => value.parse().ok()?,
    };
    Some(crate::RefusalBudget {
        measured: hirsel_core_front::ResourceBudget::new(amount, *limit, unit.clone()),
        setting: knob.clone(),
    })
}

#[cfg(test)]
mod tests;
