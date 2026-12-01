//! Build one callable from the caller's package closure and substitution site.
//!
//! The worker closes one `Meter` stage per step: `module/request`,
//! `module/archive` (archive verification and the substituted head),
//! the checker's own stages then `module/check`, `module/codegen`,
//! `module/encode` and `module/reply`. With [`METRICS`] set it writes them
//! as JSON to that path; the host forwards it only when its own environment has it.
use bytes::Bytes;
use hirsel_compiler::grant::module::{Diagnostic, METRICS, Submission};
use hirsel_core_driver::{
    Backend, CheckProduct, CheckRequest, Driver, ExportSelection, Link, Meter, NativeOptions,
    NativeStop,
};
use hirsel_core_ids::DefPath;
use hirsel_pkg::package_content::{Library, PACKAGE_LIMIT, PackageArchive};
use std::io::{self, Read, Write};
use std::path::PathBuf;

enum Failure {
    Diagnostics(Vec<Diagnostic>),
    Unsupported(String),
    Service(String),
    Input,
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Service(crate::toolchain::diagnostic(&e))
    }
}

fn issue(path: &str, message: impl Into<String>) -> Failure {
    Failure::Diagnostics(vec![Diagnostic {
        file: path.into(),
        line: 1,
        column: 1,
        message: message.into(),
    }])
}

fn diagnostics(product: &CheckProduct) -> io::Result<Failure> {
    let messages = product
        .diagnostics
        .iter()
        .map(|d| (&d.primary, format!("{} {}", d.rule, d.message)))
        .chain(
            product
                .resources
                .iter()
                .map(|r| (&r.primary, r.message.clone())),
        )
        .chain(
            product
                .incomplete
                .iter()
                .map(|r| (&r.primary, r.message.clone())),
        );
    let mut rows = Vec::new();
    for (primary, message) in messages {
        let site = product.source_site(primary)?;
        rows.push(Diagnostic {
            file: site.module,
            line: site.line.unwrap_or(1) as u64,
            column: site.column.unwrap_or(1) as u64,
            message,
        });
    }
    Ok(Failure::Diagnostics(rows))
}

fn build(s: Submission<'_>, archive_limit: usize, meter: &mut Meter) -> Result<Vec<u8>, Failure> {
    let invalid = |message: String| issue(s.path, message);
    let (
        PackageArchive {
            head: template,
            mut entries,
        },
        _,
    ) = PackageArchive::read_bounded(s.archive, false, archive_limit, PACKAGE_LIMIT)
        .map_err(invalid)?;
    let mut head = entries.remove(&template).unwrap().content;
    let slot = head
        .files
        .get_mut(s.path)
        .ok_or_else(|| issue(s.path, "submission path missing from pinned template"))?;
    if head.foreign.contains_key(&slot.module) {
        return Err(issue(s.path, "submission requires a Hirsel source member"));
    }
    slot.bytes = Bytes::copy_from_slice(s.source.as_bytes());
    let path = DefPath::from_full(s.export)
        .filter(|path| path.0.package == head.id.compiler_id())
        .ok_or_else(|| {
            issue(
                s.path,
                format!(
                    "export {} must name a definition in the pinned package",
                    s.export
                ),
            )
        })?;
    let (root, encoded) = head.inventory().and_then(|i| i.encode()).map_err(invalid)?;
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
    };
    let app = hirsel_pkg::package_dir::PackageDir::from_archive(
        &archive,
        hirsel_core_driver::installation::installed_packages,
    )?;
    let mut request = CheckRequest::from_app(app, None, &std::env::current_dir()?.join("store"))?;
    request.entry = None;
    meter.finish("module/archive");
    let selection = ExportSelection::plain(path);
    let exports = std::slice::from_ref(&selection);
    let checked =
        Driver::new(hirsel_compiler_id::IDENTITY).check_pack_exports(request, exports, meter);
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
    let decl = product.pack_exports.get(&selection);
    if !declared.is_some_and(|(_, d)| d.visibility.is_public())
        || !decl.is_some_and(|d| d.is_callable() && d.signature == s.signature)
    {
        let mut d = Diagnostic {
            file: s.path.into(),
            line: 1,
            column: 1,
            message: format!(
                "export {} must be a public callable with the pinned signature",
                s.export
            ),
        };
        if let Some((_, declaration)) = declared {
            let site = product.source_site(&declaration.site)?;
            d.file = site.module;
            d.line = site.line.unwrap_or(1) as u64;
            d.column = site.column.unwrap_or(1) as u64;
        }
        return Err(Failure::Diagnostics(vec![d]));
    }
    meter.finish("module/check");
    let mut options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        hirsel_core_driver::host::HOST_TARGET.triple().into(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        PathBuf::new(),
        hirsel_core_driver::store::collect::user()?,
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

pub(super) fn run_worker() -> i32 {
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
        let request = Submission::decode(&input)
            .ok_or_else(|| Failure::Unsupported("malformed module request".into()))?;
        let overhead = input.len() - request.archive.len();
        meter.finish("module/request");
        let module = build(request, cap as usize - overhead, &mut meter)?;
        io::stdout().lock().write_all(&module)?;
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
        Err(Failure::Diagnostics(rows)) => match Diagnostic::encode(&rows, diagnostic_limit) {
            Ok(bytes) if io::stdout().lock().write_all(&bytes).is_ok() => 1,
            Ok(_) => 3,
            Err(_) => 5,
        },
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
    }
}
