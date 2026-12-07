//! Build one callable from the caller's package closure and substitution site.
//!
//! The worker closes one `Meter` stage per step: `module/request`,
//! `module/archive` (archive verification and the substituted head),
//! the checker's own stages then `module/check`, `module/codegen`,
//! `module/encode` and `module/reply`. With [`METRICS`] set it writes them
//! as JSON to that path; the host forwards it only when its own environment has it.
use bytes::Bytes;
use hirsel_compiler::grant::module::{
    Diagnostic, Fix, GUEST_CACHE, GUEST_IMAGE_LIMIT, GUEST_STAGING, METRICS, OUTPUT_STATUS, Span,
    Submission,
};
use hirsel_core_driver::guest_cache::GuestCache;
use hirsel_core_driver::validation::EvaluateRefused;
use hirsel_core_driver::{
    Applicability, Backend, CheckProduct, CheckRequest, Driver, ExportSelection, Link, Meter,
    NativeOptions, NativeStop, SourceSite,
};
use hirsel_core_eval::validate::Evaluated;
use hirsel_core_ids::DefPath;
use hirsel_core_syntax::Span as SourceSpan;
use hirsel_pkg::package_content::{Library, PACKAGE_LIMIT, PackageArchive, Source};
use std::io::{self, Read, Write};
use std::path::PathBuf;

enum Failure {
    Diagnostics(Vec<Diagnostic>),
    Unsupported(String),
    Service(String),
    Input,
    Output,
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Service(crate::toolchain::diagnostic(&e))
    }
}

/// A refusal of the request itself: `rule` at the start of submitted `path`, or
/// with no position when `path` is empty.
fn issue(rule: &str, path: &str, message: impl Into<String>) -> Failure {
    let n = u64::from(!path.is_empty());
    Failure::Diagnostics(vec![Diagnostic {
        rule: rule.into(),
        at: Span {
            file: path.into(),
            line: n,
            column: n,
            end_line: n,
            end_column: n,
        },
        message: message.into(),
        ..Diagnostic::default()
    }])
}

fn positions(product: &CheckProduct, file: &str, at: SourceSpan, start: [usize; 2]) -> Span {
    let [line, column, end_line, end_column] = product
        .span_positions(file, at)
        .unwrap_or([start[0], start[1], start[0], start[1]])
        .map(|n| n as u64);
    Span {
        file: file.into(),
        line,
        column,
        end_line,
        end_column,
    }
}

/// A site in a request file spans its positions; any other site keeps its
/// start, or no position without source.
fn span(product: &CheckProduct, site: &SourceSite) -> Span {
    let start = [site.line.unwrap_or(0), site.column.unwrap_or(0)];
    positions(
        product,
        &site.module,
        hirsel_core_syntax::Span {
            start: site.span.start,
            end: site.span.end,
        },
        start,
    )
}

fn diagnostics(product: &CheckProduct) -> io::Result<Failure> {
    let related = |secondary: &[hirsel_core_driver::SecondarySpan]| {
        secondary
            .iter()
            .map(|c| (span(product, &c.site), c.role.label().to_owned()))
            .collect()
    };
    let mut rows = Vec::new();
    for d in product.machine_diagnostics()? {
        let Some(primary) = d.primary.as_ref() else {
            continue;
        };
        rows.push(Diagnostic {
            rule: d.rule.unwrap_or_default(),
            at: span(product, primary),
            message: d.message,
            declared: d.declared,
            required: d.required,
            related: related(&d.secondary),
            fixes: d
                .fixes
                .iter()
                .map(|f| Fix {
                    applicability: match f.applicability {
                        Applicability::Safe => 0,
                        Applicability::Maybe => 1,
                        Applicability::Placeholder => 2,
                    },
                    edits: f
                        .edits
                        .iter()
                        .map(|e| {
                            (
                                positions(
                                    product,
                                    &e.module,
                                    hirsel_core_syntax::Span {
                                        start: e.span.start,
                                        end: e.span.end,
                                    },
                                    [0, 0],
                                ),
                                e.text.clone(),
                            )
                        })
                        .collect(),
                })
                .collect(),
        });
    }
    // Resource refusals and unbuilt constructs are PROG-6 rows.
    for r in product.machine_resources()? {
        let Some(primary) = r.primary.as_ref() else {
            continue;
        };
        rows.push(Diagnostic {
            rule: "PROG-6".into(),
            at: span(product, primary),
            message: r.message,
            ..Diagnostic::default()
        });
    }
    for g in product.machine_incomplete()? {
        let Some(primary) = g.primary.as_ref() else {
            continue;
        };
        rows.push(Diagnostic {
            rule: "PROG-6".into(),
            at: span(product, primary),
            message: g.message,
            related: related(&g.secondary),
            ..Diagnostic::default()
        });
    }
    Ok(Failure::Diagnostics(rows))
}

/// Puts each submitted source in the head package: an existing Hirsel member is
/// replaced and a new `.hirsel` path adds the module its path names.
fn substitute(
    head: &mut hirsel_pkg::package_content::Content,
    s: &Submission<'_>,
) -> Result<(), Failure> {
    let mut seen = std::collections::BTreeSet::new();
    for &(path, text) in &s.sources {
        if !seen.insert(path) {
            return Err(issue(
                "PACK-3",
                path,
                format!("source {path} is submitted twice"),
            ));
        }
        let bytes = Bytes::copy_from_slice(text.as_bytes());
        if let Some(slot) = head.files.get_mut(path) {
            if head.foreign.contains_key(&slot.module) {
                return Err(issue(
                    "PACK-3",
                    path,
                    format!("{path} is not a Hirsel source member"),
                ));
            }
            slot.bytes = bytes;
            continue;
        }
        hirsel_pkg::package_dir::path_rule(path, ".hirsel")
            .map_err(|rule| issue("PACK-3", path, format!("bad source path {path}: {rule}")))?;
        let module = path
            .strip_suffix(".hirsel")
            .unwrap()
            .split('/')
            .map(Into::into)
            .collect();
        head.files.insert(path.into(), Source { module, bytes });
    }
    Ok(())
}

/// The source member `evaluate` adds to the head package: `run` decodes the
/// argument, calls the export and encodes its result (`std.guest.adapt`).
const ADAPTER: &str = "hirsel_evaluate.hirsel";

/// Prepare the substituted archive and its export. Evaluation adds the
/// codec adapter to the same checked source closure.
fn prepare(
    s: &Submission<'_>,
    archive_limit: usize,
    evaluate: bool,
    meter: &mut Meter,
) -> Result<(CheckRequest, ExportSelection, DefPath), Failure> {
    let (
        PackageArchive {
            head: template,
            mut entries,
            ..
        },
        _,
    ) = PackageArchive::read_bounded(s.archive, false, archive_limit, PACKAGE_LIMIT)
        .map_err(|message| issue("PACK-3", "", message))?;
    let mut head = entries.remove(&template).unwrap().content;
    substitute(&mut head, s)?;
    if evaluate {
        if head.files.contains_key(ADAPTER) {
            return Err(issue(
                "PACK-3",
                ADAPTER,
                format!("{ADAPTER} is the evaluate adapter's path"),
            ));
        }
        // The adapter calls the toolchain's std, whatever the guest binds.
        let std = hirsel_pkg::package_content::Id {
            name: "std".into(),
            major: 1,
        };
        match head.bindings.get("std") {
            None => {
                head.bindings.insert(
                    "std".into(),
                    (std, hirsel_pkg::package_content::Binding::Toolchain),
                );
            }
            Some((id, hirsel_pkg::package_content::Binding::Toolchain)) if *id == std => {}
            Some(_) => {
                return Err(issue(
                    "PACK-3",
                    "",
                    "the evaluate adapter needs the alias std bound to the toolchain's std@1",
                ));
            }
        }
        let text = format!(
            "pub fn run(input: Bytes) -> Bytes {{\n    std.guest.adapt({}.{}, input)\n}}\n",
            s.module.replace('/', "."),
            s.export
        );
        head.files.insert(
            ADAPTER.into(),
            Source {
                module: vec!["hirsel_evaluate".into()],
                bytes: Bytes::from(text),
            },
        );
    }
    let package = head.id.compiler_id();
    let full = format!(
        "{}@{}/{}/{}",
        package.name, package.version, s.module, s.export
    );
    let path = DefPath::from_full(&full)
        .filter(|path| path.0.package == head.id.compiler_id())
        .ok_or_else(|| {
            issue(
                "PACK-3",
                s.sources.first().map_or("", |s| s.0),
                format!(
                    "{}.{} does not name a definition of the head package",
                    s.module, s.export
                ),
            )
        })?;
    let (root, encoded) = head
        .inventory()
        .and_then(|i| i.encode())
        .map_err(|message| issue("PACK-3", "", message))?;
    entries.insert(
        root,
        Library {
            content: head,
            encoded: encoded.into(),
        },
    );
    let archive = PackageArchive {
        head: root,
        entries,
        docs: None,
    };
    let app = hirsel_pkg::package_dir::PackageDir::from_archive(
        &archive,
        hirsel_core_driver::installation::installed_packages,
    )?;
    let mut request = CheckRequest::from_app(app, None, &std::env::current_dir()?.join("store"))?;
    request.entry = None;
    meter.finish("module/archive");
    let adapter = DefPath::from_full(&format!(
        "{}@{}/hirsel_evaluate/run",
        package.name, package.version
    ))
    .expect("the adapter path");
    Ok((request, ExportSelection::plain(path), adapter))
}

fn checked(
    driver: &mut Driver,
    request: CheckRequest,
    selection: &ExportSelection,
    s: &Submission<'_>,
    meter: &mut Meter,
) -> Result<std::sync::Arc<CheckProduct>, Failure> {
    let checked = driver.check_pack_exports(request, std::slice::from_ref(selection), meter);
    let product = match checked {
        Err(error) => {
            if let Some(rejected) = error
                .get_ref()
                .and_then(|e| e.downcast_ref::<hirsel_core_driver::checked::RejectedCheck>())
            {
                return Err(diagnostics(&rejected.product)?);
            }
            return Err(error.into());
        }
        Ok(product) => product,
    };
    if !product.accepted() {
        return Err(diagnostics(&product)?);
    }
    let declared = product
        .index
        .definitions()
        .find(|(id, _)| product.index.definition_path(*id) == selection.definition);
    let decl = product.pack_exports.get(selection);
    if !declared.is_some_and(|(_, d)| d.visibility.is_public())
        || !decl.is_some_and(|d| d.is_callable() && d.signature == s.signature)
    {
        let at = match declared {
            Some((_, declaration)) => span(&product, &product.source_site(&declaration.site)?),
            None => {
                let file = s.sources.first().map_or("", |s| s.0);
                let n = u64::from(!file.is_empty());
                Span {
                    file: file.into(),
                    line: n,
                    column: n,
                    end_line: n,
                    end_column: n,
                }
            }
        };
        return Err(Failure::Diagnostics(vec![Diagnostic {
            rule: "PACK-14".into(),
            at,
            message: format!(
                "export {}.{} must be a public callable with the pinned signature",
                s.module, s.export
            ),
            declared: decl.and_then(|d| d.spelling.clone()),
            required: Some(s.spelling.into()),
            ..Diagnostic::default()
        }]));
    }
    meter.finish("module/check");
    Ok(product)
}

fn build(
    compiler: hirsel_core_ids::CompilerIdentity,
    s: Submission<'_>,
    archive_limit: usize,
    meter: &mut Meter,
) -> Result<Vec<u8>, Failure> {
    let (request, selection, _) = prepare(&s, archive_limit, false, meter)?;
    let product = checked(&mut Driver::new(compiler), request, &selection, &s, meter)?;
    let exports = std::slice::from_ref(&selection);
    let mut options = NativeOptions::development(
        compiler,
        hirsel_core_driver::host::HOST_TARGET.triple().into(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        PathBuf::new(),
        hirsel_store::collect::user()?,
    );
    options.backend = Backend::Cranelift;
    options.output_kind = hirsel_core_layout::OutputKind::Module;
    product
        .build_pack_module(exports, &options, meter)
        .map_err(|err| match err {
            NativeStop::Module(reason) | NativeStop::Entry(reason) => Failure::Unsupported(reason),
            other => Failure::Service(format!("{other:?}")),
        })
}

/// PACK-3 `evaluate`: check the guest with its adapter, admit the adapter's
/// closed call graph under the hook rule and run it on the hook executor. The
/// reply is the result tag, the steps taken, then the encoded result or the
/// cause chain.
fn evaluate(
    compiler: hirsel_core_ids::CompilerIdentity,
    input: &[u8],
    cap: u64,
    meter: &mut Meter,
) -> Result<Vec<u8>, Failure> {
    let malformed = || Failure::Unsupported("malformed evaluate request".into());
    let (steps, rest) = input.split_first_chunk::<8>().ok_or_else(malformed)?;
    let (bytes, rest) = rest.split_first_chunk::<8>().ok_or_else(malformed)?;
    let (length, rest) = rest.split_first_chunk::<8>().ok_or_else(malformed)?;
    let length = usize::try_from(u64::from_le_bytes(*length)).map_err(|_| malformed())?;
    if length > rest.len() {
        return Err(malformed());
    }
    let (argument, rest) = rest.split_at(length);
    let request = Submission::decode(rest).ok_or_else(malformed)?;
    let overhead = input.len() - request.archive.len();
    meter.finish("module/request");
    let (mut sources, selection, adapter) =
        prepare(&request, cap as usize - overhead, true, meter)?;
    let mut driver = Driver::new(compiler);
    let target = hirsel_core_driver::host::HOST_TARGET.into();
    let cache = (|| {
        let accepted = std::env::var_os(GUEST_CACHE)?.into();
        let staged = std::env::var_os(GUEST_STAGING)?.into();
        let limit = std::env::var(GUEST_IMAGE_LIMIT).ok()?.parse().ok()?;
        GuestCache::new(
            (accepted, staged),
            limit,
            &driver,
            &mut sources,
            &selection,
            request.signature,
            meter,
        )
        .ok()
    })();
    let code = if let Some(code) = cache.as_ref().and_then(|cache| cache.load(meter)) {
        code
    } else {
        let product = checked(&mut driver, sources, &selection, &request, meter)?;
        let code = match product.evaluate_code(&adapter, target) {
            Ok(code) => code,
            Err(EvaluateRefused::Code(cause)) => {
                let declared = product
                    .index
                    .definitions()
                    .find(|(id, _)| product.index.definition_path(*id) == selection.definition);
                let at = match declared {
                    Some((_, declaration)) => {
                        span(&product, &product.source_site(&declaration.site)?)
                    }
                    None => Span::default(),
                };
                return Err(Failure::Diagnostics(vec![Diagnostic {
                    rule: "PACK-3".into(),
                    at,
                    message: format!(
                        "export {}.{} cannot be evaluated: {cause}",
                        request.module, request.export
                    ),
                    ..Diagnostic::default()
                }]));
            }
            Err(EvaluateRefused::Unbuilt(reason)) => return Err(Failure::Unsupported(reason)),
        };
        meter.finish("module/admit");
        if let Some(cache) = cache {
            cache.stage(&code, meter);
        }
        code
    };
    let (module, entry) = code;
    let (ended, taken) = hirsel_core_eval::validate::evaluate(
        module,
        entry,
        argument.to_vec(),
        u64::from_le_bytes(*steps),
        u64::from_le_bytes(*bytes),
    );
    meter.finish("module/evaluate");
    let (tag, payload) = match ended {
        Evaluated::Returned(output) => (0u8, output),
        Evaluated::OutOfTime => (12, Vec::new()),
        Evaluated::Capacity => (13, Vec::new()),
        Evaluated::Failed(causes) => {
            // The core `strings` form: a u32 count, then each as a u32 length and its bytes.
            let count = u32::try_from(causes.len()).map_err(|_| Failure::Output)?;
            let mut out = count.to_le_bytes().to_vec();
            for cause in causes {
                let len = u32::try_from(cause.len()).map_err(|_| Failure::Output)?;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(cause.as_bytes());
            }
            (14, out)
        }
    };
    let mut reply = Vec::with_capacity(9 + payload.len());
    reply.push(tag);
    reply.extend_from_slice(&taken.to_le_bytes());
    reply.extend_from_slice(&payload);
    Ok(reply)
}

pub(super) fn run_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
    serve(compiler, false)
}

pub(super) fn run_evaluate_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
    serve(compiler, true)
}

fn serve(compiler: hirsel_core_ids::CompilerIdentity, evaluating: bool) -> i32 {
    let mut diagnostic_limit = 0usize;
    let mut meter = Meter::new(false);
    let mut run = || -> Result<(), Failure> {
        let mut framed = io::stdin().lock();
        let mut length = [0; 8];
        framed.read_exact(&mut length)?;
        let cap = u64::from_le_bytes(length);
        framed.read_exact(&mut length)?;
        diagnostic_limit = u64::from_le_bytes(length) as usize;
        let mut input = Vec::new();
        framed.take(cap.saturating_add(1)).read_to_end(&mut input)?;
        if input.len() as u64 > cap {
            return Err(Failure::Input);
        }
        if evaluating {
            let reply = evaluate(compiler, &input, cap, &mut meter)?;
            hirsel_guard::output::stdout().lock().write_all(&reply)?;
            meter.finish("module/reply");
            return Ok(());
        }
        let request = Submission::decode(&input)
            .ok_or_else(|| Failure::Unsupported("malformed module request".into()))?;
        let overhead = input.len() - request.archive.len();
        meter.finish("module/request");
        let module = build(compiler, request, cap as usize - overhead, &mut meter)?;
        hirsel_guard::output::stdout().lock().write_all(&module)?;
        meter.finish("module/reply");
        Ok(())
    };
    let ended = run();
    if let Some(path) = std::env::var_os(METRICS) {
        // Measurement only: a failed write never changes the reply.
        let _ = meter.write_metrics(path);
    }
    match ended {
        Ok(()) => 0,
        Err(Failure::Diagnostics(rows)) => {
            let bytes = Diagnostic::encode(&rows, diagnostic_limit);
            if hirsel_guard::output::stdout()
                .lock()
                .write_all(&bytes)
                .is_ok()
            {
                1
            } else {
                3
            }
        }
        Err(Failure::Unsupported(message)) => {
            // Status 2 makes stderr the typed refusal reason.
            eprint!("{message}");
            2
        }
        Err(Failure::Service(message)) => {
            eprintln!("{message}");
            3
        }
        Err(Failure::Input) => 4,
        Err(Failure::Output) => OUTPUT_STATUS,
    }
}
