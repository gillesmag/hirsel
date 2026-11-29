//! Build one callable from the caller's package closure and substitution site.
use bytes::Bytes;
use hirsel_compiler::grant::module::{Diagnostic, Submission};
use hirsel_core_driver::{
    Backend, CheckProduct, CheckRequest, Driver, ExportSelection, Link, Meter, NativeOptions,
    NativeStop,
};
use hirsel_core_ids::DefPath;
use hirsel_pkg::package_content::{Content, Library, PackageArchive, Root, check_library_closure};
use std::collections::BTreeMap;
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
        Self::Service(e.to_string())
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

fn build(s: Submission<'_>) -> Result<Vec<u8>, Failure> {
    let invalid = |message: String| issue(s.path, message);
    let mut entries = BTreeMap::new();
    for raw in std::iter::once(s.template).chain(s.dependencies) {
        let bytes = Bytes::copy_from_slice(raw);
        let content = Content::decode_as(&bytes, false).map_err(invalid)?;
        if entries
            .insert(
                Root::of(raw),
                Library {
                    content,
                    encoded: bytes,
                },
            )
            .is_some()
        {
            return Err(issue(s.path, "duplicate library in pinned closure"));
        }
    }
    let template = Root::of(s.template);
    check_library_closure(template, &entries).map_err(invalid)?;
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
    let selection = ExportSelection::plain(path);
    let exports = std::slice::from_ref(&selection);
    let checked = Driver::new(hirsel_compiler_id::IDENTITY).check_pack_exports(
        request,
        exports,
        &mut Meter::new(false),
    );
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
    let mut options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        hirsel_core_driver::host::HOST_TARGET.triple().into(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        PathBuf::new(),
    );
    options.backend = Backend::Cranelift;
    options.output_kind = hirsel_core_layout::OutputKind::Module;
    product
        .build_pack_module(exports, &options)
        .map_err(|err| match err {
            NativeStop::Module(reason) | NativeStop::Entry(reason) => Failure::Unsupported(reason),
            other => Failure::Service(format!("{other:?}")),
        })
}

pub(super) fn run_worker() -> i32 {
    let mut diagnostic_limit = 0usize;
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
        io::stdout().lock().write_all(&build(request)?)?;
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(Failure::Diagnostics(rows)) => match Diagnostic::encode(&rows, diagnostic_limit) {
            Ok(bytes) if io::stdout().lock().write_all(&bytes).is_ok() => 1,
            Ok(_) => 3,
            Err(_) => 5,
        },
        Err(Failure::Unsupported(message)) => {
            eprintln!("{message}");
            2
        }
        Err(Failure::Service(message)) => {
            eprintln!("{message}");
            3
        }
        Err(Failure::Input) => 4,
    }
}
